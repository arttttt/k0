//! Bounded GPT reader for 512-byte sectors and 128-byte entries.
//! Check the entire table before granting access to a partition.

use super::{Block, ReadBlocks, crc32};

const MAX_ENTRIES: usize = 128;
const ENTRY_SIZE: usize = 128;
const NAME_OFFSET: usize = 56;
/// UTF-16 code units in the partition name of a 128-byte GPT entry.
pub(crate) const LABEL_UNITS: usize = (ENTRY_SIZE - NAME_OFFSET) / size_of::<u16>();

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Io(E),
    Header,
    HeaderCrc,
    Geometry,
    TableCrc,
    Range,
    Overlap,
    Duplicate,
    Missing,
    Mismatch,
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn lba<E>(bytes: &[u8], offset: usize) -> Result<u32, Error<E>> {
    if word(bytes, offset + 4) != 0 {
        return Err(Error::Geometry);
    }
    Ok(word(bytes, offset))
}

fn matches_name(raw: &[u8], name: &str) -> bool {
    let utf16 = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_le_bytes([p[0], p[1]]));
    utf16.take_while(|&c| c != 0).eq(name.encode_utf16())
}

pub struct Partition<'a, D> {
    disk: &'a mut D,
    start: u32,
    count: u32,
}

impl<D> Partition<'_, D> {
    pub fn start(&self) -> u32 {
        self.start
    }
}

impl<D: ReadBlocks> ReadBlocks for Partition<'_, D> {
    type Error = Error<D::Error>;

    fn sectors(&self) -> u32 {
        self.count
    }

    fn read(&mut self, offset: u32, out: &mut Block) -> Result<(), Self::Error> {
        if offset >= self.count {
            return Err(Error::Range);
        }
        // The inclusive last LBA was checked against the disk at open time.
        self.disk.read(self.start + offset, out).map_err(Error::Io)
    }

    fn read_blocks(&mut self, offset: u32, out: &mut [Block]) -> Result<(), Self::Error> {
        let left = self.count.checked_sub(offset).ok_or(Error::Range)?;
        if out.len() > left as usize {
            return Err(Error::Range);
        }
        if out.is_empty() {
            return Ok(());
        }
        self.disk
            .read_blocks(self.start + offset, out)
            .map_err(Error::Io)
    }
}

fn header<E>(block: &mut Block, here: u32, other: u32) -> Result<u32, Error<E>> {
    if &block[..8] != b"EFI PART"
        || word(block, 8) != 0x10000
        || word(block, 12) != 92
        || word(block, 20) != 0
    {
        return Err(Error::Header);
    }
    let expected = word(block, 16);
    block[16..20].fill(0);
    if !crc32(!0, &block[..92]) != expected {
        return Err(Error::HeaderCrc);
    }
    if lba(block, 24)? != here || lba(block, 32)? != other {
        return Err(Error::Geometry);
    }
    lba(block, 72)
}

