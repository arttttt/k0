//! The loader against the reference K0TRY version 2 records. They come
//! from tests/k0try_vectors.py, an encoder written from docs/trials.md.
#![cfg(feature = "trial-model")]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;
use k0::{
    config::{request::TrialState, source::BootSource},
    loader::release::{
        Policy,
        plan::{self, Admission, Control},
        report::Reason,
        trial::{
            Kit, StateIo,
            app::{AppTail, Tail, Watchdog, confirm},
        },
    },
    storage::{Block, ReadBlocks},
};
use sha2::{Digest, Sha256};
use std::{
    fs, process,
    sync::atomic::{AtomicUsize, Ordering},
};

const KEY: &[u8; 32] = include_bytes!("vectors/k0try-v2/public.raw");
const PLAN: &[u8; plan::SIZE] = include_bytes!("vectors/k0try-v2/plan.bin");
const FRESH: &Block = include_bytes!("vectors/k0try-v2/fresh.bin");
const SPENT: &Block = include_bytes!("vectors/k0try-v2/spent.bin");
const CONFIRMED: &Block = include_bytes!("vectors/k0try-v2/confirmed.bin");

const PERIOD_MS: u32 = 30_000;
const PATH: &str = "/kernels/boot-plan.bin";
// The filesystem ends exactly where the 1 MiB tail starts.
const START: u32 = 40;
const FS_SECTORS: u32 = 7 * 2048;
const PART_SECTORS: u32 = FS_SECTORS + 2048;
const A: u32 = START + PART_SECTORS - 2048;
const B: u32 = START + PART_SECTORS - 1024;

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Pending(u32),
    Ready,
    Skip(Reason),
}

const UNAVAILABLE: Seen = Seen::Skip(Reason::Unavailable);

struct Disk {
    bytes: Vec<u8>,
    // A written sector, or None for a flush.
    events: Vec<Option<u32>>,
}

impl Disk {
    fn range(lba: u32) -> core::ops::Range<usize> {
        let start = lba as usize * 512;
        start..start + 512
    }

    fn sector(&self, lba: u32) -> &[u8] {
        &self.bytes[Self::range(lba)]
    }

    fn put(&mut self, lba: u32, data: &Block) {
        self.bytes[Self::range(lba)].copy_from_slice(data);
    }

    fn pair(&mut self, a: &Block, b: &Block) {
        self.put(A, a);
        self.put(B, b);
    }
}

impl ReadBlocks for Disk {
    type Error = ();

    fn sectors(&self) -> u32 {
        (self.bytes.len() / 512) as u32
    }

    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
        out.copy_from_slice(self.sector(lba));
        Ok(())
    }
}

impl StateIo for Disk {
    fn write_record(&mut self, op: k0::loader::release::trial::Write<'_>) -> Result<(), ()> {
        let (lba, data) = (op.sector(), op.bytes());
        self.events.push(Some(lba));
        self.put(lba, data);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ()> {
        self.events.push(None);
        Ok(())
    }
}

#[derive(Default)]
struct Dog {
    armed: Vec<u32>,
}

impl Watchdog for Dog {
    fn ready(&self, period_ms: u32) -> bool {
        period_ms == PERIOD_MS
    }

