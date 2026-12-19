//! Bounded GPT reader for 512-byte sectors and 128-byte entries.
//! Check the entire table before granting access to a partition.

use super::{Block, ReadBlocks};

const MAX_ENTRIES: usize = 128;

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
}

fn crc32(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    crc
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
    let utf16 = raw.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]]));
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
}

pub fn open<'a, D: ReadBlocks>(
    disk: &'a mut D,
    name: &str,
) -> Result<Partition<'a, D>, Error<D::Error>> {
    let mut block = [0; 512];
    disk.read(1, &mut block).map_err(Error::Io)?;
    if &block[..8] != b"EFI PART" || word(&block, 8) != 0x10000
        || word(&block, 12) != 92 || word(&block, 20) != 0
    {
        return Err(Error::Header);
    }
    let expected = word(&block, 16);
    block[16..20].fill(0);
    if !crc32(!0, &block[..92]) != expected {
        return Err(Error::HeaderCrc);
    }
    let other = lba(&block, 32)?;
    let first = lba(&block, 40)?;
    let last = lba(&block, 48)?;
    let table = lba(&block, 72)?;
    let count = word(&block, 80) as usize;
    let checksum = word(&block, 88);
    if lba(&block, 24)? != 1 || disk.sectors().checked_sub(1) != Some(other)
        || table < 2 || first > last || last >= other
        || !(1..=MAX_ENTRIES).contains(&count) || word(&block, 84) != 128
        || first.saturating_sub(table) < count.div_ceil(4) as u32
        || other - last <= count.div_ceil(4) as u32
    {
        return Err(Error::Geometry);
    }

    let mut ranges = [(0, 0); MAX_ENTRIES];
    let mut used = 0;
    let mut found = None;
    let mut crc = !0;
    for i in (0..count).step_by(4) {
        disk.read(table + (i / 4) as u32, &mut block).map_err(Error::Io)?;
        let bytes = &block[..(count - i).min(4) * 128];
        crc = crc32(crc, bytes);
        for entry in bytes.chunks_exact(128) {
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
            if matches_name(&entry[56..], name) && found.replace((start, end)).is_some() {
                return Err(Error::Duplicate);
            }
        }
    }
    if !crc != checksum {
        return Err(Error::TableCrc);
    }
    let (start, end) = found.ok_or(Error::Missing)?;
    Ok(Partition { disk, start, count: end - start + 1 })
}