// Release both sector buffers and the overlap table before the caller
// opens a filesystem. Inlining keeps them in the entry frame on ARM32.
#[inline(never)]
pub fn open<'a, D: ReadBlocks>(
    disk: &'a mut D,
    name: &str,
) -> Result<Partition<'a, D>, Error<D::Error>> {
    let other = disk
        .sectors()
        .checked_sub(1)
        .filter(|&n| n > 2)
        .ok_or(Error::Geometry)?;
    let mut block = [0; 512];
    let mut backup = [0; 512];
    disk.read(1, &mut block).map_err(Error::Io)?;
    let table = header(&mut block, 1, other)?;
    disk.read(other, &mut backup).map_err(Error::Io)?;
    let mirror = header(&mut backup, other, 1)?;
    // Both headers must agree on usable LBAs, disk GUID and array metadata.
    if block[40..72] != backup[40..72] || block[80..92] != backup[80..92] {
        return Err(Error::Mismatch);
    }
    let first = lba(&block, 40)?;
    let last = lba(&block, 48)?;
    let count = word(&block, 80) as usize;
    let checksum = word(&block, 88);
    if table < 2
        || first > last
        || last >= mirror
        || !(1..=MAX_ENTRIES).contains(&count)
        || word(&block, 84) != ENTRY_SIZE as u32
        || first.saturating_sub(table) < count.div_ceil(4) as u32
        || other.saturating_sub(mirror) < count.div_ceil(4) as u32
    {
        return Err(Error::Geometry);
    }

    let mut ranges = [(0, 0); MAX_ENTRIES];
    let mut used = 0;
    let mut found = None;
    let mut crc = !0;
    for i in (0..count).step_by(4) {
        disk.read(table + (i / 4) as u32, &mut block)
            .map_err(Error::Io)?;
        disk.read(mirror + (i / 4) as u32, &mut backup)
            .map_err(Error::Io)?;
        let bytes = &block[..(count - i).min(4) * ENTRY_SIZE];
        if bytes != &backup[..bytes.len()] {
            return Err(Error::Mismatch);
        }
        // The matched arrays have identical CRCs and the headers agree on it.
        crc = crc32(crc, bytes);
        for entry in bytes.as_chunks::<ENTRY_SIZE>().0 {
            if entry[..16] == [0; 16] {
                continue;
            }
            let start = lba(entry, 32)?;
            let end = lba(entry, 40)?;
            if start < first || start > end || end > last {
                return Err(Error::Range);
            }
            if ranges[..used].iter().any(|&(a, b)| a <= end && start <= b) {
                return Err(Error::Overlap);
            }
            ranges[used] = (start, end);
            used += 1;
            if matches_name(&entry[NAME_OFFSET..], name) && found.replace((start, end)).is_some() {
                return Err(Error::Duplicate);
            }
        }
    }
    if !crc != checksum {
        return Err(Error::TableCrc);
    }
    let (start, end) = found.ok_or(Error::Missing)?;
    Ok(Partition {
        disk,
        start,
        count: end - start + 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    struct Disk {
        header: Block,
        entries: [Block; 2],
        reads: Vec<u32>,
        fail: Option<u32>,
        corrupt: Option<u32>,
    }

    impl ReadBlocks for Disk {
        type Error = ();

        fn sectors(&self) -> u32 {
            4096
        }

        fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
            self.reads.push(lba);
            if Some(lba) == self.fail {
                return Err(());
            }
            *out = match lba {
                1 => self.header,
                4095 => {
                    let mut b = self.header;
                    set(&mut b, 24, 4095);
                    set(&mut b, 32, 1);
                    set(&mut b, 72, 4093);
                    set(&mut b, 16, 0);
                    let sum = !crc32(!0, &b[..92]);
                    set(&mut b, 16, sum);
                    b
                }
                4093 | 4094 => self.entries[lba as usize - 4093],
                2 | 3 => self.entries[lba as usize - 2],
                102..=105 => [lba as u8; 512],
                _ => panic!("unexpected sector {lba}"),
            };
            if self.corrupt == Some(lba) {
                out[56] ^= 1;
            }
            Ok(())
        }
    }

    fn set(block: &mut Block, pos: usize, n: u32) {
        block[pos..pos + 4].copy_from_slice(&n.to_le_bytes());
    }

    impl Disk {
        fn new() -> Self {
            let mut d = Self {
                header: [0; 512],
                entries: [[0; 512]; 2],
                reads: Vec::new(),
                fail: None,
                corrupt: None,
            };
            d.header[..8].copy_from_slice(b"EFI PART");
            for (off, value) in [
                (8, 65536),
                (12, 92),
                (24, 1),
                (32, 4095),
                (40, 34),
                (48, 4062),
                (72, 2),
                (80, 5),
                (84, 128),
            ] {
                set(&mut d.header, off, value);
            }
            for (i, start) in [40, 102].into_iter().enumerate() {
                let b = &mut d.entries[i];
                b[0] = 1;
                b[16] = i as u8 + 1;
                set(b, 32, start);
                set(b, 40, start + 3);
                b[56..62].copy_from_slice(b"A\0P\0P\0");
            }
            d.entries[0][62] = b'X';
            d.seal();
            d
        }

        fn seal(&mut self) {
            let crc = crc32(crc32(!0, &self.entries[0]), &self.entries[1][..128]);
            set(&mut self.header, 88, !crc);
            set(&mut self.header, 16, 0);
            let sum = !crc32(!0, &self.header[..92]);
            set(&mut self.header, 16, sum);
        }

        fn rejects(&mut self, expected: Error<()>) {
            assert_eq!(open(self, "APP").err(), Some(expected));
            assert!(self.reads.iter().all(|n| matches!(n, 1..=3 | 4093..=4095)));
        }
    }

    #[test]
    fn failed_run_never_reads_beyond_the_first_error() {
        let mut disk = Disk::new();
        disk.fail = Some(103);
        let mut part = open(&mut disk, "APP").unwrap();
        let mut blocks = [[0; 512]; 3];
        assert_eq!(part.read_blocks(0, &mut blocks), Err(Error::Io(())));
        assert!(disk.reads.ends_with(&[102, 103]));
        assert_eq!(blocks[2], [0; 512]);
    }

    #[test]
    fn preflight_the_whole_run_before_reading_any_sector() {
        let mut disk = Disk::new();
        let mut part = open(&mut disk, "APP").unwrap();
        let mut pair = [[0; 512]; 2];
        for offset in [3, 4, u32::MAX] {
            assert_eq!(part.read_blocks(offset, &mut pair), Err(Error::Range));
        }
        assert_eq!(pair, [[0; 512]; 2]);
        part.read_blocks(4, &mut []).unwrap();
        part.read_blocks(2, &mut pair).unwrap();
        assert_eq!(pair, [[104; 512], [105; 512]]);
    }

    #[test]
    fn read_only_inside_the_named_partition() {
        assert_eq!(!crc32(!0, b"123456789"), 0xcbf43926);
        let mut d = Disk::new();
        d.entries[1][128] = 1; // Padding outside the declared array.
        let mut p = open(&mut d, "APP").unwrap();
        assert_eq!((p.start(), p.sectors()), (102, 4));
        let mut b = [0; 512];
        for i in [0, 2, 3] {
            p.read(i, &mut b).unwrap();
            assert_eq!(b, [102 + i as u8; 512]);
        }
        for i in [4, u32::MAX] {
            assert_eq!(p.read(i, &mut b), Err(Error::Range));
        }
        assert_eq!(d.reads, [1, 4095, 2, 4093, 3, 4094, 102, 104, 105]);
    }

    #[test]
    fn reject_corruption_and_incomplete_reads() {
        let mut d = Disk::new();
        d.header[56] ^= 1;
        d.rejects(Error::HeaderCrc);
        let mut d = Disk::new();
        d.entries[0][31] ^= 1;
        d.rejects(Error::TableCrc);
        let mut d = Disk::new();
        d.corrupt = Some(4095);
        d.rejects(Error::HeaderCrc);
        let mut d = Disk::new();
        d.corrupt = Some(4094);
        d.rejects(Error::Mismatch);
        for lba in [1, 2, 3, 4093, 4094, 4095] {
            let mut d = Disk::new();
            d.fail = Some(lba);
            d.rejects(Error::Io(()));
        }
    }

    #[test]
    fn reject_unbounded_or_ambiguous_tables() {
        for (off, value) in [
            (24, 0),
            (32, 4094),
            (40, 3),
            (48, 4094),
            (72, u32::MAX),
            (76, 1),
            (80, 0),
            (80, 129),
            (84, 256),
        ] {
            let mut d = Disk::new();
            set(&mut d.header, off, value);
            d.seal();
            d.rejects(Error::Geometry);
        }
        for (off, value, error) in [
            (0, 0, Error::Missing),
            (32, 43, Error::Overlap),
            (32, 33, Error::Range),
            (36, 1, Error::Geometry),
            (40, 101, Error::Range),
            (40, 4063, Error::Range),
        ] {
            let mut d = Disk::new();
            set(&mut d.entries[1], off, value);
            d.seal();
            d.rejects(error);
        }
        let mut d = Disk::new();
        d.entries[0][62] = 0;
        d.seal();
        d.rejects(Error::Duplicate);
    }
}
