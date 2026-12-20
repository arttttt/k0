#![cfg(feature = "verify")]
#![forbid(unsafe_code)]

use k0::{
    boot::buffers::Buffers,
    config::source::BootSource,
    loader::release::{self, Download, Policy},
    storage::{Block, ReadBlocks},
};
use sha2::{Digest, Sha256};
use std::{env, fs, process};

const ARCHIVE: &str = "/kernels/kernel-1/kernel.zip";
const HASHES: [&str; 3] = [
    "d21b86dd0f89536fae9368087fc4fb770340e6a23714575d6e3da27c9aeb6616",
    "9da320ad2f306ecc7c74f8f6e97c2dd6dc69ee73976d560e00dda118a27015da",
    "87090af4fa2e16717de8b485ebb021bae05c5a8a938e7ac9fce0d59e738afc71",
];

struct Disk {
    bytes: Vec<u8>,
    reads: Vec<u32>,
    fail: Option<u32>,
}

impl ReadBlocks for Disk {
    type Error = u32;

    fn sectors(&self) -> u32 {
        (self.bytes.len() / 512) as u32
    }

    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), u32> {
        self.reads.push(lba);
        let pos = lba as usize * 512;
        out.copy_from_slice(&self.bytes[pos..pos + 512]);
        if self.fail == Some(lba) {
            return Err(lba);
        }
        Ok(())
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb88320 } else { 0 };
        }
    }
    !crc
}

fn disk(manifest: &[u8], zip: &[u8], extra: Option<&std::path::Path>) -> Disk {
    let dir = env::temp_dir().join(format!("k0-release-{}-{}", process::id(), extra.is_some()));
    fs::create_dir(&dir).unwrap();
    let files = dir.join("files/kernels/kernel-1");
    fs::create_dir_all(&files).unwrap();
    fs::write(files.join("latest.json"), manifest).unwrap();
    fs::write(files.join("kernel.zip"), zip).unwrap();
    fs::write(files.join("short.zip"), &zip[..512]).unwrap();
    if let Some(extra) = extra {
        for name in LAYOUTS.iter().flat_map(|(_, paths)| *paths) {
            fs::copy(extra.join(name), files.join(name)).unwrap();
        }
    }
    let image = dir.join("image");
    fs::File::create(&image)
        .unwrap()
        .set_len(if extra.is_some() { 64 << 20 } else { 16 << 20 })
        .unwrap();
    assert!(
        process::Command::new("mkfs.ext4")
            .args(["-q", "-F", "-b", "4096", "-O", "^has_journal", "-d"])
            .arg(dir.join("files"))
            .arg(&image)
            .status()
            .unwrap()
            .success()
    );
    // One GPT entry on each side of the ext4 partition.
    let mut bytes = vec![0; 3 * 512];
    bytes.extend(fs::read(image).unwrap());
    fs::remove_dir_all(dir).unwrap();
    let last = (bytes.len() / 512) as u32 + 1;
    bytes.resize((last as usize + 1) * 512, 0);
    let mut entry = [0; 128];
    entry[0] = 1;
    entry[16] = 2;
    entry[32] = 3;
    entry[40..44].copy_from_slice(&(last - 2).to_le_bytes());
    entry[56..62].copy_from_slice(b"A\0P\0P\0");
    for (here, other, table) in [(1, last, 2), (last, 1, last - 1)] {
        let start = table as usize * 512;
        bytes[start..start + 128].copy_from_slice(&entry);
        let start = here as usize * 512;
        let h = &mut bytes[start..start + 92];
        h[..8].copy_from_slice(b"EFI PART");
        for (i, n) in [
            (8, 0x10000),
            (12, 92),
            (24, here),
            (32, other),
            (40, 3),
            (48, last - 2),
            (72, table),
            (80, 1),
            (84, 128),
            (88, crc32(&entry)),
        ] {
            h[i..i + 4].copy_from_slice(&n.to_le_bytes());
        }
        let crc = crc32(h);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
    }
    Disk {
        bytes,
        reads: Vec::new(),
        fail: None,
    }
}

