#![forbid(unsafe_code)]
#![cfg(feature = "ext4")]

use k0::fs::{Error, open_with_budget, read_file};
use k0::storage::{Block, ReadAt, ReadBlocks};
use std::fs;
use std::path::Path;
use std::process::Command;

struct Disk {
    bytes: Vec<u8>,
    reads: usize,
    limit: usize,
    fail: Option<usize>,
}

impl ReadBlocks for Disk {
    type Error = ();

    fn sectors(&self) -> u32 {
        (self.bytes.len() / 512) as u32
    }

    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
        self.reads += 1;
        assert!(lba < self.sectors() && self.reads <= self.limit);
        if self.fail == Some(self.reads) {
            out[..32].fill(0xff);
            return Err(());
        }
        let offset = lba as usize * 512;
        out.copy_from_slice(&self.bytes[offset..offset + 512]);
        Ok(())
    }
}

fn make_disk(dir: &Path, size: usize, features: &str) -> Disk {
    let image = dir.join("image");
    fs::File::create(&image).unwrap().set_len(16 << 20).unwrap();
    assert!(
        Command::new("mkfs.ext4")
            .args(["-q", "-F", "-b", &size.to_string(), "-O", features, "-d"])
            .arg(dir.join("files"))
            .arg(&image)
            .status()
            .unwrap()
            .success()
    );
    Disk {
        bytes: fs::read(&image).unwrap(),
        reads: 0,
        limit: 256,
        fail: None,
    }
}

