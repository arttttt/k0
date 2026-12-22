//! A signed plan names the only eligible split kits. Its location is
//! supplied by the port. The board supplies any durable trial capability.
use super::split::{Reader, Step};
use super::{
    Policy, manifest,
    report::{Bytes, Reason, Report, Role},
    split,
};
use crate::{
    boot::buffers::Buffers,
    config::source::{BootSource, WORKING_SUFFIX},
    fs,
    storage::{ReadBlocks, Session, Window, gpt},
};
use ed25519_dalek::{Signature, VerifyingKey};

pub const SIZE: usize = 576;
const SIGNED: usize = 512;
type Digest = [u8; 32];

#[derive(Clone, Copy)]
pub struct Slot<'a> {
    dir: &'a str,
    manifest: &'static str,
    version: &'a str,
    archive: Digest,
    record: Digest,
}
fn slot<'a>(raw: &'a [u8], manifest: &'static str) -> Option<Slot<'a>> {
    let dir = split::string(&raw[..64])?;
    let version = split::string(&raw[64..128])?;
    let archive = raw[128..160].try_into().ok()?;
    let record = raw[160..192].try_into().ok()?;
    if !fs::valid_path(dir)
        || dir.matches('/').count() >= fs::MAX_DEPTH
        || !manifest::identifier(version)
        || archive == [0; 32]
        || record == [0; 32]
    {
        return None;
    }
    Some(Slot {
        dir,
        manifest,
        version,
        archive,
        record,
    })
}
#[derive(Clone, Copy)]
enum Mode<'a> {
    Working,
    Manual(Slot<'a>),
    Automatic {
        trial: Slot<'a>,
        limit: core::num::NonZeroU8,
    },
}

/// Only verify() can construct this proof. No consumer interprets the wire layout.
pub struct Plan<'a> {
    generation: core::num::NonZeroU64,
    digest: Digest,
    working: Slot<'a>,
    mode: Mode<'a>,
    partition: &'a str,
}

impl Plan<'_> {
    pub fn generation(&self) -> u64 {
        self.generation.get()
    }
    pub fn digest(&self) -> Digest {
        self.digest
    }
    pub(super) fn requested(&self) -> (Role, Digest) {
        match self.mode {
            Mode::Working => (Role::Working, self.working.record),
            Mode::Manual(slot) | Mode::Automatic { trial: slot, .. } => (Role::Trial, slot.record),
        }
    }
    pub fn partition(&self) -> &str {
        self.partition
    }
    pub fn limit(&self) -> u8 {
        match self.mode {
            Mode::Automatic { limit, .. } => limit.get(),
            _ => 0,
        }
    }
    #[cfg(feature = "trial-model")]
    pub(super) fn automatic(&self) -> Option<(Digest, Digest)> {
        let Mode::Automatic { trial, .. } = self.mode else {
            return None;
        };
        Some((trial.archive, trial.record))
    }
}

enum PlanRead<'a> {
    Unavailable,
    NeedsRecovery,
    Signed(Plan<'a>),
    Override(Plan<'a>),
}

fn parse<'a>(bytes: &'a [u8; SIZE], policy: &Policy<'_>, partition: &str) -> Option<Plan<'a>> {
    let raw = bytes.first_chunk::<SIGNED>()?;
    // The signed layout selects exactly one name. Never probe an alternate
    // file after a missing, invalid or unreadable manifest.
    let manifest = match &raw[..8] {
        b"K0PLAN\x01\0" => split::LEGACY_MANIFEST,
        b"K0PLAN\x02\0" => split::MANIFEST,
        _ => return None,
    };
    let generation = core::num::NonZeroU64::new(u64::from_le_bytes(raw[8..16].try_into().ok()?))?;
    let label = split::string(&raw[88..128])?;
    if raw[18..24] != [0; 6]
        || split::string(&raw[24..56])? != policy.device
        || split::string(&raw[56..88])? != policy.system
        || label != partition
    {
        return None;
    }
    let working = slot(&raw[128..320], manifest)?;
    let trial = &raw[320..];
    let mode = match (raw[16], raw[17]) {
        (0, 0) if trial == [0; 192] => Mode::Working,
        (mode @ (1 | 2), limit) if (mode == 1) == (limit == 0) => {
            let candidate = slot(trial, manifest)?;
            if candidate.dir == working.dir
                || candidate.archive == working.archive
                || candidate.record == working.record
            {
                return None;
            }
            match core::num::NonZeroU8::new(limit) {
                None => Mode::Manual(candidate),
                Some(limit) => Mode::Automatic {
                    trial: candidate,
                    limit,
                },
            }
        }
        _ => return None,
    };
    Some(Plan {
        generation,
        digest: super::digest(bytes, &mut super::Portable, || false)?,
        working,
        mode,
        partition: label,
    })
}

fn path<'a>(out: &'a mut [u8; fs::MAX_PATH], dir: &str, tail: &str) -> Option<&'a str> {
    let bytes = out.get_mut(..dir.len().checked_add(tail.len())?)?;
    bytes[..dir.len()].copy_from_slice(dir.as_bytes());
    bytes[dir.len()..].copy_from_slice(tail.as_bytes());
    core::str::from_utf8(bytes)
        .ok()
        .filter(|s| fs::valid_path(s))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Commit {
    Armed,
    Inactive(Reason),
    Uncertain,
}

