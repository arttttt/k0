//! Single-attempt partition tail. Only model disks implement StateIo.
use super::{Binding, Kit, Policy, Record, StateIo, Ticket, crc32, gpt, plan};
use crate::{
    config::{request::TrialState, source::BootSource},
    fs,
    loader::release::{
        plan::{Admission, Commit, Control, WatchdogState},
        report::Reason,
    },
    storage::{Block, ReadBlocks},
};

const TAIL_SECTORS: u32 = 1024 * 1024 / 512;
const ALIGN_SECTORS: u32 = 4096 / 512;
const SUPERBLOCK: u32 = 1024 / 512;

pub trait Watchdog {
    /// Check both timer availability and support for this exact period.
    fn ready(&self, period_ms: u32) -> bool;
    /// Only a confirmed inactive watchdog permits a different boot target.
    fn arm(&mut self, period_ms: u32) -> WatchdogState;
}

/// Only a port may grant access to this partition's reserved tail.
/// A signed plan alone cannot opt in or choose where to write.
#[derive(Clone, Copy)]
pub struct Tail<'a> {
    partition: &'a str,
    watchdog_ms: core::num::NonZeroU32,
}

impl<'a> Tail<'a> {
    pub fn requested(
        state: Option<TrialState>,
        partition: &'a str,
        watchdog_ms: core::num::NonZeroU32,
    ) -> Option<Self> {
        let TrialState::AppTailV1 = state?;
        Some(Self {
            partition,
            watchdog_ms,
        })
    }
}

pub struct AppTail<'a, W> {
    pub tail: Option<Tail<'a>>,
    pub watchdog: W,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Pending<'a> {
    partition: &'a str,
    binding: Binding,
    sectors: [u32; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Fresh,
    Spent,
    Confirmed,
}

impl Phase {
    fn encode(self, binding: Binding) -> Block {
        let mut bytes = [0; 512];
        bytes[..8].copy_from_slice(b"K0TRY\x02\0\0");
        bytes[8..16].copy_from_slice(&binding.generation.to_le_bytes());
        let sequence: u64 = match self {
            Self::Fresh => 0,
            Self::Spent => 1,
            Self::Confirmed => 2,
        };
        bytes[16..19].copy_from_slice(&[
            binding.limit,
            u8::from(self != Self::Fresh),
            u8::from(self == Self::Confirmed),
        ]);
        bytes[24..56].copy_from_slice(&binding.plan);
        bytes[56..88].copy_from_slice(&binding.trial.archive);
        bytes[88..120].copy_from_slice(&binding.trial.descriptor);
        bytes[120..128].copy_from_slice(&sequence.to_le_bytes());
        let crc = !crc32(!0, &bytes[..508]);
        bytes[508..].copy_from_slice(&crc.to_le_bytes());
        bytes
    }
}

fn locate<'a, D: ReadBlocks>(
    disk: &mut D,
    partition: &'a str,
    binding: Binding,
) -> Result<Option<Pending<'a>>, D::Error> {
    let mut part = match gpt::open(disk, partition) {
        Ok(part) => part,
        Err(gpt::Error::Io(e)) => return Err(e),
        _ => return Ok(None),
    };
    let Some(limit) = part.sectors().checked_sub(TAIL_SECTORS) else {
        return Ok(None);
    };
    let start = part.start() + limit;
    if limit <= SUPERBLOCK || !start.is_multiple_of(ALIGN_SECTORS) {
        return Ok(None);
    }
    let mut sb = [0; 512];
    match part.read(SUPERBLOCK, &mut sb) {
        Ok(()) if fs::fits_before(&sb, limit) => {}
        Err(gpt::Error::Io(e)) => return Err(e),
        _ => return Ok(None),
    }
    Ok(Some(Pending {
        partition,
        binding,
        sectors: [start, start + TAIL_SECTORS / 2],
    }))
}

