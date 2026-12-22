//! Signed, fixed-layout kit. Read each section directly into its final grant.
use super::{
    Policy, Prepared,
    hash::{HashEngine, Portable, digest},
    manifest,
};
use crate::{
    boot::buffers::{Buffers, Pending},
    config::source::BootSource,
    fs,
    loader::stage,
    storage::{ReadAt, ReadBlocks, gpt},
};
use ed25519_dalek::{Signature, VerifyingKey};

// The edited tree must still fit the FDT reader's limit.
const MAX_INPUT_TREE: usize =
    crate::formats::fdt::MAX_TREE - crate::boot::placement::TREE_EDIT_BYTES as usize;

pub(super) const KERNEL: &str = "/zImage";
pub(super) const MANIFEST: &str = "/kernel-manifest.bin";
pub(super) const LEGACY_MANIFEST: &str = "/kit.bin";

/// Boundaries between operations on a signed kit. The observer never
/// receives a key, mutable storage or a vote in the boot decision.
#[derive(Clone, Copy)]
pub enum Step {
    Partition,
    PlanFile,
    PlanCheck,
    ManifestFile,
    ManifestCheck,
    Reserve,
    Components,
}

pub struct Reader<'a, F> {
    pub policy: Policy<'a>,
    pub begin: F,
}

impl Policy<'_> {
    pub fn reader(&self) -> Reader<'_, impl Fn(Step)> {
        Reader {
            policy: *self,
            begin: |_| {},
        }
    }
}

struct Header<'a> {
    command: &'a str,
    archive: [u8; 32],
    sizes: [u32; 3],
    hashes: [[u8; 32]; 3],
}

/// The header has been authenticated. The section data is still untrusted.
pub struct Download<'a> {
    header: Header<'a>,
    pending: Pending<'a>,
}

pub(super) fn string(field: &[u8]) -> Option<&str> {
    let end = field.iter().position(|&b| b == 0)?;
    if end == 0 || field[end..].iter().any(|&b| b != 0) {
        return None;
    }
    let text = &field[..end];
    if !text.iter().all(|b| (32..=126).contains(b)) {
        return None;
    }
    core::str::from_utf8(text).ok()
}

fn parse<'a>(data: &'a [u8; 448], policy: &Policy<'_>) -> Option<Header<'a>> {
    let sequence = u32::from_le_bytes(data[8..12].try_into().ok()?);
    let archive = policy.archive_sha256?;
    let version = string(&data[84..148])?;
    if &data[..8] != b"K0KIT\0\x01\0"
        || !(1..=i32::MAX as u32).contains(&sequence)
        || data[12..20] != [0; 8]
        || string(&data[20..52])? != policy.device
        || string(&data[52..84])? != policy.system
        || !manifest::identifier(version)
        || policy
            .kernel_version
            .is_some_and(|expected| version != expected)
        || data[276..308] != archive
        || data[308..340] == [0; 32]
    {
        return None;
    }
    let mut sizes = [0; 3];
    let mut hashes = [[0; 32]; 3];
    let mut remaining = crate::boot::MAX_PAYLOAD;
    for (i, section) in data[340..].as_chunks::<36>().0.iter().enumerate() {
        sizes[i] = u32::from_le_bytes(section[..4].try_into().ok()?);
        remaining = remaining.checked_sub(sizes[i])?;
        hashes[i].copy_from_slice(&section[4..]);
    }
    if sizes.contains(&0) || sizes[2] as usize > MAX_INPUT_TREE {
        return None;
    }
    Some(Header {
        command: string(&data[148..276])?,
        archive,
        sizes,
        hashes,
    })
}

fn authenticate<'a>(record: &'a [u8; 512], policy: &Policy<'_>) -> Option<&'a [u8; 448]> {
    let (data, signature) = record.split_first_chunk::<448>()?;
    let signature = Signature::from_slice(signature).ok()?;
    VerifyingKey::from_bytes(policy.key)
        .ok()?
        .verify_strict(data, &signature)
        .ok()?;
    Some(data)
}

