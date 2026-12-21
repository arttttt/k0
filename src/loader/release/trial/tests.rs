use super::*;
use std::{
    fs::{File, OpenOptions, remove_file},
    io::{Read, Seek, SeekFrom, Write},
    vec,
    vec::Vec,
};
const BINDING: Binding = Binding {
    generation: 7,
    limit: 2,
    plan: [3; 32],
    trial: Kit {
        archive: [1; 32],
        descriptor: [2; 32],
    },
};
impl DedicatedState for Disk {
    const STATE_LABEL: &'static str = "K0STATE";
}
const FIRST: usize = 8;
const LAST: usize = 45;
const SECTORS: usize = 64;

struct Disk {
    file: File,
    cut: Option<usize>,
    step: usize,
    torn: bool,
}
impl Disk {
    fn new() -> Self {
        let path = std::env::temp_dir().join(std::format!(
            "k0-trial-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        remove_file(path).unwrap();
        file.set_len((SECTORS * 512) as u64).unwrap();
        let mut entry = [0; 512];
        entry[0] = 1;
        entry[16] = 2;
        entry[32] = FIRST as u8;
        entry[40] = LAST as u8;
        for (i, c) in Self::STATE_LABEL.as_bytes().iter().enumerate() {
            entry[56 + i * 2] = *c;
        }
        for (here, peer, table) in [(1, 63, 2), (63, 1, 62)] {
            let mut block = [0; 512];
            block[..8].copy_from_slice(b"EFI PART");
            for (off, value) in [
                (8, 65536u32),
                (12, 92),
                (24, here),
                (32, peer),
                (40, 3),
                (48, 61),
                (72, table),
                (80, 4),
                (84, 128),
                (88, !crc32(!0, &entry)),
            ] {
                block[off..off + 4].copy_from_slice(&value.to_le_bytes());
            }
            let crc = !crc32(!0, &block[..92]);
            block[16..20].copy_from_slice(&crc.to_le_bytes());
            for (n, data) in [(here, block), (table, entry)] {
                file.seek(SeekFrom::Start(u64::from(n) * 512)).unwrap();
                file.write_all(&data).unwrap();
            }
        }
        let mut disk = Self {
            file,
            cut: None,
            step: 0,
            torn: false,
        };
        Store::open(&mut disk, BINDING)
            .unwrap()
            .initialize_new_generation()
            .unwrap();
        disk
    }
    fn fault(&mut self) -> bool {
        self.step += 1;
        self.cut == Some(self.step)
    }
    fn snapshot(&mut self) -> Vec<u8> {
        let mut data = vec![0; SECTORS * 512];
        self.file.rewind().unwrap();
        self.file.read_exact(&mut data).unwrap();
        data
    }
}
impl ReadBlocks for Disk {
    type Error = ();
    fn sectors(&self) -> u32 {
        SECTORS as u32
    }
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
        if self.fault() {
            return Err(());
        }
        self.file
            .seek(SeekFrom::Start(u64::from(lba) * 512))
            .unwrap();
        self.file.read_exact(out).map_err(|_| ())
    }
}
impl StateIo for Disk {
    fn write_record(&mut self, op: super::Write<'_>) -> Result<(), ()> {
        let (lba, bytes) = (op.sector(), op.bytes());
        assert!([FIRST, LAST].contains(&(lba as usize)));
        let fail = self.fault();
        if fail && !self.torn {
            return Err(());
        }
        self.file
            .seek(SeekFrom::Start(u64::from(lba) * 512))
            .unwrap();
        self.file
            .write_all(&bytes[..if fail { 256 } else { 512 }])
            .unwrap();
        if fail { Err(()) } else { Ok(()) }
    }
    fn flush(&mut self) -> Result<(), ()> {
        if self.fault() {
            return Err(());
        }
        self.file.sync_all().map_err(|_| ())
    }
}

#[test]
fn cut_at_every_read_write_and_flush_reopens_the_resulting_bytes() {
    for cut in 1..=12 {
        for torn in [false, true] {
            let mut disk = Disk::new();
            let original = disk.snapshot();
            disk.step = 0;
            disk.cut = Some(cut);
            disk.torn = torn;
            let result = Store::open(&mut disk, BINDING).and_then(|mut s| {
                s.select(Some(BINDING.trial), true, || panic!("armed on failure"))
            });
            assert!(result.is_err());
            disk.cut = None;
            let mut entries = 0;
            for _ in 0..4 {
                let mut s = Store::open(&mut disk, BINDING).unwrap();
                match s.select(Some(BINDING.trial), true, || true).unwrap() {
                    Choice::Trial(_) => entries += 1,
                    Choice::Working => break,
                    _ => panic!(),
                }
            }
            assert!(entries <= 2);
            let final_disk = disk.snapshot();
            for sector in 0..SECTORS {
                if ![FIRST, LAST].contains(&sector) {
                    let r = sector * 512..(sector + 1) * 512;
                    assert_eq!(original[r.clone()], final_disk[r]);
                }
            }
        }
    }
}
#[test]
fn only_the_verified_current_ticket_can_be_confirmed() {
    let mut disk = Disk::new();
    let mut store = Store::open(&mut disk, BINDING).unwrap();
    assert_eq!(store.initialize_new_generation(), Err(Error::Stale));
    for (kit, ready) in [(None, true), (Some(BINDING.trial), false)] {
        assert_eq!(store.select(kit, ready, || panic!()), Ok(Choice::Working));
    }
    assert_eq!(
        store.select(Some(BINDING.trial), true, || false),
        Err(Error::Arm)
    );
    let Choice::Trial(ticket) = store.select(Some(BINDING.trial), true, || true).unwrap() else {
        panic!()
    };
    assert_eq!(ticket.chosen()[40], 2);
    assert_eq!(
        store.confirm(&ticket.chosen(), BINDING.trial, false),
        Err(Error::Stale)
    );
    assert_eq!(
        store.confirm(&[0; 41], BINDING.trial, true),
        Err(Error::Stale)
    );
    store
        .confirm(&ticket.chosen(), BINDING.trial, true)
        .unwrap();
    assert_eq!(
        store.confirm(&ticket.chosen(), BINDING.trial, true),
        Err(Error::Stale)
    );
    assert_eq!(
        store.select(Some(BINDING.trial), false, || panic!()),
        Ok(Choice::Confirmed)
    );
    disk.file
        .seek(SeekFrom::Start((LAST * 512) as u64))
        .unwrap();
    disk.file.write_all(&[0; 512]).unwrap();
    let before = disk.snapshot();
    let mut store = Store::open(&mut disk, BINDING).unwrap();
    assert_eq!(
        store.select(Some(BINDING.trial), true, || panic!()),
        Ok(Choice::Working)
    );
    assert_eq!(disk.snapshot(), before);
}
#[test]
fn noncanonical_and_corrupt_state_never_grants_a_trial() {
    let valid = Record {
        binding: BINDING,
        spent: 1,
        confirmed: false,
    };
    for bit in 0..4096 {
        let mut data = valid.encode();
        data[bit / 8] ^= 1 << (bit % 8);
        assert_eq!(Record::decode(&data, BINDING), None);
    }
    for bad in [
        Record { spent: 3, ..valid },
        Record {
            spent: 0,
            confirmed: true,
            ..valid
        },
    ] {
        assert_eq!(Record::decode(&bad.encode(), BINDING), None);
    }
}

#[test]
fn confirmation_survives_only_if_both_records_commit() {
    for cut in 1..=12 {
        for torn in [false, true] {
            let mut disk = Disk::new();
            let mut store = Store::open(&mut disk, BINDING).unwrap();
            let Choice::Trial(ticket) = store.select(Some(BINDING.trial), true, || true).unwrap()
            else {
                panic!()
            };
            let original = disk.snapshot();
            disk.step = 0;
            disk.cut = Some(cut);
            disk.torn = torn;
            let outcome = Store::open(&mut disk, BINDING)
                .and_then(|mut s| s.confirm(&ticket.chosen(), BINDING.trial, true));
            assert!(outcome.is_err());
            disk.cut = None;
            let bytes = disk.snapshot();
            let confirmed = Record {
                confirmed: true,
                ..ticket.0
            }
            .encode();
            let committed = [FIRST, LAST]
                .iter()
                .all(|i| bytes[i * 512..(i + 1) * 512] == confirmed);
            let mut reopened = Store::open(&mut disk, BINDING).unwrap();
            assert_eq!(
                reopened
                    .select(Some(BINDING.trial), false, || panic!())
                    .unwrap(),
                if committed {
                    Choice::Confirmed
                } else {
                    Choice::Working
                }
            );
            assert_eq!(disk.snapshot(), bytes);
            for (i, (a, b)) in bytes
                .as_chunks::<512>()
                .0
                .iter()
                .zip(original.as_chunks::<512>().0)
                .enumerate()
            {
                if i != FIRST && i != LAST {
                    assert_eq!(a, b);
                }
            }
        }
    }
}

#[test]
fn permanent_first_write_failure_terminates_each_boot_in_recovery() {
    let mut disk = Disk::new();
    let before = disk.snapshot();
    for _ in 0..8 {
        disk.step = 0;
        disk.cut = Some(7);
        let mut store = Store::open(&mut disk, BINDING).unwrap();
        assert_eq!(
            store.select(Some(BINDING.trial), true, || panic!()),
            Err(Error::Write(()))
        );
        assert_eq!(disk.snapshot(), before);
    }
}