    fn arm(&mut self, period_ms: u32) -> plan::WatchdogState {
        self.armed.push(period_ms);
        plan::WatchdogState::Armed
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

/// A clean ext4 volume holding the signed plan, between two GPT copies.
fn disk() -> Disk {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("k0-k0try-{}-{next}", process::id()));
    fs::create_dir(&dir).unwrap();
    let kernels = dir.join("files/kernels");
    fs::create_dir_all(&kernels).unwrap();
    fs::write(kernels.join("boot-plan.bin"), PLAN).unwrap();
    let image = dir.join("image");
    fs::File::create(&image)
        .unwrap()
        .set_len(u64::from(FS_SECTORS) * 512)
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
    let volume = fs::read(&image).unwrap();
    fs::remove_dir_all(dir).unwrap();

    let end = START + PART_SECTORS - 1;
    // Backup entries and header follow the partition.
    let other = end + 2;
    let mut bytes = vec![0; (other as usize + 1) * 512];
    let at = START as usize * 512;
    bytes[at..at + volume.len()].copy_from_slice(&volume);
    let mut entry = [0; 128];
    entry[0] = 1;
    entry[16] = 2;
    entry[32..36].copy_from_slice(&START.to_le_bytes());
    entry[40..44].copy_from_slice(&end.to_le_bytes());
    entry[56..62].copy_from_slice(b"A\0P\0P\0");
    for (here, peer, table) in [(1, other, 2), (other, 1, other - 1)] {
        let start = table as usize * 512;
        bytes[start..start + 128].copy_from_slice(&entry);
        let start = here as usize * 512;
        let header = &mut bytes[start..start + 92];
        header[..8].copy_from_slice(b"EFI PART");
        for (i, n) in [
            (8, 0x10000),
            (12, 92),
            (24, here),
            (32, peer),
            (40, START),
            (48, end),
            (72, table),
            (80, 1),
            (84, 128),
            (88, crc32(&entry)),
        ] {
            header[i..i + 4].copy_from_slice(&n.to_le_bytes());
        }
        let crc = crc32(header);
        header[16..20].copy_from_slice(&crc.to_le_bytes());
    }
    let mut disk = Disk {
        bytes,
        events: Vec::new(),
    };
    disk.pair(FRESH, FRESH);
    disk
}

fn tail() -> Tail<'static> {
    let period = NonZeroU32::new(PERIOD_MS).unwrap();
    Tail::requested(Some(TrialState::AppTailV1), "APP", period).unwrap()
}

fn control() -> AppTail<'static, Dog> {
    AppTail {
        tail: Some(tail()),
        watchdog: Dog::default(),
    }
}

fn source() -> BootSource<'static> {
    BootSource::new("APP", PATH, None).unwrap()
}

fn policy() -> Policy<'static> {
    Policy {
        key: KEY,
        device: "mocha",
        system: "smokemainline-armhf-v1",
        archive_sha256: None,
        kernel_version: None,
    }
}

fn inspect(disk: &mut Disk) -> Seen {
    let mut control = control();
    match control
        .inspect(
            disk,
            &source(),
            &plan::verify(PLAN, &policy(), "APP").unwrap(),
        )
        .unwrap()
    {
        Admission::Pending { watchdog_ms, .. } => Seen::Pending(watchdog_ms.get()),
        Admission::Ready => Seen::Ready,
        Admission::Skip(reason) => Seen::Skip(reason),
    }
}

#[test]
fn only_the_three_documented_pairs_are_accepted() {
    let mut disk = disk();
    let records = [FRESH, SPENT, CONFIRMED];
    for (a, first) in records.into_iter().enumerate() {
        for (b, second) in records.into_iter().enumerate() {
            disk.pair(first, second);
            let expected = match (a, b) {
                (0, 0) => Seen::Pending(PERIOD_MS),
                (0, 1) => Seen::Skip(Reason::Exhausted),
                (2, 1) => Seen::Ready,
                _ => UNAVAILABLE,
            };
            assert_eq!(inspect(&mut disk), expected, "pair {a} {b}");
        }
    }
    assert!(disk.events.is_empty());
}