impl Pending<'_> {
    fn phase<D: ReadBlocks>(&self, disk: &mut D) -> Result<Option<Phase>, D::Error> {
        use Phase::*;
        let [a, b] = self.sectors;
        let mut first = [0; 512];
        let mut second = [0; 512];
        disk.read(a, &mut first)?;
        disk.read(b, &mut second)?;
        // Compare canonical records including the binding, reserved bytes and CRC.
        let fresh = Fresh.encode(self.binding);
        let spent = Spent.encode(self.binding);
        Ok(if first == fresh && second == fresh {
            Some(Fresh)
        } else if first == fresh && second == spent {
            Some(Spent)
        } else if first == Confirmed.encode(self.binding) && second == spent {
            Some(Confirmed)
        } else {
            None
        })
    }

    fn advance<D: StateIo>(&self, disk: &mut D, next: Phase) -> Result<bool, D::Error> {
        let (before, lba) = match next {
            Phase::Fresh => return Ok(false),
            Phase::Spent => (Phase::Fresh, self.sectors[1]),
            Phase::Confirmed => (Phase::Spent, self.sectors[0]),
        };
        if locate(disk, self.partition, self.binding)? != Some(*self)
            || self.phase(disk)? != Some(before)
        {
            return Ok(false);
        }
        disk.write_record(lba, &next.encode(self.binding))?;
        disk.flush()?;
        Ok(self.phase(disk)? == Some(next))
    }
}

fn single_attempt(
    signed: &[u8; plan::SIZE],
    policy: &Policy<'_>,
    partition: &str,
) -> Option<Binding> {
    Binding::from_plan(signed, policy, partition).filter(|b| b.limit == 1)
}

impl<'a, D: StateIo, W: Watchdog> Control<D> for AppTail<'a, W> {
    type Token = Pending<'a>;
    fn inspect(
        &mut self,
        disk: &mut D,
        source: &BootSource<'_>,
        signed: &plan::Plan<'_>,
    ) -> Result<Admission<Self::Token>, D::Error> {
        let unavailable = Admission::Skip(Reason::Unavailable);
        let Some(tail) = self.tail.filter(|t| t.partition == source.partition()) else {
            return Ok(unavailable);
        };
        let Some(binding) = Binding::verified(signed)
            .filter(|b| b.limit == 1 && tail.partition == signed.partition())
        else {
            return Ok(unavailable);
        };
        let Some(token) = locate(disk, tail.partition, binding)? else {
            return Ok(unavailable);
        };
        Ok(match token.phase(disk)? {
            Some(Phase::Fresh) if self.watchdog.ready(tail.watchdog_ms.get()) => {
                Admission::Pending {
                    token,
                    watchdog_ms: tail.watchdog_ms,
                }
            }
            Some(Phase::Fresh) => Admission::Skip(Reason::Watchdog),
            Some(Phase::Spent) => Admission::Skip(Reason::Exhausted),
            Some(Phase::Confirmed) => Admission::Ready,
            None => unavailable,
        })
    }

    fn commit(
        &mut self,
        disk: &mut D,
        token: Self::Token,
        period_ms: u32,
    ) -> Result<Commit, D::Error> {
        if self
            .tail
            .is_none_or(|t| t.partition != token.partition || t.watchdog_ms.get() != period_ms)
        {
            return Ok(Commit::Inactive(Reason::Unavailable));
        }
        if !token.advance(disk, Phase::Spent)? {
            return Ok(Commit::Inactive(Reason::Commit));
        }
        Ok(match self.watchdog.arm(period_ms) {
            WatchdogState::Armed => Commit::Armed,
            WatchdogState::Off => Commit::Inactive(Reason::Watchdog),
            WatchdogState::Uncertain => Commit::Uncertain,
        })
    }
}

/// Linux-side reference, called under exclusive update ownership. Re-read the
/// active signed plan so a ticket cannot confirm a superseded installation.
pub fn confirm<D: StateIo>(
    disk: &mut D,
    tail: Tail<'_>,
    source: &BootSource<'_>,
    policy: &Policy<'_>,
    ticket: &[u8],
    running: Kit,
    healthy_before_deadline: bool,
) -> Result<bool, D::Error> {
    let partition = tail.partition;
    if !healthy_before_deadline || source.partition() != partition {
        return Ok(false);
    }
    let mut raw = [0; plan::SIZE];
    let mut part = match gpt::open(disk, partition) {
        Ok(p) => p,
        Err(gpt::Error::Io(e)) => return Err(e),
        _ => return Ok(false),
    };
    match fs::read_file(&mut part, source.path(), &mut raw) {
        Ok(plan::SIZE) => {}
        Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
        _ => return Ok(false),
    }
    let Some(binding) = single_attempt(&raw, policy, partition) else {
        return Ok(false);
    };
    let expected = Ticket(Record {
        binding,
        spent: 1,
        confirmed: false,
    })
    .chosen();
    if ticket != expected || binding.trial != running {
        return Ok(false);
    }
    let Some(state) = locate(disk, partition, binding)? else {
        return Ok(false);
    };
    state.advance(disk, Phase::Confirmed)
}
