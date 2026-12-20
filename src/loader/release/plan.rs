//! A signed plan names the only eligible split kits. Its location is
//! supplied by the port. No directory enumeration or writable state.
use super::{Policy, manifest, split};
use crate::{
    boot::buffers::Buffers,
    config::source::BootSource,
    fs,
    storage::{ReadBlocks, gpt},
};
use ed25519_dalek::{Signature, VerifyingKey};

pub const SIZE: usize = 576;
const SIGNED: usize = 512;
type Digest = [u8; 32];

#[derive(Clone, Copy)]
struct Slot<'a> {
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
    working: Slot<'a>,
    manual: Option<Slot<'a>>,
}

fn parse<'a>(raw: &'a [u8; SIGNED], policy: &Policy<'_>, partition: &str) -> Option<Plan<'a>> {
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
    let manual = match (raw[16], raw[17]) {
        (0, 0) if trial == [0; 192] => None,
        (mode @ (1 | 2), limit) if (mode == 1) == (limit == 0) => {
            let candidate = slot(trial)?;
            if candidate.dir == working.dir
                || candidate.archive == working.archive
                || candidate.record == working.record
            {
                return None;
            }
            // Automatic trials require a durable store and a verified watchdog.
            // No physical port currently provides these capabilities.
            (mode == 1).then_some(candidate)
        }
        _ => return None,
    };
    Some(Plan { working, manual })
}

fn path<'a>(out: &'a mut [u8; 255], dir: &str, tail: &str) -> Option<&'a str> {
    let bytes = out.get_mut(..dir.len().checked_add(tail.len())?)?;
    bytes[..dir.len()].copy_from_slice(dir.as_bytes());
    bytes[dir.len()..].copy_from_slice(tail.as_bytes());
    core::str::from_utf8(bytes)
        .ok()
        .filter(|s| fs::valid_path(s))
}

fn read<'a, D: ReadBlocks>(
    disk: &mut D,
    source: &BootSource<'_>,
    policy: &Policy<'_>,
    raw: &'a mut [u8; SIZE],
) -> Result<Option<Slot<'a>>, D::Error> {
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
    if let Some(trial) = plan.manual {
        let mut name = [0; 255];
        let Some(marker) = path(&mut name, source.path(), ".working") else {
            return Ok(None);
        };
        let mut command = [0; 8];
        match fs::read_file(&mut part, marker, &mut command) {
            Err(fs::Error::Missing) => return Ok(Some(trial)),
            Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
            // Malformed or unreadable local overrides never opt into trial.
            _ => {}
        }
    }
    Ok(Some(plan.working))
}

pub fn fetch<'a, D: ReadBlocks>(
    disk: &mut D,
    source: &BootSource<'_>,
    policy: Policy<'_>,
    record: &'a mut [u8; 512],
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Result<Option<split::Download<'a>>, D::Error> {
    let mut raw = [0; SIZE];
    let Some(choice) = read(disk, source, &policy, &mut raw)? else {
        return Ok(None);
    };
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
    parse(body, policy, partition)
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