/// A failed close after START must never expose the embedded kernel.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WatchdogState {
    #[default]
    Off,
    Armed,
    Uncertain,
}

/// Lives outside the storage lease, so a failed session close cannot
/// discard the decision taken after a durable state change.
#[derive(Default)]
pub struct Exit {
    watchdog: WatchdogState,
    debit_started: bool,
}

impl Exit {
    /// An error after the first possible state write cannot safely repeat
    /// selection, even if the device reports that no data was written.
    pub fn may_retry(&self) -> bool {
        !self.debit_started && self.watchdog == WatchdogState::Off
    }
    /// Only a checked entry surviving card shutdown can inherit a live
    /// watchdog. Keep a terminal stop distinct from a recoverable I/O error.
    pub fn finish<T, E>(
        self,
        outcome: Result<Option<T>, E>,
    ) -> Result<Result<Option<T>, E>, crate::boot::Error> {
        match self.watchdog {
            WatchdogState::Off => Ok(outcome),
            WatchdogState::Armed if matches!(outcome, Ok(Some(_))) => Ok(outcome),
            _ => Err(crate::boot::Error::Watchdog),
        }
    }
}

pub enum Admission<T> {
    Skip(Reason),
    Ready,
    Pending {
        token: T,
        watchdog_ms: core::num::NonZeroU32,
    },
}

/// A board can offer a single pending attempt. A token never escapes load.
/// A transport error aborts the session even when the working kit is valid.
pub trait Control<D: ReadBlocks> {
    type Token;
    fn inspect(
        &mut self,
        disk: &mut D,
        source: &BootSource<'_>,
        plan: &Plan<'_>,
    ) -> Result<Admission<Self::Token>, D::Error>;
    /// Return a fallback reason only if the watchdog is known to be inactive.
    fn commit(
        &mut self,
        disk: &mut D,
        token: Self::Token,
        period_ms: u32,
    ) -> Result<Commit, D::Error>;
}

pub struct ReadOnly;
impl<D: ReadBlocks> Control<D> for ReadOnly {
    type Token = core::convert::Infallible;
    fn inspect(
        &mut self,
        _: &mut D,
        _: &BootSource<'_>,
        _: &Plan<'_>,
    ) -> Result<Admission<Self::Token>, D::Error> {
        Ok(Admission::Skip(Reason::Unavailable))
    }
    fn commit(&mut self, _: &mut D, never: Self::Token, _: u32) -> Result<Commit, D::Error> {
        match never {}
    }
}

// The plan does not contain trusted section sizes. Reserve the full
// permitted payload per candidate and recheck after actual verification.
// These are admission floors, not upper bounds on CPU or media latency.
const VERIFY_FLOOR_US: u32 = 1_000_000;
const COMMIT_FLOOR_US: u32 = 2_000_000;