fn read_parts<D: ReadBlocks>(
    disk: &mut D,
    dir: &str,
    sizes: [u32; 3],
    buffers: &mut Buffers<'_>,
) -> Result<(), fs::Error<D::Error>> {
    let mut path = [0; fs::MAX_PATH];
    path[..dir.len()].copy_from_slice(dir.as_bytes());
    // This image is loaded at an arbitrary address without relocations.
    // Keep the names PC-relative instead of storing a table of pointers.
    let mut read = |i: usize, name: &str| {
        let end = dir.len() + name.len();
        let full = path.get_mut(..end).ok_or(fs::Error::InvalidPath)?;
        full[dir.len()..].copy_from_slice(name.as_bytes());
        let file = core::str::from_utf8(full).map_err(|_| fs::Error::InvalidPath)?;
        let size = sizes[i];
        let mut scratch = [0; 512];
        let mut input = fs::open_with_budget(disk, file, &mut scratch, size.div_ceil(512))?;
        let dst = &mut buffers.parts[i];
        if input.size() != size || (i != 2 && dst.len() != size as usize) {
            return Err(fs::Error::Format);
        }
        let bytes = dst.get_mut(..size as usize).ok_or(fs::Error::TooLarge)?;
        input.read_at(0, bytes)
    };
    read(0, KERNEL)?;
    read(1, "/initramfs.cpio.gz")?;
    read(2, "/board.dtb")
}

pub fn fetch<'a, D: ReadBlocks>(
    disk: &mut D,
    source: &BootSource<'_>,
    path: &str,
    reader: &Reader<'_, impl Fn(Step)>,
    kit_sha256: &[u8; 32],
    record: &'a mut [u8; 512],
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Result<Option<Download<'a>>, D::Error> {
    let Some(dir) = source.path().strip_suffix(KERNEL) else {
        return Ok(None);
    };
    if source.member().is_some()
        || path
            .strip_suffix(MANIFEST)
            .or_else(|| path.strip_suffix(LEGACY_MANIFEST))
            != Some(dir)
    {
        return Ok(None);
    }
    (reader.begin)(Step::Partition);
    let mut part = match gpt::open(disk, source.partition()) {
        Ok(part) => part,
        Err(gpt::Error::Io(e)) => return Err(e),
        Err(_) => return Ok(None),
    };
    (reader.begin)(Step::ManifestFile);
    match fs::read_file(&mut part, path, record) {
        Ok(512) => {}
        Err(fs::Error::Io(gpt::Error::Io(e))) => return Err(e),
        _ => return Ok(None),
    }
    // Pin the entire signed record before granting any destination RAM.
    // The archive digest inside it identifies the release independently.
    if digest(record, &mut Portable, || false).as_ref() != Some(kit_sha256) {
        return Ok(None);
    }
    (reader.begin)(Step::ManifestCheck);
    let Some(body) = authenticate(record, &reader.policy) else {
        return Ok(None);
    };
    (reader.begin)(Step::ManifestFile);
    let Some(header) = parse(body, &reader.policy) else {
        return Ok(None);
    };
    (reader.begin)(Step::Reserve);
    let Some(mut buffers) = reserve(header.sizes) else {
        return Ok(None);
    };
    (reader.begin)(Step::Components);
    if let Err(error) = read_parts(&mut part, dir, header.sizes, &mut buffers) {
        buffers.clear();
        if let fs::Error::Io(gpt::Error::Io(e)) = error {
            return Err(e);
        }
        return Ok(None);
    }
    Ok(Some(Download {
        header,
        pending: Pending::new(buffers),
    }))
}