fn fetch<'a>(
    disk: &mut Disk,
    key: &[u8; 32],
    path: &str,
    work: &'a mut [u8],
) -> Result<Option<Download<'a>>, u32> {
    let source = BootSource::new("APP", path, Some("boot.img")).unwrap();
    let policy = Policy {
        key,
        device: "mocha",
        system: "smokemainline-armhf-v1",
        archive_sha256: None,
        kernel_version: None,
    };
    release::fetch(
        disk,
        &source,
        "/kernels/kernel-1/latest.json",
        policy,
        move |size| {
            assert_eq!(size as usize, work.len());
            Some(work)
        },
    )
}

fn reject<'a>(_: [u32; 3]) -> Option<Buffers<'a>> {
    panic!("reserved destinations before verifying the full archive")
}

#[test]
fn authenticated_kernel_1_snapshot() {
    let Some(path) = env::var_os("K0_TEST_ARCHIVE") else {
        return;
    };
    let zip = fs::read(path).unwrap();
    let manifest = fs::read(env::var_os("K0_TEST_MANIFEST").unwrap()).unwrap();
    let raw = fs::read(env::var_os("K0_TEST_KEY").unwrap()).unwrap();
    let key = raw.as_slice().try_into().unwrap();
    let mut disk = disk(&manifest, &zip, None);
    let mut work = vec![0xa5; zip.len()];

    // A size mismatch must fail before even reserving archive space.
    let short = "/kernels/kernel-1/short.zip";
    assert!(fetch(&mut disk, key, short, &mut []).unwrap().is_none());
    let download = fetch(&mut disk, key, ARCHIVE, &mut work).unwrap().unwrap();
    assert!(download.prepare(reject, || true).is_none());
    assert!(work == zip, "download differs from the supplied archive");

    // Map logical ZIP offsets via the actual sector sequence, independent
    // of ext4 allocation. The last transfer fails after filling the FIFO.
    let first = disk.reads.len() - zip.len().div_ceil(512);
    let sectors = disk.reads.split_off(first);
    disk.fail = sectors.last().copied();
    assert_eq!(fetch(&mut disk, key, ARCHIVE, &mut work).err(), disk.fail);
    assert!(work.iter().all(|&b| b == 0));
    disk.fail = None;

    // The first local record holds boot.img. Derive section offsets from
    // its Android header and also damage the package and end of directory.
    let boot = 30 + b"boot.img".len();
    assert_eq!(&zip[boot..boot + 8], b"ANDROID!");
    let word = |i: usize| u32::from_le_bytes(zip[boot + i..boot + i + 4].try_into().unwrap());
    let sizes = [8, 16, 40].map(word);
    let page = word(36) as usize;
    let mut next = boot + page;
    let mut offsets = Vec::new();
    for size in sizes {
        offsets.push(next + size as usize / 2);
        next += (size as usize).next_multiple_of(page);
    }
    assert_eq!(&zip[next..next + 4], b"PK\x03\x04");
    offsets.extend([next + 512, zip.len() - 1]);
    for offset in offsets {
        let pos = sectors[offset / 512] as usize * 512 + offset % 512;
        disk.bytes[pos] ^= 1;
        let download = fetch(&mut disk, key, ARCHIVE, &mut work).unwrap().unwrap();
        assert!(download.prepare(reject, || false).is_none());
        assert_eq!(work[offset], zip[offset] ^ 1);
        disk.bytes[pos] ^= 1;
    }

    let download = fetch(&mut disk, key, ARCHIVE, &mut work).unwrap().unwrap();
    disk.bytes.fill(0);
    let mut parts = sizes.map(|size| vec![0; size as usize]);
    let buffers = Buffers {
        starts: [0x84000000, 0x85000000, 0x86000000],
        parts: parts.each_mut().map(Vec::as_mut_slice),
    };
    let prepared = download
        .prepare(
            |requested| {
                assert_eq!(requested, sizes);
                Some(buffers)
            },
            || false,
        )
        .unwrap();
    assert_eq!(prepared.digest, <[u8; 32]>::from(Sha256::digest(&zip)));
    // Independent check against the legacy boot_img_hdr in the fixture.
    const CMDLINE_OFFSET: usize = 64;
    const CMDLINE_SIZE: usize = 512;
    let start = boot + CMDLINE_OFFSET;
    let cmd = &zip[start..start + CMDLINE_SIZE];
    assert_eq!(
        prepared.command.as_bytes(),
        cmd.split(|&b| b == 0).next().unwrap()
    );
    for (part, hash) in prepared.buffers.parts.into_iter().zip(HASHES) {
        let expected: [u8; 32] =
            std::array::from_fn(|i| u8::from_str_radix(&hash[2 * i..2 * i + 2], 16).unwrap());
        assert_eq!(<[u8; 32]>::from(Sha256::digest(part)), expected);
    }
}