fn fits(window: Window, kits: u32, debit: bool) -> bool {
    let extra = kits * VERIFY_FLOOR_US + if debit { COMMIT_FLOOR_US } else { 0 };
    let available = window.remaining_us.saturating_sub(extra);
    let bytes = u64::from(crate::boot::MAX_PAYLOAD) * u64::from(kits);
    u64::from(available) * u64::from(window.bits_per_second) >= bytes * 8 * 1_000_000
}

/// The same authenticated plan governs both candidates. Transport errors escape
/// the loop immediately. A candidate failure releases its staging grant first.
pub fn load<D: Session, O>(
    disk: &mut D,
    source: &BootSource<'_>,
    reader: &Reader<'_, impl Fn(Step)>,
    report: &mut Report,
    exit: &mut Exit,
    control: &mut impl Control<D>,
    mut check: impl FnMut(&mut D, Slot<'_>, Option<Bytes>) -> Result<Option<O>, D::Error>,
) -> Result<Option<O>, D::Error> {
    if !exit.may_retry() {
        exit.watchdog = WatchdogState::Uncertain;
        return Ok(None);
    }
    let mut raw = [0; SIZE];
    report.reason(Reason::Plan);
    if !report.accepts(source.partition()) {
        return Ok(None);
    }
    let (plan, forced) = match read(disk, source, reader, &mut raw)? {
        PlanRead::Unavailable => return Ok(None),
        PlanRead::NeedsRecovery => {
            report.reason(Reason::NeedsRecovery);
            return Ok(None);
        }
        PlanRead::Override(p) => (p, true),
        PlanRead::Signed(p) => (p, false),
    };
    let (role, requested) = plan.requested();
    report.requested(
        plan.generation(),
        plan.digest(),
        role,
        requested,
        plan.limit(),
    );
    report.reason(Reason::Normal);
    if let Mode::Manual(trial) | Mode::Automatic { trial, .. } = plan.mode {
        let admission = if forced {
            Admission::Skip(Reason::Override)
        } else if matches!(plan.mode, Mode::Manual(_)) {
            Admission::Ready
        } else {
            control.inspect(disk, source, &plan)?
        };
        let admission = match admission {
            Admission::Ready if !fits(disk.window(), 2, false) => {
                Admission::Skip(Reason::InvalidTrial)
            }
            Admission::Pending { .. } if !fits(disk.window(), 2, true) => {
                Admission::Skip(Reason::Unavailable)
            }
            other => other,
        };
        // A pending ticket exists only in the staged tree. Failure drops
        // the checked entry, so it cannot reach Linux via a fallback.
        match admission {
            Admission::Skip(reason) => report.reason(reason),
            Admission::Ready => {
                if let Some(target) = check(disk, trial, report.kit(Role::Trial, trial.record))? {
                    return Ok(Some(target));
                }
                report.reason(Reason::InvalidTrial);
            }
            Admission::Pending { token, watchdog_ms } => {
                if let Some(bytes) = report.pending(trial.record, watchdog_ms.get()) {
                    report.reason(Reason::InvalidTrial);
                    if let Some(target) = check(disk, trial, Some(bytes))? {
                        // A failed arm may still require the complete working kit.
                        if !fits(disk.window(), 1, true) {
                            report.reason(Reason::Unavailable);
                        } else {
                            report.reason(Reason::Commit);
                            exit.debit_started = true;
                            match control.commit(disk, token, watchdog_ms.get())? {
                                Commit::Armed => {
                                    exit.watchdog = WatchdogState::Armed;
                                    report.reason(Reason::Normal);
                                    return Ok(Some(target));
                                }
                                Commit::Uncertain => {
                                    exit.watchdog = WatchdogState::Uncertain;
                                    return Ok(None);
                                }
                                Commit::Inactive(reason) => report.reason(reason),
                            }
                        }
                    }
                } else {
                    report.reason(Reason::Unavailable);
                }
            }
        }
    }
    if !fits(disk.window(), 1, false) {
        report.reason(Reason::Media);
        return Ok(None);
    }
    // Freeze the fallback reason in the candidate tree. Any failure to
    // read or close this session now belongs to working, not to the debit.
    let bytes = report.kit(Role::Working, plan.working.record);
    report.reason(Reason::Media);
    let working = check(disk, plan.working, bytes)?;
    if working.is_none() {
        report.reason(Reason::InvalidWorking);
    }
    Ok(working)
}

fn read<'a, D: ReadBlocks>(
    disk: &mut D,
    source: &BootSource<'_>,
    reader: &Reader<'_, impl Fn(Step)>,
    raw: &'a mut [u8; SIZE],
) -> Result<PlanRead<'a>, D::Error> {
    (reader.begin)(Step::Partition);
    let mut part = match gpt::open(disk, source.partition()) {
        Ok(p) => p,
        Err(gpt::Error::Io(e)) => return Err(e),
        _ => return Ok(PlanRead::Unavailable),
    };
    (reader.begin)(Step::PlanFile);
    match fs::read_file(&mut part, source.path(), raw) {
        Ok(SIZE) => {}
        Err(fs::Error::NeedsRecovery) => return Ok(PlanRead::NeedsRecovery),
        Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
        _ => return Ok(PlanRead::Unavailable),
    }
    (reader.begin)(Step::PlanCheck);
    if authenticate(raw, &reader.policy).is_none() {
        return Ok(PlanRead::Unavailable);
    }
    (reader.begin)(Step::PlanFile);
    let Some(plan) = parse(raw, &reader.policy, source.partition()) else {
        return Ok(PlanRead::Unavailable);
    };
    if !matches!(plan.mode, Mode::Working) {
        let mut name = [0; fs::MAX_PATH];
        let Some(marker) = path(&mut name, source.path(), WORKING_SUFFIX) else {
            return Ok(PlanRead::Unavailable);
        };
        (reader.begin)(Step::PlanFile);
        let mut command = [0; 8];
        match fs::read_file(&mut part, marker, &mut command) {
            Err(fs::Error::Missing) => return Ok(PlanRead::Signed(plan)),
            Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
            // Malformed or unreadable local overrides never opt into trial.
            _ => {}
        }
        return Ok(PlanRead::Override(plan));
    }
    Ok(PlanRead::Signed(plan))
}

