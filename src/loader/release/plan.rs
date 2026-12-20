//! A signed plan names the only eligible split kits. Its location is
//! supplied by the port. The board supplies any durable trial capability.
use super::{
    Policy, manifest,
    report::{Bytes, Reason, Report, Role},
    split,
};
use crate::{
    boot::buffers::Buffers,
    config::{request::TrialState, source::BootSource},
    fs,
    storage::{ReadBlocks, gpt},
};
use ed25519_dalek::{Signature, VerifyingKey};

pub const SIZE: usize = 576;
const SIGNED: usize = 512;
type Digest = [u8; 32];

#[derive(Clone, Copy)]
pub struct Slot<'a> {
    dir: &'a str,
    version: &'a str,
    archive: Digest,
    record: Digest,
}
fn slot(raw: &[u8]) -> Option<Slot<'_>> {
    let dir = split::string(&raw[..64])?;
    let version = split::string(&raw[64..128])?;
    let archive = raw[128..160].try_into().ok()?;
    let record = raw[160..192].try_into().ok()?;
    if !fs::valid_path(dir)
        || dir.matches('/').count() >= 8
        || !manifest::identifier(version)
        || archive == [0; 32]
        || record == [0; 32]
    {
        return None;
    }
    Some(Slot {
        dir,
        version,
        archive,
        record,
    })
}
struct Plan<'a> {
    bytes: &'a [u8; SIZE],
    working: Slot<'a>,
    trial: Option<Slot<'a>>,
}

fn parse<'a>(bytes: &'a [u8; SIZE], policy: &Policy<'_>, partition: &str) -> Option<Plan<'a>> {
    let raw = bytes.first_chunk::<SIGNED>()?;
    if &raw[..8] != b"K0PLAN\x01\0"
        || raw[8..16] == [0; 8]
        || raw[18..24] != [0; 6]
        || split::string(&raw[24..56])? != policy.device
        || split::string(&raw[56..88])? != policy.system
        || split::string(&raw[88..128])? != partition
    {
        return None;
    }
    let working = slot(&raw[128..320])?;
    let trial = &raw[320..];
    let trial = match (raw[16], raw[17]) {
        (0, 0) if trial == [0; 192] => None,
        (mode @ (1 | 2), limit) if (mode == 1) == (limit == 0) => {
            let candidate = slot(trial)?;
            if candidate.dir == working.dir
                || candidate.archive == working.archive
                || candidate.record == working.record
            {
                return None;
            }
            Some(candidate)
        }
        _ => return None,
    };
    Some(Plan {
        bytes,
        working,
        trial,
    })
}

fn path<'a>(out: &'a mut [u8; 255], dir: &str, tail: &str) -> Option<&'a str> {
    let bytes = out.get_mut(..dir.len().checked_add(tail.len())?)?;
    bytes[..dir.len()].copy_from_slice(dir.as_bytes());
    bytes[dir.len()..].copy_from_slice(tail.as_bytes());
    core::str::from_utf8(bytes)
        .ok()
        .filter(|s| fs::valid_path(s))
}

pub enum Admission<T> {
    Skip(Reason),
    Confirmed,
    Pending(T),
}

/// A board can offer a single pending attempt. A token never escapes load.
/// A transport error aborts the session even when the working kit is valid.
pub trait Control<D: ReadBlocks> {
    type Token;
    fn inspect(
        &mut self,
        disk: &mut D,
        signed: &[u8; SIZE],
        policy: &Policy<'_>,
    ) -> Result<Admission<Self::Token>, D::Error>;
    /// Return a fallback reason only if the watchdog is known to be inactive.
    fn commit(
        &mut self,
        disk: &mut D,
        token: Self::Token,
        period_ms: u32,
    ) -> Result<Option<Reason>, D::Error>;
}

pub struct ReadOnly;
impl<D: ReadBlocks> Control<D> for ReadOnly {
    type Token = core::convert::Infallible;
    fn inspect(
        &mut self,
        _: &mut D,
        _: &[u8; SIZE],
        _: &Policy<'_>,
    ) -> Result<Admission<Self::Token>, D::Error> {
        Ok(Admission::Skip(Reason::Unavailable))
    }
    fn commit(
        &mut self,
        _: &mut D,
        never: Self::Token,
        _: u32,
    ) -> Result<Option<Reason>, D::Error> {
        match never {}
    }
}

pub const WATCHDOG_MS: u32 = 30_000;