const LAYOUTS: &[(&str, &[&str])] = &[
    ("legacy", &["legacy.json", "boot.img"]),
    ("fit", &["fit.json", "boot.itb"]),
    (
        "split",
        &["split.json", "zImage", "initramfs.cpio.gz", "board.dtb"],
    ),
];

#[test]
#[ignore = "generate the kernel-1 layout fixtures with tests/integration/kit_layouts.py"]
fn compare_layout_reads() {
    use k0::storage::{ReadAt, gpt};
    let root = std::path::PathBuf::from(env::var_os("K0_TEST_LAYOUT").unwrap());
    let zip = fs::read(env::var_os("K0_TEST_ARCHIVE").unwrap()).unwrap();
    let manifest = fs::read(env::var_os("K0_TEST_MANIFEST").unwrap()).unwrap();
    let key = fs::read(env::var_os("K0_TEST_KEY").unwrap()).unwrap();
    let mut disk = disk(&manifest, &zip, Some(&root));
    let mut work = vec![0; zip.len()];
    let download = fetch(
        &mut disk,
        key.as_slice().try_into().unwrap(),
        ARCHIVE,
        &mut work,
    )
    .unwrap()
    .unwrap();
    let names = ["zImage", "initramfs.cpio.gz", "board.dtb"];
    let mut parts =
        names.map(|name| vec![0; fs::metadata(root.join(name)).unwrap().len() as usize]);
    let buffers = Buffers {
        starts: [0x84000000, 0x85000000, 0x86000000],
        parts: parts.each_mut().map(Vec::as_mut_slice),
    };
    let checked = download.prepare(|_| Some(buffers), || false).unwrap();
    for (bytes, name) in checked.buffers.parts.into_iter().zip(names) {
        assert!(bytes == fs::read(root.join(name)).unwrap().as_slice());
    }
    let sectors = zip.len().div_ceil(512) + manifest.len().div_ceil(512);
    let total = disk.reads.len();
    println!(
        "ZIP: {total} sector reads ({sectors} data, {} metadata)",
        total - sectors
    );

    // Same GPT and ext4 image, cold lookup for each file. Include each
    // layout's unsigned descriptor in the count. Measure I/O only.
    for (layout, paths) in LAYOUTS {
        disk.reads.clear();
        let mut part = gpt::open(&mut disk, "APP").unwrap();
        let mut sectors = 0;
        for name in *paths {
            let expected = fs::read(root.join(name)).unwrap();
            let count = expected.len().div_ceil(512);
            let mut scratch = [0; 512];
            let mut file = k0::fs::open_with_budget(
                &mut part,
                &format!("/kernels/kernel-1/{name}"),
                &mut scratch,
                count as u32,
            )
            .unwrap();
            assert_eq!(file.size() as usize, expected.len());
            let mut bytes = vec![0; expected.len()];
            file.read_at(0, &mut bytes).unwrap();
            assert!(bytes == expected);
            sectors += count;
        }
        let total = disk.reads.len();
        println!(
            "{layout}: {total} sector reads ({sectors} data, {} metadata)",
            total - sectors
        );
    }
}