#[test]
fn streaming_budget_is_shared_across_calls_and_counts_failed_reads() {
    let dir = std::env::temp_dir().join(format!("k0-ext4-stream-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("files")).unwrap();
    let data: Vec<u8> = (0..257 * 512 + 17).map(|i| (i % 251) as u8).collect();
    fs::write(dir.join("files/item"), &data).unwrap();
    let mut disk = make_disk(&dir, 4096, "64bit");
    fs::remove_dir_all(dir).unwrap();
    let path = "/item";
    let mut scratch = [0; 512];
    let mut out = [0; 4096];

    // The small-file API still counts metadata against the same budget.
    let mut full = vec![0; data.len()];
    assert_eq!(read(&mut disk, path, &mut full), Err(Error::TooLarge));
    assert_eq!(disk.reads, 256);

    disk.reads = 0;
    {
        let mut file = open_with_budget(&mut disk, path, &mut scratch, 0).unwrap();
        assert_eq!(file.size() as usize, data.len());
        assert_eq!(file.read_at(0, &mut out[..1]), Err(Error::TooLarge));
    }
    let lookup = disk.reads;
    let sectors = data.len().div_ceil(512);
    disk.limit = lookup + sectors;
    disk.reads = 0;
    {
        let mut file = open_with_budget(&mut disk, path, &mut scratch, sectors as u32).unwrap();
        // Adjacent chunks share sectors, including across filesystem blocks.
        let mut offset = 0;
        for expected in data.chunks(4093) {
            let part = &mut out[..expected.len()];
            file.read_at(offset, part).unwrap();
            assert_eq!(part, expected);
            offset += expected.len() as u32;
        }
        file.read_at(offset - 1, &mut out[..1]).unwrap();
        assert_eq!(out[0], data[data.len() - 1]);
        assert_eq!(file.read_at(0, &mut out[..1]), Err(Error::TooLarge));
    }
    assert_eq!(disk.reads, lookup + sectors);

    // A failed final transfer consumes the last sector of the budget.
    disk.reads = 0;
    disk.fail = Some(lookup + 2);
    let mut file = open_with_budget(&mut disk, path, &mut scratch, 2).unwrap();
    assert_eq!(file.read_at(511, &mut out[..2]), Err(Error::Io(())));
    assert_eq!(file.read_at(512, &mut out[..1]), Err(Error::TooLarge));
}

fn read(disk: &mut Disk, path: &str, output: &mut [u8]) -> Result<usize, Error<()>> {
    disk.reads = 0;
    read_file(disk, path, output)
}

#[test]
fn read_images_and_reject_bad_metadata() {
    let dir = std::env::temp_dir().join(format!("k0-ext4-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let files = dir.join("files");
    fs::create_dir_all(files.join("boot/sub")).unwrap();
    let data: Vec<u8> = (0..3107).map(|i| (i % 251) as u8).collect();
    fs::write(files.join("boot/sub/item"), &data).unwrap();
    std::os::unix::fs::symlink("item", files.join("boot/sub/link")).unwrap();
    let path = "/boot/sub/item";
    for (size, features) in [(1024, "^64bit"), (2048, "64bit"), (4096, "64bit")] {
        let mut disk = make_disk(&dir, size, features);
        let mut out = [0xaa; 4096];
        assert_eq!(read(&mut disk, path, &mut out), Ok(data.len()));
        assert_eq!(&out[..data.len()], data);
        assert!(out[data.len()..].iter().all(|&b| b == 0xaa));
        let reads = disk.reads;
        for i in 1..=reads {
            disk.fail = Some(i);
            assert_eq!(read(&mut disk, path, &mut out), Err(Error::Io(())));
        }
        // A failed read of B can partially overwrite the cached sector A.
        // Measure the reads through A and fail the next access to B.
        disk.fail = None;
        disk.reads = 0;
        {
            let mut scratch = [0; 512];
            let mut file = k0::fs::open(&mut disk, path, &mut scratch).unwrap();
            file.read_at(0, &mut out[..32]).unwrap();
        }
        let first = disk.reads;
        disk.fail = Some(first + 1);
        disk.reads = 0;
        {
            let mut scratch = [0; 512];
            let mut file = k0::fs::open(&mut disk, path, &mut scratch).unwrap();
            file.read_at(0, &mut out[..32]).unwrap();
            assert_eq!(file.read_at(512, &mut out[..32]), Err(Error::Io(())));
            file.read_at(0, &mut out[..32]).unwrap();
            assert_eq!(&out[..32], &data[..32]);
        }
        assert_eq!(disk.reads, first + 2);
        disk.fail = None;
        disk.reads = 0;
        {
            let mut scratch = [0; 512];
            let mut file = k0::fs::open(&mut disk, path, &mut scratch).unwrap();
            assert_eq!(file.size(), data.len() as u32);
            for (offset, len) in [(3069, 38), (511, 2001), (1023, 3), (3107, 0)] {
                file.read_at(offset as u32, &mut out[..len]).unwrap();
                assert_eq!(&out[..len], &data[offset..offset + len]);
            }
            for bad in [3107, u32::MAX] {
                assert_eq!(file.read_at(bad, &mut out[..1]), Err(Error::TooLarge));
            }
        }
        assert_eq!(read(&mut disk, path, &mut out[..512]), Err(Error::TooLarge));
        assert_eq!(
            read(&mut disk, "/boot/missing", &mut out),
            Err(Error::Missing)
        );
        assert_eq!(
            read(&mut disk, "/boot/sub/link", &mut out),
            Err(Error::Unsupported)
        );
        assert_eq!(
            read(&mut disk, "/boot/sub", &mut out),
            Err(Error::Unsupported)
        );
        let table = if size == 1024 { 2048 } else { size };
        let root = u32::from_le_bytes(disk.bytes[table + 8..table + 12].try_into().unwrap())
            as usize
            * size
            + u16::from_le_bytes(disk.bytes[1112..1114].try_into().unwrap()) as usize;
        let dir_block = u32::from_le_bytes(disk.bytes[root + 60..root + 64].try_into().unwrap())
            as usize
            * size;
        // Independent superblock offsets, including error bits on a clean volume.
        const STATE: usize = 1024 + 58;
        const INCOMPAT: usize = 1024 + 96;
        const NEEDS_REPLAY: u32 = 0x46;
        let state = STATE..STATE + size_of::<u16>();
        let clean = disk.bytes[state.clone()].to_vec();
        for bad in [0u16, 3, 5] {
            disk.bytes[state.clone()].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(read(&mut disk, path, &mut out), Err(Error::Unsupported));
        }
        disk.bytes[state].copy_from_slice(&clean);
        let flags = INCOMPAT..INCOMPAT + size_of::<u32>();
        let saved = disk.bytes[flags.clone()].to_vec();
        disk.bytes[flags.clone()].copy_from_slice(&NEEDS_REPLAY.to_le_bytes());
        assert_eq!(read(&mut disk, path, &mut out), Err(Error::NeedsRecovery));
        disk.bytes[flags].copy_from_slice(&saved);
        for (off, value) in [
            (dir_block + 4, 0u32),
            (root + 60, u32::MAX),
            (table + 8, u32::MAX),
            (1024 + 4, u32::MAX),
            (1024 + 40, 0),
            (1024 + 56, 0),
        ] {
            let saved = disk.bytes[off..off + 4].to_vec();
            disk.bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
            assert!(read(&mut disk, path, &mut out).is_err(), "offset {off}");
            disk.bytes[off..off + 4].copy_from_slice(&saved);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