pub fn fetch<'a, D: ReadBlocks>(
    choice: Slot<'_>,
    disk: &mut D,
    source: &BootSource<'_>,
    reader: &Reader<'_, impl Fn(Step)>,
    record: &'a mut [u8; 512],
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Result<Option<split::Download<'a>>, D::Error> {
    let mut kernel = [0; fs::MAX_PATH];
    let mut manifest = [0; fs::MAX_PATH];
    let Some(kit) = path(&mut kernel, choice.dir, split::KERNEL)
        .and_then(|p| BootSource::new(source.partition(), p, None))
    else {
        return Ok(None);
    };
    let Some(descriptor) = path(&mut manifest, choice.dir, choice.manifest) else {
        return Ok(None);
    };
    let pinned = Policy {
        archive_sha256: Some(choice.archive),
        kernel_version: Some(choice.version),
        ..reader.policy
    };
    split::fetch(
        disk,
        &kit,
        descriptor,
        &Reader {
            policy: pinned,
            begin: &reader.begin,
        },
        &choice.record,
        record,
        reserve,
    )
}

pub fn verify<'a>(raw: &'a [u8; SIZE], policy: &Policy<'_>, partition: &str) -> Option<Plan<'a>> {
    authenticate(raw, policy)?;
    parse(raw, policy, partition)
}

fn authenticate(raw: &[u8; SIZE], policy: &Policy<'_>) -> Option<()> {
    let (body, sig) = raw.split_first_chunk::<SIGNED>()?;
    let key = VerifyingKey::from_bytes(policy.key).ok()?;
    key.verify_strict(body, &Signature::from_slice(sig).ok()?)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admission_reserves_full_kits_and_a_separate_commit_floor() {
        let mut window = Window {
            remaining_us: 58_000_000,
            bits_per_second: 51_000_000 / 128,
        };
        assert!(!fits(window, 1, false));
        window.bits_per_second = 51_000_000 / 8;
        assert!(fits(window, 2, true));
        window.remaining_us = 28_000_000;
        assert!(fits(window, 1, false));
        assert!(!fits(window, 1, true));
        assert!(!fits(window, 2, false));
        window.remaining_us = 0;
        assert!(!fits(window, 1, false));
    }
}
