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
            Kit, StateIo, Write,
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
const END: u32 = START + PART_SECTORS - 1;
const A: u32 = START + PART_SECTORS - 2048;
const B: u32 = START + PART_SECTORS - 1024;
// Unused space after the partition lets a test grow it.
const SPARE: u32 = 8;

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Pending(u32),
    Ready,
    Skip(Reason),
}

const UNAVAILABLE: Seen = Seen::Skip(Reason::Unavailable);
// Cuts around every field that differs between two phases of a record.
const CUTS: [usize; 11] = [0, 17, 18, 19, 120, 121, 256, 508, 509, 511, 512];

#[derive(Clone, Copy)]
enum Fault {
    /// The read with this number fails. All others succeed.
    Read(usize),
    /// Only the first `len` bytes reach the medium.
    Write { len: usize, fail: bool },
    /// The flush fails, with or without losing the cached write.
    Flush { lost: bool },
}

struct Disk {
    bytes: Vec<u8>,
    // A written sector, or None for a flush.
    events: Vec<Option<u32>>,
    fault: Option<Fault>,
    reads: usize,
    undo: Option<(u32, Block)>,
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

    /// The same medium after a restart, optionally with a new fault.
    fn with(&self, fault: Option<Fault>) -> Self {
        Self {
            bytes: self.bytes.clone(),
            events: Vec::new(),
            fault,
            reads: 0,
            undo: None,
        }
    }
}

impl ReadBlocks for Disk {
    type Error = ();

    fn sectors(&self) -> u32 {
        (self.bytes.len() / 512) as u32
    }

    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
        let number = self.reads;
        self.reads += 1;
        if matches!(self.fault, Some(Fault::Read(n)) if n == number) {
            return Err(());
        }
        out.copy_from_slice(self.sector(lba));
        Ok(())
    }
}

impl StateIo for Disk {
    fn write_record(&mut self, op: Write<'_>) -> Result<(), ()> {
        let (lba, data) = (op.sector(), op.bytes());
        self.events.push(Some(lba));
        self.undo = Some((lba, self.sector(lba).try_into().unwrap()));
        let Some(Fault::Write { len, fail }) = self.fault else {
            self.put(lba, data);
            return Ok(());
        };
        let start = Self::range(lba).start;
        self.bytes[start..start + len].copy_from_slice(&data[..len]);
        if fail { Err(()) } else { Ok(()) }
    }