/// The same authenticated plan governs both candidates. Transport errors escape
/// the loop immediately. A candidate failure releases its staging grant first.
pub fn load<D: ReadBlocks, O>(
    disk: &mut D,
    source: &BootSource<'_>,
    policy: &Policy<'_>,
    report: &mut Report,
    state: Option<TrialState>,
    control: &mut impl Control<D>,
    mut check: impl FnMut(&mut D, Slot<'_>, Option<Bytes>) -> Result<Option<O>, D::Error>,
) -> Result<Option<O>, D::Error> {
    let mut raw = [0; SIZE];
    report.reason(Reason::Plan);
    let Some((plan, forced)) = read(disk, source, policy, &mut raw)? else {
        return Ok(None);
    };
    let (role, requested) = plan
        .trial
        .map_or((Role::Working, plan.working), |t| (Role::Trial, t));
    report.requested(plan.bytes, role, requested.record);
    report.reason(Reason::Normal);
    if let Some(trial) = plan.trial {
        let admission = if forced {
            Admission::Skip(Reason::Override)
        } else if plan.bytes[16] == 1 {
            Admission::Confirmed
        } else if state == Some(TrialState::AppTailV1)
            && source.partition() == "APP"
            && plan.bytes[17] == 1
        {
            control.inspect(disk, plan.bytes, policy)?
        } else {
            Admission::Skip(Reason::Unavailable)
        };
        let reason = match admission {
            Admission::Skip(reason) => reason,
            Admission::Confirmed => {
                if let Some(target) = check(disk, trial, report.kit(Role::Trial, trial.record))? {
                    return Ok(Some(target));
                }
                Reason::InvalidTrial
            }
            Admission::Pending(token) => {
                // Never spend a ticket for an unbootable kit. The report lives
                // only in the staged tree until both debit and arm succeed.
                match report.pending(trial.record, WATCHDOG_MS) {
                    None => Reason::Unavailable,
                    Some(bytes) => {
                        if let Some(target) = check(disk, trial, Some(bytes))? {
                            report.reason(Reason::Commit);
                            match control.commit(disk, token, WATCHDOG_MS)? {
                                None => {
                                    report.reason(Reason::Normal);
                                    return Ok(Some(target));
                                }
                                Some(reason) => reason,
                            }
                        } else {
                            Reason::InvalidTrial
                        }
                    }
                }
            }
        };
        report.reason(reason);
    }
    let working = check(
        disk,
        plan.working,
        report.kit(Role::Working, plan.working.record),
    )?;
    if working.is_none() {
        report.reason(Reason::InvalidWorking);
    }
    Ok(working)
}

fn read<'a, D: ReadBlocks>(
    disk: &mut D,
    source: &BootSource<'_>,
    policy: &Policy<'_>,
    raw: &'a mut [u8; SIZE],
) -> Result<Option<(Plan<'a>, bool)>, D::Error> {
    let mut part = match gpt::open(disk, source.partition()) {
        Ok(p) => p,
        Err(gpt::Error::Io(e)) => return Err(e),
        _ => return Ok(None),
    };
    match fs::read_file(&mut part, source.path(), raw) {
        Ok(SIZE) => {}
        Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
        _ => return Ok(None),
    }
    let Some(plan) = verify(raw, policy, source.partition()) else {
        return Ok(None);
    };
    if plan.trial.is_some() {
        let mut name = [0; 255];
        let Some(marker) = path(&mut name, source.path(), ".working") else {
            return Ok(None);
        };
        let mut command = [0; 8];
        match fs::read_file(&mut part, marker, &mut command) {
            Err(fs::Error::Missing) => return Ok(Some((plan, false))),
            Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
            // Malformed or unreadable local overrides never opt into trial.
            _ => {}
        }
    }
    Ok(Some((plan, true)))
}

pub fn fetch<'a, D: ReadBlocks>(
    choice: Slot<'_>,
    disk: &mut D,
    source: &BootSource<'_>,
    policy: Policy<'_>,
    record: &'a mut [u8; 512],
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Result<Option<split::Download<'a>>, D::Error> {
    let mut kernel = [0; 255];
    let mut manifest = [0; 255];
    let Some(kit) = path(&mut kernel, choice.dir, "/zImage")
        .and_then(|p| BootSource::new(source.partition(), p, None))
    else {
        return Ok(None);
    };
    let Some(descriptor) = path(&mut manifest, choice.dir, "/kit.bin") else {
        return Ok(None);
    };
    let pinned = Policy {
        archive_sha256: Some(choice.archive),
        kernel_version: Some(choice.version),
        ..policy
    };
    split::fetch(
        disk,
        &kit,
        descriptor,
        pinned,
        &choice.record,
        record,
        reserve,
    )
}

fn verify<'a>(raw: &'a [u8; SIZE], policy: &Policy<'_>, partition: &str) -> Option<Plan<'a>> {
    let (body, sig) = raw.split_first_chunk::<SIGNED>()?;
    let key = VerifyingKey::from_bytes(policy.key).ok()?;
    key.verify_strict(body, &Signature::from_slice(sig).ok()?)
        .ok()?;
    parse(raw, policy, partition)
}
#[cfg(feature = "trial-model")]
pub(super) fn automatic(
    raw: &[u8; SIZE],
    policy: &Policy<'_>,
    partition: &str,
) -> Option<(u64, u8, Digest, Digest)> {
    verify(raw, policy, partition)?;
    if raw[16] != 2 {
        return None;
    }
    let trial = slot(&raw[320..SIGNED])?;
    Some((
        u64::from_le_bytes(raw[8..16].try_into().ok()?),
        raw[17],
        trial.archive,
        trial.record,
    ))
}
