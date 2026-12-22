//! Dev-only measurements for one signed boot. PIO intervals are nested
//! inside the phase totals. No observer can extend a storage deadline.
use super::{TRACE_BYTES, Trace};
use crate::{
    drivers::mmc::{
        emmc::{Setting, Timing, Width},
        sdhci::{Status, profile::Counters},
    },
    formats::fdt::{self, Item},
    loader::release::split::Step,
};
use core::cell::Cell;

const MAGIC: u32 = u32::from_be_bytes(*b"K0P1");
pub const PROPERTY: &core::ffi::CStr = c"k0,trace";
pub const EMPTY: &str = match core::str::from_utf8(&[b'-'; TRACE_BYTES]) {
    Ok(value) => value,
    Err(_) => unreachable!(),
};

/// Only a freshly inserted, uniquely named placeholder in the output tree
/// may be filled after the storage session closes.
pub struct Slot(usize);

impl Slot {
    pub fn locate(tree: &[u8]) -> Option<Self> {
        let mut offset = None;
        fdt::visit_packed(tree, |path, item| {
            if let ([b"chosen"], Item::Property(name, value)) = (path, item)
                && name == PROPERTY.to_bytes()
            {
                if offset.is_some() || value.strip_suffix(&[0]) != Some(EMPTY.as_bytes()) {
                    return false;
                }
                offset = (value.as_ptr() as usize).checked_sub(tree.as_ptr() as usize);
            }
            true
        })?;
        offset.map(Self)
    }

    pub fn range(&self, tree: u32, length: u32) -> Option<core::ops::Range<u32>> {
        let start = tree.checked_add(self.0.try_into().ok()?)?;
        let end = start.checked_add(TRACE_BYTES as u32)?;
        (end < tree.checked_add(length)?).then_some(start..end)
    }
}

#[derive(Clone, Copy)]
pub enum Phase {
    Display,
    Setup,
    Partition,
    PlanFile,
    PlanCheck,
    ManifestFile,
    ManifestCheck,
    Reserve,
    Components,
    Verify,
    Tree,
    Close,
}
const PHASES: usize = Phase::Close as usize + 1;

impl From<Step> for Phase {
    fn from(step: Step) -> Self {
        match step {
            Step::Partition => Self::Partition,
            Step::PlanFile => Self::PlanFile,
            Step::PlanCheck => Self::PlanCheck,
            Step::ManifestFile => Self::ManifestFile,
            Step::ManifestCheck => Self::ManifestCheck,
            Step::Reserve => Self::Reserve,
            Step::Components => Self::Components,
        }
    }
}

pub struct Profile {
    start: u32,
    last: Cell<u32>,
    current: Cell<Phase>,
    times: [Cell<u32>; PHASES],
    counters: Cell<Counters>,
    setting: Cell<Option<Setting>>,
    sessions: Cell<u32>,
    rejected: Cell<u32>,
}

impl Profile {
    pub fn new(start: u32) -> Self {
        Self {
            start,
            last: Cell::new(start),
            current: Cell::new(Phase::Display),
            times: [const { Cell::new(0) }; PHASES],
            counters: Cell::default(),
            setting: Cell::default(),
            sessions: Cell::default(),
            rejected: Cell::default(),
        }
    }

    pub fn begin(&self, next: Phase, now: u32) {
        let elapsed = now.wrapping_sub(self.last.replace(now));
        let total = &self.times[self.current.replace(next) as usize];
        total.set(total.get().wrapping_add(elapsed));
    }

    pub fn session(&self, status: Status) {
        let mut counters = self.counters.get();
        counters.accumulate(status.profile);
        self.counters.set(counters);
        self.setting.set(status.setting);
        self.sessions.set(self.sessions.get() + 1);
        self.rejected
            .set(self.rejected.get() + u32::from(status.rejected.is_some()));
    }

    pub fn write(&self, bytes: &mut [u8], now: u32, sctlr: u32, stack: u32) {
        let Ok(buffer) = bytes.try_into() else { return };
        let mut trace = Trace(buffer);
        self.begin(Phase::Close, now);
        let (mode, lanes, hz) = self.setting.get().map_or((0, 0, 0), |s| {
            let mode = match s.timing {
                Timing::Legacy => 1,
                Timing::HighSpeed => 2,
                Timing::Ddr52 => 3,
                Timing::Hs200 => 4,
            };
            let lanes = match s.width {
                Width::One => 1,
                Width::Four => 4,
                Width::Eight => 8,
            };
            (mode, lanes, s.hz)
        });
        let io = self.counters.get();
        let [eight, thirty_two, full, other] = io.batches;
        trace.record_many(0, [MAGIC, now.wrapping_sub(self.start)]);
        trace.record_many(2, self.times.each_ref().map(Cell::get));
        trace.record_many(
            2 + PHASES,
            [
                mode,
                lanes,
                hz,
                self.sessions.get(),
                self.rejected.get(),
                io.tuning,
                io.single,
                io.multi,
                io.sectors,
                eight,
                thirty_two,
                full,
                other,
                io.command_us,
                io.count_us,
                io.wait_us,
                io.fifo_us,
                io.finish_us,
                sctlr,
                stack,
                0,
                0,
                0,
                0,
                0,
                0,
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrap_and_retry_keep_exclusive_times() {
        let p = Profile::new(u32::MAX - 2);
        p.begin(Phase::Setup, 1);
        p.begin(Phase::Close, 7);
        p.begin(Phase::Setup, 8);
        p.begin(Phase::Close, 10);
        let mut bytes = [0; TRACE_BYTES];
        p.write(&mut bytes, 15, 0, 0);
        let text = core::str::from_utf8(&bytes).unwrap();
        let mut words = text
            .split_whitespace()
            .map(|s| u32::from_str_radix(s, 16).unwrap());
        assert_eq!(words.next(), Some(MAGIC));
        assert_eq!(words.next(), Some(18));
        assert_eq!(words.next(), Some(4));
        assert_eq!(words.next(), Some(8));
        assert_eq!(words.nth(PHASES - 3), Some(6));
    }
}