impl<'a> Download<'a> {
    /// Never hash the extra DTB edit space.
    pub fn prepare(self, expired: impl Fn() -> bool) -> Option<Prepared<'a>> {
        self.prepare_with(&mut Portable, expired, || {})
    }

    pub fn prepare_with(
        self,
        engine: &mut impl HashEngine,
        expired: impl Fn() -> bool,
        hashed: impl FnOnce(),
    ) -> Option<Prepared<'a>> {
        let header = &self.header;
        let buffers = self.pending.buffers()?;
        let valid = buffers.parts.iter().enumerate().all(|(i, part)| {
            let bytes = &part[..header.sizes[i] as usize];
            digest(bytes, engine, &expired) == Some(header.hashes[i])
        });
        hashed();
        if !valid || !stage::valid(&buffers.parts, header.sizes[2]) {
            return None;
        }
        Some(Prepared {
            buffers: self.pending.accept()?,
            command: header.command,
            digest: header.archive,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy<'static> {
        Policy {
            key: &[0; 32],
            device: "board",
            system: "os",
            archive_sha256: Some([1; 32]),
            kernel_version: None,
        }
    }

    fn header() -> [u8; 448] {
        let mut data = [0; 448];
        data[..8].copy_from_slice(b"K0KIT\0\x01\0");
        data[8] = 1;
        data[20..25].copy_from_slice(b"board");
        data[52..54].copy_from_slice(b"os");
        data[84..87].copy_from_slice(b"1.0");
        data[148..153].copy_from_slice(b"quiet");
        data[276..308].fill(1);
        data[308..340].fill(2);
        for i in [340, 376, 412] {
            data[i] = 64;
        }
        data
    }

    #[test]
    fn header_requires_one_canonical_profile_and_a_pin() {
        let data = header();
        let parsed = parse(&data, &policy()).unwrap();
        assert_eq!(parsed.command, "quiet");
        assert_eq!(parsed.sizes, [64; 3]);
        let mut unpinned = policy();
        unpinned.archive_sha256 = None;
        assert!(parse(&data, &unpinned).is_none());
        for i in [0, 6, 12, 19, 20, 26, 52, 83, 88, 154, 275, 276] {
            let mut bad = data;
            bad[i] ^= 1;
            assert!(parse(&bad, &policy()).is_none(), "offset {i}");
        }
        for (range, value) in [
            (84..85, b'/'),
            (148..149, 10),
            (148..276, 65),
            (308..340, 0),
        ] {
            let mut bad = data;
            bad[range].fill(value);
            assert!(parse(&bad, &policy()).is_none());
        }
    }

    #[test]
    fn version_is_checked_before_reading_any_section() {
        let mut selected = policy();
        selected.kernel_version = Some("1.0");
        assert!(parse(&header(), &selected).is_some());
        selected.kernel_version = Some("1.0.1");
        assert!(parse(&header(), &selected).is_none());
    }

    #[test]
    fn exact_section_and_tree_limits_are_inclusive() {
        let mut data = header();
        let mib = 1024_u32 * 1024;
        let edit = 16 * 1024;
        for (offset, size) in [(340, 17 * mib), (376, mib + edit), (412, 2 * mib - edit)] {
            data[offset..offset + 4].copy_from_slice(&size.to_le_bytes());
        }
        assert!(parse(&data, &policy()).is_some());
        data[340] += 1;
        assert!(parse(&data, &policy()).is_none());
    }

    #[test]
    fn lengths_are_bounded_before_reservation() {
        for (offset, number) in [
            (8, 0),
            (8, i32::MAX as u32 + 1),
            (340, crate::boot::MAX_PAYLOAD),
            (376, u32::MAX),
            (412, 2 * 1024 * 1024 - 16 * 1024 + 1),
            (340, 0),
            (376, 0),
            (412, 0),
        ] {
            let mut bad = header();
            bad[offset..offset + 4].copy_from_slice(&number.to_le_bytes());
            assert!(parse(&bad, &policy()).is_none());
        }
    }

    #[test]
    fn losing_the_download_before_prepare_clears_the_entire_grant() {
        let data = header();
        let mut kernel = [1; 64];
        let mut ramdisk = [2; 64];
        let mut tree = [3; 96];
        drop(Download {
            header: parse(&data, &policy()).unwrap(),
            pending: Pending::new(Buffers {
                starts: [0; 3],
                parts: [&mut kernel, &mut ramdisk, &mut tree],
            }),
        });
        assert_eq!(kernel, [0; 64]);
        assert_eq!(ramdisk, [0; 64]);
        assert_eq!(tree, [0; 96]);
    }

    #[test]
    fn timeout_during_last_hash_clears_all_grants_including_edit_space() {
        let data = header();
        let mut header = parse(&data, &policy()).unwrap();
        let mut kernel = [1; 64];
        let mut ramdisk = [2; 64];
        let mut tree = [3; 96];
        header.hashes = [1, 2, 3].map(|b| digest(&[b; 64], &mut Portable, || false).unwrap());
        let buffers = Buffers {
            starts: [0; 3],
            parts: [&mut kernel, &mut ramdisk, &mut tree],
        };
        let download = Download {
            header,
            pending: Pending::new(buffers),
        };
        let calls = core::cell::Cell::new(0);
        let result = download.prepare(|| {
            calls.set(calls.get() + 1);
            calls.get() == 3
        });
        assert!(result.is_none());
        assert_eq!(calls.get(), 3);
        assert_eq!(kernel, [0; 64]);
        assert_eq!(ramdisk, [0; 64]);
        assert_eq!(tree, [0; 96]);
    }
}