#[test]
fn debit_and_confirmation_write_the_reference_records() {
    let mut disk = disk();
    let mut control = control();
    let Admission::Pending { token, .. } = control
        .inspect(
            &mut disk,
            &source(),
            &plan::verify(PLAN, &policy(), "APP").unwrap(),
        )
        .unwrap()
    else {
        panic!("fresh records did not offer an attempt");
    };
    assert_eq!(
        control.commit(&mut disk, token, PERIOD_MS).unwrap(),
        plan::Commit::Armed
    );
    assert_eq!(control.watchdog.armed, [PERIOD_MS]);
    assert_eq!(disk.events, [Some(B), None]);
    assert_eq!(disk.sector(A), FRESH);
    assert_eq!(disk.sector(B), SPENT);
    disk.events.clear();

    let generation = u64::from_le_bytes(PLAN[8..16].try_into().unwrap());
    let mut ticket = Sha256::digest(PLAN).to_vec();
    ticket.extend(generation.to_be_bytes());
    ticket.push(1);
    let running = Kit {
        archive: PLAN[448..480].try_into().unwrap(),
        descriptor: PLAN[480..512].try_into().unwrap(),
    };
    let report = |disk: &mut Disk, ticket: &[u8], running: Kit, healthy: bool| {
        confirm(disk, tail(), &source(), &policy(), ticket, running, healthy).unwrap()
    };
    let mut wrong = ticket.clone();
    wrong[40] = 2;
    let other = Kit {
        descriptor: running.archive,
        ..running
    };
    assert!(!report(&mut disk, &wrong, running, true));
    assert!(!report(&mut disk, &ticket, other, true));
    assert!(!report(&mut disk, &ticket, running, false));
    assert!(disk.events.is_empty());

    assert!(report(&mut disk, &ticket, running, true));
    assert_eq!(disk.events, [Some(A), None]);
    assert_eq!(disk.sector(A), CONFIRMED);
    assert_eq!(disk.sector(B), SPENT);
    assert_eq!(inspect(&mut disk), Seen::Ready);
}

#[test]
fn any_changed_byte_invalidates_either_record() {
    let mut disk = disk();
    // Each record in each slot where a valid pair can hold it.
    for (a, b, lba) in [
        (FRESH, FRESH, A),
        (FRESH, FRESH, B),
        (FRESH, SPENT, B),
        (CONFIRMED, SPENT, A),
    ] {
        disk.pair(a, b);
        for offset in 0..512 {
            let pos = lba as usize * 512 + offset;
            disk.bytes[pos] ^= 1;
            assert_eq!(
                inspect(&mut disk),
                UNAVAILABLE,
                "sector {lba} byte {offset}"
            );
            disk.bytes[pos] ^= 1;
        }
    }
    assert!(disk.events.is_empty());
}

#[test]
fn a_valid_checksum_does_not_excuse_a_changed_field() {
    let mut disk = disk();
    for record in [FRESH, SPENT, CONFIRMED] {
        assert_eq!(record[508..], crc32(&record[..508]).to_le_bytes());
    }
    for offset in [0, 6, 8, 16, 17, 18, 19, 24, 56, 88, 120, 128, 507] {
        let mut changed = *FRESH;
        changed[offset] ^= 1;
        let crc = crc32(&changed[..508]);
        changed[508..].copy_from_slice(&crc.to_le_bytes());
        disk.pair(&changed, &changed);
        assert_eq!(inspect(&mut disk), UNAVAILABLE, "byte {offset}");
    }
}

#[test]
fn the_tail_must_stay_outside_the_filesystem() {
    let mut disk = disk();
    assert_eq!(inspect(&mut disk), Seen::Pending(PERIOD_MS));
    // Low and high words of the ext4 block count.
    let superblock = (START as usize + 2) * 512;
    let blocks = FS_SECTORS / 8;
    for (offset, value) in [(4, blocks + 1), (336, 1)] {
        let at = superblock + offset;
        let old: [u8; 4] = disk.bytes[at..at + 4].try_into().unwrap();
        disk.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(inspect(&mut disk), UNAVAILABLE, "superblock {offset}");
        disk.bytes[at..at + 4].copy_from_slice(&old);
    }
    assert_eq!(inspect(&mut disk), Seen::Pending(PERIOD_MS));
}
