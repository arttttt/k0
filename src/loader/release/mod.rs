//! Verify a signed release and extract the selected image from that same copy.
use super::stage;
use crate::{
    boot::buffers::Buffers,
    config::source::BootSource,
    formats::{android, zip},
    fs,
    storage::{ReadAt, ReadBlocks, gpt},
};
use sha2::{Digest, Sha256};

pub mod manifest;
#[cfg(feature = "split")]
pub mod plan;
#[cfg(feature = "split")]
pub mod report;
#[cfg(feature = "split")]
pub mod split;
#[cfg(feature = "trial-model")]
pub mod trial;

#[derive(Clone, Copy)]
pub struct Policy<'a> {
    pub key: &'a [u8; 32],
    pub device: &'a str,
    pub system: &'a str,
    pub archive_sha256: Option<[u8; 32]>,
    pub kernel_version: Option<&'a str>,
}

/// Only fetch constructs this object. Its archive is still unverified.
pub struct Download<'a> {
    expected: [u8; 32],
    archive: &'a [u8],
}

pub struct Prepared<'a> {
    pub buffers: Buffers<'a>,
    pub command: &'a str,
    pub digest: [u8; 32],
}

/// The caller provides a bounded workspace disjoint from all destinations.
pub fn fetch<'a, D: ReadBlocks>(
    disk: &mut D,
    source: &BootSource<'_>,
    path: &str,
    policy: Policy<'_>,
    reserve: impl FnOnce(u32) -> Option<&'a mut [u8]>,
) -> Result<Option<Download<'a>>, D::Error> {
    if source.member() != Some("boot.img") {
        return Ok(None);
    }
    let mut part = match gpt::open(disk, source.partition()) {
        Ok(part) => part,
        Err(gpt::Error::Io(e)) => return Err(e),
        Err(_) => return Ok(None),
    };
    let mut envelope = [0; 1024];
    let len = match fs::read_file(&mut part, path, &mut envelope) {
        Ok(len) => len,
        Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
        Err(_) => return Ok(None),
    };
    let Some(signed) = manifest::verify(
        &envelope[..len],
        policy.key,
        policy.device,
        policy.system,
        policy.kernel_version,
    ) else {
        return Ok(None);
    };
    // A named kit is pinned by the trusted request, even if the other
    // directory also holds a valid signed release. Keep unpinned probes
    // limited to the original kernel-1 profile.
    let selected = match policy.archive_sha256 {
        Some(expected) => signed.sha256 == expected,
        None => signed.sequence == 1,
    };
    if !selected {
        return Ok(None);
    }
    let mut scratch = [0; 512];
    let mut file = match fs::open_with_budget(
        &mut part,
        source.path(),
        &mut scratch,
        signed.size.div_ceil(512),
    ) {
        Ok(file) if file.size() == signed.size => file,
        Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
        _ => return Ok(None),
    };
    let Some(bytes) = reserve(signed.size) else {
        return Ok(None);
    };
    if bytes.len() != signed.size as usize {
        return Ok(None);
    }
    if let Err(e) = file.read_at(0, bytes) {
        bytes.fill(0);
        if let fs::Error::Io(gpt::Error::Io(e)) = e {
            return Err(e);
        }
        return Ok(None);
    }
    Ok(Some(Download {
        expected: signed.sha256,
        archive: bytes,
    }))
}

struct Bytes<'a>(&'a [u8]);

impl ReadAt for Bytes<'_> {
    type Error = ();
    fn size(&self) -> u32 {
        self.0.len() as u32
    }
    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<(), ()> {
        let data = self
            .0
            .get(offset as usize..)
            .and_then(|b| b.get(..out.len()))
            .ok_or(())?;
        out.copy_from_slice(data);
        Ok(())
    }
}

fn digest(bytes: &[u8], expired: impl Fn() -> bool) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    for chunk in bytes.chunks(4096) {
        hash.update(chunk);
        if expired() {
            return None;
        }
    }
    Some(hash.finalize().into())
}

impl<'a> Download<'a> {
    pub fn prepare(
        self,
        reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
        expired: impl Fn() -> bool,
    ) -> Option<Prepared<'a>> {
        let digest = digest(self.archive, expired)?;
        if digest != self.expected {
            return None;
        }
        // No further device access. Both headers and section bytes come
        // from the immutable, authenticated copy, including the command line.
        let mut bytes = Bytes(self.archive);
        let mut member = zip::open(&mut bytes, "boot.img").ok()?;
        let image = self
            .archive
            .get(member.offset() as usize..)?
            .get(..member.size() as usize)?;
        let command = android::command_line(image)?;
        let buffers = stage::copy(&mut member, reserve).ok()??;
        Some(Prepared {
            buffers,
            command,
            digest,
        })
    }
}
