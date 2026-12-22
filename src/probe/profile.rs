//! Dev-only measurements for one signed boot. PIO intervals are nested
//! inside the phase totals. No observer can extend a storage deadline.
use super::{TRACE_BYTES, Trace};
use crate::{
    drivers::mmc::{
        emmc::{Rejection, Setting, Timing, Width},
        sdhci::{Transfer, profile::Counters},
    },
    formats::fdt::{self, Item},
};
use core::cell::Cell;

const HEADER_WORDS: usize = 2;
const IO_AND_CPU_WORDS: usize = 20;
const LAST_WORDS: usize = 6;
/// The last words hold a RAM sample in version 1 and the CPU state in 2.
#[cfg(feature = "ram-bench")]
const MAGIC: u32 = u32::from_be_bytes(*b"K0P1");
#[cfg(not(feature = "ram-bench"))]
const MAGIC: u32 = u32::from_be_bytes(*b"K0P2");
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

fn mode(timing: Timing) -> u8 {
    match timing {
        Timing::Legacy => 1,
        Timing::HighSpeed => 2,
        Timing::Ddr52 => 3,
        Timing::Hs200 => 4,
    }
}

/// CPU state at entry and the use of its caches. Registers without a known
/// meaning are zero.
#[derive(Clone, Copy, Default)]
pub struct Processor {
    /// MIDR, ACTLR, NSACR and L2CTLR.
    pub registers: [u32; 4],
    /// Powered partitions of the SoC.
    pub partitions: u32,
    /// Completed scopes with a cache on.
    pub scopes: u16,
    pub flags: u8,
}

impl Processor {
    /// Modules of this build.
    pub const ICACHE: u8 = 1 << 0;
    pub const DCACHE: u8 = 1 << 1;
    /// All conditions were met. ACTLR.SMP reads back as set from here on.
    pub const ADMITTED: u8 = 1 << 2;
    /// No scope failed.
    pub const USABLE: u8 = 1 << 3;
    /// What the control register showed in every completed scope.
    pub const MMU_ON: u8 = 1 << 4;
    pub const DCACHE_ON: u8 = 1 << 5;
    pub const ICACHE_ON: u8 = 1 << 6;

    #[cfg(not(feature = "ram-bench"))]
    fn words(self) -> [u32; LAST_WORDS] {
        let [midr, actlr, nsacr, l2ctlr] = self.registers;
        let usage = (u32::from(self.flags) << 16) | u32::from(self.scopes);
        [usage, midr, actlr, nsacr, l2ctlr, self.partitions]
    }
}

pub struct Profile {
    #[cfg(feature = "ram-bench")]
    pub ram: Cell<super::ram::Sample>,
    pub processor: Cell<Processor>,
    start: u32,
    last: Cell<u32>,
    current: Cell<Phase>,
    times: [Cell<u32>; PHASES],
    counters: Cell<Counters>,
    setting: Cell<Option<Setting>>,
    sessions: Cell<u32>,
    rejected: Cell<Option<(Timing, Rejection)>>,
    failed: Cell<Option<Setting>>,
}

impl Profile {
    pub fn new(start: u32) -> Self {
        Self {
            #[cfg(feature = "ram-bench")]
            ram: Cell::default(),
            processor: Cell::default(),
            start,
            last: Cell::new(start),
            current: Cell::new(Phase::Display),
            times: [const { Cell::new(0) }; PHASES],
            counters: Cell::default(),
            setting: Cell::default(),
            sessions: Cell::default(),
            rejected: Cell::default(),
            failed: Cell::default(),
        }
    }

    pub fn begin(&self, next: Phase, now: u32) {
        let elapsed = now.wrapping_sub(self.last.replace(now));
        let total = &self.times[self.current.replace(next) as usize];
        total.set(total.get().wrapping_add(elapsed));
    }

    pub fn session(&self, transfer: &Transfer) {
        let status = &transfer.status;
        let mut counters = self.counters.get();
        counters.accumulate(status.profile);
        self.counters.set(counters);
        self.setting.set(status.setting);
        self.sessions.set(self.sessions.get() + 1);
        if status.rejected.is_some() {
            self.rejected.set(status.rejected);
        }
        if transfer.result.is_err() {
            self.failed.set(status.setting);
        }
    }

    pub fn write(&self, bytes: &mut [u8], now: u32, sctlr: u32, stack: u32) {
        let Ok(buffer) = bytes.try_into() else { return };
        let mut trace = Trace(buffer);
        self.begin(Phase::Close, now);
        let (selected, lanes, hz) = self.setting.get().map_or((0, 0, 0), |s| {
            let lanes = match s.width {
                Width::One => 1,
                Width::Four => 4,
                Width::Eight => 8,
            };
            (mode(s.timing), lanes, s.hz)
        });
        let (failed, previous_hz) = self.failed.get().map_or((0, 0), |s| (mode(s.timing), s.hz));
        let (rejected, reason) = self
            .rejected
            .get()
            .map_or((0, 0), |(timing, r)| (mode(timing), r as u8));
        let io = self.counters.get();
        let [eight, thirty_two, full, _] = io.batches;
        trace.record_many(0, [MAGIC, now.wrapping_sub(self.start)]);
        trace.record_many(HEADER_WORDS, self.times.each_ref().map(Cell::get));
        trace.record_many(
            HEADER_WORDS + PHASES,
            [
                u32::from_be_bytes([selected, lanes, rejected, reason]),
                u32::from_be_bytes([
                    failed,
                    if failed != 0 {
                        Rejection::Read as u8
                    } else {
                        0
                    },
                    0,
                    io.errors,
                ]),
                hz,
                self.sessions.get(),
                previous_hz,
                io.tuning,
                io.single,
                io.multi,
                io.sectors,
                eight,
                thirty_two,
                full,
                io.status_us,
                io.command_us,
                io.count_us,
                io.wait_us,
                io.fifo_us,
                io.finish_us,
                sctlr,
                stack,
            ],
        );
        const LAST_START: usize = HEADER_WORDS + PHASES + IO_AND_CPU_WORDS;
        #[cfg(feature = "ram-bench")]
        let words: [u32; LAST_WORDS] = self.ram.get().words();
        #[cfg(not(feature = "ram-bench"))]
        let words = self.processor.get().words();
        trace.record_many(LAST_START, words);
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

    #[cfg(not(feature = "ram-bench"))]
    #[test]
    fn the_cpu_state_fills_the_last_words() {
        let p = Profile::new(0);
        p.processor.set(Processor {
            registers: [1, 2, 3, 4],
            partitions: 5,
            scopes: 6,
            flags: Processor::ICACHE | Processor::USABLE,
        });
        let mut bytes = [0; TRACE_BYTES];
        p.write(&mut bytes, 0, 0, 0);
        let text = core::str::from_utf8(&bytes).unwrap();
        assert!(text.starts_with("4b305032 "));
        assert!(text.ends_with("00090006 00000001 00000002 00000003 00000004 00000005 "));
    }
}