    fn flush(&mut self) -> Result<(), ()> {
        self.events.push(None);
        let Some(Fault::Flush { lost }) = self.fault else {
            return Ok(());
        };
        if let Some((lba, old)) = self.undo.filter(|_| lost) {
            self.put(lba, &old);
        }
        Err(())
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

/// Both GPT copies with one partition from START to `end`.
fn table(bytes: &mut [u8], end: u32) {
    table_at(bytes, START, end);
}

fn table_at(bytes: &mut [u8], first: u32, end: u32) {
    let other = (bytes.len() / 512) as u32 - 1;
    let mut entry = [0; 128];
    entry[0] = 1;
    entry[16] = 2;
    entry[32..36].copy_from_slice(&first.to_le_bytes());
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
            (16, 0),
            (24, here),
            (32, peer),
            (40, START),
            (48, other - 2),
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

    // Backup entries and header follow the partition and the spare space.
    let mut bytes = vec![0; (END + SPARE + 3) as usize * 512];
    let at = START as usize * 512;
    bytes[at..at + volume.len()].copy_from_slice(&volume);
    // A tail of nonzero neighbours exposes any stray write.
    bytes[A as usize * 512..(END + 1) as usize * 512].fill(0xa5);
    table(&mut bytes, END);
    let mut disk = Disk {
        bytes,
        events: Vec::new(),
        fault: None,
        reads: 0,
        undo: None,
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

fn signed() -> plan::Plan<'static> {
    plan::verify(PLAN, &policy(), "APP").unwrap()
}

fn inspect(disk: &mut Disk) -> Seen {
    let mut control = control();
    match control.inspect(disk, &source(), &signed()).unwrap() {
        Admission::Pending { watchdog_ms, .. } => Seen::Pending(watchdog_ms.get()),
        Admission::Ready => Seen::Ready,
        Admission::Skip(reason) => Seen::Skip(reason),
    }
}

fn ticket() -> Vec<u8> {
    let generation = u64::from_le_bytes(PLAN[8..16].try_into().unwrap());
    let mut ticket = Sha256::digest(PLAN).to_vec();
    ticket.extend(generation.to_be_bytes());
    ticket.push(1);
    ticket
}

fn running() -> Kit {
    Kit {
        archive: PLAN[448..480].try_into().unwrap(),
        descriptor: PLAN[480..512].try_into().unwrap(),
    }
}

/// Inspect and, if an attempt is offered, debit it. Also report arming.
fn debit(disk: &mut Disk, signed: &plan::Plan<'_>) -> (Result<Option<plan::Commit>, ()>, bool) {
    let mut control = control();
    let result = match control.inspect(disk, &source(), signed) {
        Ok(Admission::Pending { token, watchdog_ms }) => {
            control.commit(disk, token, watchdog_ms.get()).map(Some)
        }
        Ok(_) => Ok(None),
        Err(()) => Err(()),
    };
    (result, !control.watchdog.armed.is_empty())
}

/// A timely confirmation of the running trial kit.
fn accept(disk: &mut Disk) -> Result<bool, ()> {
    confirm(
        disk,
        tail(),
        &source(),
        &policy(),
        &ticket(),
        running(),
        true,
    )
}

/// The next boot must decide from what reached the medium, and only that.
fn restart(disk: &Disk) -> Seen {
    let expected = match (disk.sector(A), disk.sector(B)) {
        (a, b) if a == FRESH && b == FRESH => Seen::Pending(PERIOD_MS),
        (a, b) if a == FRESH && b == SPENT => Seen::Skip(Reason::Exhausted),
        (a, b) if a == CONFIRMED && b == SPENT => Seen::Ready,
        _ => UNAVAILABLE,
    };
    assert_eq!(inspect(&mut disk.with(None)), expected);
    expected
}

fn only_changed(before: &Disk, after: &Disk, target: u32) {
    let sectors = before.bytes.chunks(512).zip(after.bytes.chunks(512));
    for (lba, (old, new)) in sectors.enumerate() {
        assert!(old == new || lba as u32 == target, "sector {lba} changed");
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

    let (ticket, running) = (ticket(), running());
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

#[test]
fn the_tail_alignment_is_absolute() {
    let mut disk = disk();
    let first = START + 1;
    let at = Disk::range(first).start;
    disk.bytes
        .copy_within(Disk::range(START).start..Disk::range(END).end, at);
    table_at(&mut disk.bytes, first, END + 1);
    // The relative offsets are aligned, but the physical sectors are not.
    assert_eq!(inspect(&mut disk), UNAVAILABLE);
    // Extend the partition up to the next absolute 4 KiB boundary.
    let end = END + SPARE;
    table_at(&mut disk.bytes, first, end);
    disk.put(A + SPARE, FRESH);
    disk.put(B + SPARE, FRESH);
    assert_eq!(inspect(&mut disk), Seen::Pending(PERIOD_MS));
    assert!(disk.events.is_empty());
}

#[test]
fn a_failed_read_during_the_debit_never_arms() {
    let clean = disk();
    let signed = signed();
    let mut reference = clean.with(None);
    assert_eq!(
        debit(&mut reference, &signed),
        (Ok(Some(plan::Commit::Armed)), true)
    );
    // Only the final A and B readback follows the write and flush.
    let readback = reference.reads - 2;
    for number in 0.. {
        let mut disk = clean.with(Some(Fault::Read(number)));
        let (result, armed) = debit(&mut disk, &signed);
        if result.is_ok() {
            // Every read of a whole debit has failed once.
            assert!(disk.reads <= number);
            assert_eq!(result, Ok(Some(plan::Commit::Armed)));
            break;
        }
        assert!(!armed, "read {number}");
        if number < readback {
            assert!(disk.events.is_empty(), "write before read {number}");
            assert!(disk.bytes == clean.bytes);
        } else {
            assert_eq!(disk.events, [Some(B), None]);
            assert_eq!(disk.sector(B), SPENT);
        }
        only_changed(&clean, &disk, B);
        assert_ne!(restart(&disk), UNAVAILABLE, "read {number}");
    }
}

#[test]
fn a_cut_debit_write_never_arms_a_damaged_attempt() {
    let clean = disk();
    let signed = signed();
    for len in CUTS {
        for fail in [false, true] {
            let mut disk = clean.with(Some(Fault::Write { len, fail }));
            let (result, armed) = debit(&mut disk, &signed);
            let durable = disk.sector(B) == SPENT;
            let expected = match (fail, durable) {
                (true, _) => Err(()),
                (false, true) => Ok(Some(plan::Commit::Armed)),
                (false, false) => Ok(Some(plan::Commit::Inactive(Reason::Commit))),
            };
            assert_eq!(result, expected, "len {len}");
            assert_eq!(armed, !fail && durable);
            only_changed(&clean, &disk, B);
            restart(&disk);
        }
    }
    for lost in [false, true] {
        let mut disk = clean.with(Some(Fault::Flush { lost }));
        let (result, armed) = debit(&mut disk, &signed);
        assert_eq!(result, Err(()));
        assert!(!armed);
        only_changed(&clean, &disk, B);
        // A lost write consumed nothing. A durable one is never offered again.
        let next = if lost {
            Seen::Pending(PERIOD_MS)
        } else {
            Seen::Skip(Reason::Exhausted)
        };
        assert_eq!(restart(&disk), next);
    }
}

#[test]
fn a_failed_read_during_confirmation_keeps_a_valid_pair() {
    let mut clean = disk();
    clean.pair(FRESH, SPENT);
    for number in 0.. {
        let mut disk = clean.with(Some(Fault::Read(number)));
        let result = accept(&mut disk);
        if result.is_ok() {
            assert!(disk.reads <= number);
            assert_eq!(result, Ok(true));
            break;
        }
        only_changed(&clean, &disk, A);
        assert_ne!(restart(&disk), UNAVAILABLE, "read {number}");
    }
}

#[test]
fn a_cut_confirmation_write_never_confirms_damaged_records() {
    let mut clean = disk();
    clean.pair(FRESH, SPENT);
    for len in CUTS {
        for fail in [false, true] {
            let mut disk = clean.with(Some(Fault::Write { len, fail }));
            let result = accept(&mut disk);
            let durable = disk.sector(A) == CONFIRMED;
            let expected = if fail { Err(()) } else { Ok(durable) };
            assert_eq!(result, expected, "len {len}");
            only_changed(&clean, &disk, A);
            // Only an untouched record can be confirmed by a later attempt.
            let again = restart(&disk) == Seen::Skip(Reason::Exhausted);
            let mut retry = disk.with(None);
            assert_eq!(accept(&mut retry), Ok(again), "len {len}");
            assert_eq!(retry.events.is_empty(), !again);
        }
    }
    for lost in [false, true] {
        let mut disk = clean.with(Some(Fault::Flush { lost }));
        assert_eq!(accept(&mut disk), Err(()));
        only_changed(&clean, &disk, A);
        let next = if lost {
            Seen::Skip(Reason::Exhausted)
        } else {
            Seen::Ready
        };
        assert_eq!(restart(&disk), next);
    }
}

/// Partition with room to grow, keeping valid records at its new tail.
fn grow(disk: &mut Disk) {
    table(&mut disk.bytes, END + SPARE);
    disk.put(A + SPARE, FRESH);
    disk.put(B + SPARE, FRESH);
}

/// Byte offset in the ext4 superblock of the partition.
fn superblock(offset: usize) -> usize {
    (START as usize + 2) * 512 + offset
}

#[test]
fn a_change_after_inspection_stops_the_debit() {
    type Change = fn(&mut Disk);
    let changes: [(&str, Change); 4] = [
        // Valid records wait at the new offsets, so only the token objects.
        ("partition grown", grow),
        ("filesystem over the tail", |disk| {
            let at = superblock(4);
            disk.bytes[at..at + 4].copy_from_slice(&(FS_SECTORS / 8 + 1).to_le_bytes());
        }),
        ("journal recovery needed", |disk| {
            disk.bytes[superblock(96)] |= 4;
        }),
        ("attempt already taken", |disk| disk.put(B, SPENT)),
    ];
    let clean = disk();
    let signed = signed();
    for (name, change) in changes {
        let mut disk = clean.with(None);
        let mut control = control();
        let Admission::Pending { token, .. } =
            control.inspect(&mut disk, &source(), &signed).unwrap()
        else {
            panic!("no attempt before {name}");
        };
        change(&mut disk);
        let before = disk.with(None);
        assert_eq!(
            control.commit(&mut disk, token, PERIOD_MS),
            Ok(plan::Commit::Inactive(Reason::Commit)),
            "{name}"
        );
        assert!(control.watchdog.armed.is_empty());
        assert!(disk.events.is_empty() && disk.bytes == before.bytes);
    }
    // The grown partition is usable by itself.
    let mut disk = clean.with(None);
    grow(&mut disk);
    assert_eq!(inspect(&mut disk), Seen::Pending(PERIOD_MS));
}

#[test]
fn an_unrecovered_filesystem_blocks_every_valid_pair() {
    let mut disk = disk();
    disk.bytes[superblock(96)] |= 4;
    for (a, b) in [(FRESH, FRESH), (FRESH, SPENT), (CONFIRMED, SPENT)] {
        disk.pair(a, b);
        assert_eq!(inspect(&mut disk), UNAVAILABLE);
        assert_eq!(accept(&mut disk), Ok(false));
    }
    assert!(disk.events.is_empty());
}
