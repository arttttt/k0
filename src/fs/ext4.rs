//! Read bounded ranges of a regular file on a trusted, clean ext4 volume.
//! See https://docs.kernel.org/filesystems/ext4/index.html
use super::Error;
use crate::storage::{Block, ReadAt, ReadBlocks};

const SECTOR_BYTES: usize = size_of::<Block>();
const MIN_BLOCK_BYTES: u32 = 1024;
const SUPERBLOCK_OFFSET: u32 = 1024;
const SUPERBLOCK_SECTOR: u32 = SUPERBLOCK_OFFSET / SECTOR_BYTES as u32;
const ROOT_INODE: u32 = 2;
const LOOKUP_SECTORS: u32 = 256;
const MAX_DIRECTORY: u32 = 16 * 1024;

fn le16(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + size_of::<u32>()].try_into().unwrap())
}

struct Reader<'a, D> {
    disk: &'a mut D,
    buf: &'a mut Block,
    current: Option<u32>,
    left: u32,
    limit: u32,
}

impl<D: ReadBlocks> Reader<'_, D> {
    fn sector(&mut self, lba: u32) -> Result<&Block, Error<D::Error>> {
        if lba >= self.limit {
            return Err(Error::Corrupt);
        }
        if self.current != Some(lba) {
            self.left = self.left.checked_sub(1).ok_or(Error::TooLarge)?;
            // A failed transfer can still overwrite part of the old sector.
            self.current = None;
            self.disk.read(lba, self.buf).map_err(Error::Io)?;
            self.current = Some(lba);
        }
        Ok(self.buf)
    }

    // The caller clips the request to one validated extent.
    fn copy(
        &mut self,
        start: u32,
        mut pos: usize,
        mut out: &mut [u8],
    ) -> Result<(), Error<D::Error>> {
        while !out.is_empty() {
            let from = pos % SECTOR_BYTES;
            let lba = start + (pos / SECTOR_BYTES) as u32;
            if from == 0 && out.len() >= SECTOR_BYTES && self.current != Some(lba) {
                let count = (out.len() / SECTOR_BYTES).min(self.left as usize);
                if count == 0 {
                    return Err(Error::TooLarge);
                }
                if lba >= self.limit || count > (self.limit - lba) as usize {
                    return Err(Error::Corrupt);
                }
                let (whole, rest) = out.split_at_mut(count * SECTOR_BYTES);
                let blocks = whole.as_chunks_mut::<SECTOR_BYTES>().0;
                self.left -= count as u32;
                self.current = None;
                self.disk.read_blocks(lba, blocks).map_err(Error::Io)?;
                *self.buf = blocks[count - 1];
                self.current = Some(lba + count as u32 - 1);
                pos += whole.len();
                out = rest;
                continue;
            }
            let n = out.len().min(SECTOR_BYTES - from);
            let block = self.sector(lba)?;
            out[..n].copy_from_slice(&block[from..from + n]);
            pos += n;
            out = &mut out[n..];
        }
        Ok(())
    }
}

const SB_INODES: usize = 0;
const SB_BLOCKS_LO: usize = 4;
const SB_FIRST_DATA_BLOCK: usize = 20;
const SB_LOG_BLOCK_SIZE: usize = 24;
const SB_BLOCKS_PER_GROUP: usize = 32;
const SB_INODES_PER_GROUP: usize = 40;
const SB_MAGIC: usize = 56;
const SB_STATE: usize = 58;
const SB_INODE_SIZE: usize = 88;
const SB_INCOMPAT: usize = 96;
const SB_RO_COMPAT: usize = 100;
const SB_DESC_SIZE: usize = 254;
const SB_BLOCKS_HI: usize = 336;

const EXT4_MAGIC: u16 = 0xef53;
const CLEAN: u16 = 1;
const MAX_LOG_BLOCK_SIZE: u32 = 2;
const INCOMPAT_FILETYPE: u32 = 1 << 1;
const INCOMPAT_RECOVER: u32 = 1 << 2;
const INCOMPAT_EXTENTS: u32 = 1 << 6;
const INCOMPAT_64BIT: u32 = 1 << 7;
const INCOMPAT_FLEX_BG: u32 = 1 << 9;
const INCOMPAT_CSUM_SEED: u32 = 1 << 13;
const REQUIRED: u32 = INCOMPAT_FILETYPE | INCOMPAT_EXTENTS;
const ALLOWED: u32 = REQUIRED | INCOMPAT_64BIT | INCOMPAT_FLEX_BG | INCOMPAT_CSUM_SEED;
const RO_COMPAT_BIGALLOC: u32 = 1 << 9;
const DESCRIPTOR_BYTES: u16 = 32;
const WIDE_DESCRIPTOR_BYTES: u16 = 64;
const INODE_TABLE_LO: usize = 8;
const INODE_TABLE_HI: usize = 40;

/// Accept a reserved tail only outside the entire clean filesystem.
#[cfg(feature = "trial-model")]
pub(crate) fn fits_before(superblock: &Block, sectors: u32) -> bool {
    Geometry::parse::<()>(superblock, sectors).is_ok() && le32(superblock, SB_BLOCKS_HI) == 0
}

const INODE_MODE: usize = 0;
const INODE_SIZE_LO: usize = 4;
const INODE_LINKS: usize = 26;
const INODE_FLAGS: usize = 32;
const INODE_BLOCKS: usize = 40;
const INODE_SIZE_HI: usize = 108;

const EXTENT_MAGIC: usize = 0;
const EXTENT_COUNT: usize = 2;
const EXTENT_CAPACITY: usize = 4;
const EXTENT_DEPTH: usize = 6;

const DIRENT_INODE: usize = 0;
const DIRENT_LENGTH: usize = 4;
const DIRENT_NAME_SIZE: usize = 6;

const INODE_BYTES: usize = 128;
const INODE_SIZES: [u32; 3] = [INODE_BYTES as u32, 256, 512];
const MODE_TYPE: u16 = 0xf000;
const DIRECTORY: u16 = 0x4000;
const REGULAR: u16 = 0x8000;
const EXTENTS_FLAG: u32 = 0x80000;
const COMPRESSED: u32 = 1 << 2;
const ENCRYPTED: u32 = 1 << 11;
const INLINE_DATA: u32 = 1 << 28;
const CASEFOLD: u32 = 1 << 30;
const UNSUPPORTED_INODE_FLAGS: u32 = COMPRESSED | ENCRYPTED | INLINE_DATA | CASEFOLD;
const EXTENT_SIGNATURE: u16 = 0xf30a;
const EXTENT_BYTES: usize = 12;
const EXTENT_LOGICAL_BLOCK: usize = 0;
const EXTENT_LENGTH: usize = 4;
const EXTENT_START_HI: usize = 6;
const EXTENT_START_LO: usize = 8;
const MAX_INITIALIZED_BLOCKS: u32 = 32768;
const INLINE_EXTENTS: usize = 4;
const INLINE_BYTES: usize = EXTENT_BYTES * (1 + INLINE_EXTENTS);
const DIRENT_HEADER: usize = 8;
const DIRENT_ALIGNMENT: usize = 4;
const NAME_BYTES: usize = u8::MAX as usize;

struct Geometry {
    blocks: u32,
    sectors_per_block: u32,
    inodes: u32,
    per_group: u32,
    inode_size: u32,
    descriptor_size: u32,
    descriptors: u32,
}

impl Geometry {
    fn parse<E>(sb: &Block, capacity: u32) -> Result<Self, Error<E>> {
        if le16(sb, SB_MAGIC) != EXT4_MAGIC {
            return Err(Error::Format);
        }
        let log = le32(sb, SB_LOG_BLOCK_SIZE);
        let flags = le32(sb, SB_INCOMPAT);
        if flags & INCOMPAT_RECOVER != 0 {
            return Err(Error::NeedsRecovery);
        }
        // FILETYPE, EXTENTS, 64BIT, FLEX_BG and CSUM_SEED. Refuse recovery and
        // layouts with relocated descriptor blocks or nonstandard clusters.
        if log > MAX_LOG_BLOCK_SIZE
            || flags & REQUIRED != REQUIRED
            || flags & !ALLOWED != 0
            || le16(sb, SB_STATE) != CLEAN
            || le32(sb, SB_RO_COMPAT) & RO_COMPAT_BIGALLOC != 0
        {
            return Err(Error::Unsupported);
        }
        let wide = flags & INCOMPAT_64BIT != 0;
        let inode_size = u32::from(le16(sb, SB_INODE_SIZE));
        let blocks = le32(sb, SB_BLOCKS_LO);
        let first = le32(sb, SB_FIRST_DATA_BLOCK);
        let per_group = le32(sb, SB_INODES_PER_GROUP);
        let block_group = le32(sb, SB_BLOCKS_PER_GROUP);
        let spb = (MIN_BLOCK_BYTES / SECTOR_BYTES as u32) << log;
        if first != u32::from(log == 0)
            || blocks <= first + 1
            || blocks > capacity / spb
            || !INODE_SIZES.contains(&inode_size)
            || per_group == 0
            || block_group == 0
            || (wide
                && (le32(sb, SB_BLOCKS_HI) != 0 || le16(sb, SB_DESC_SIZE) != WIDE_DESCRIPTOR_BYTES))
        {
            return Err(Error::Corrupt);
        }
        let inodes = le32(sb, SB_INODES);
        if inodes < ROOT_INODE
            || inodes.div_ceil(per_group) > (blocks - first).div_ceil(block_group)
        {
            return Err(Error::Corrupt);
        }
        Ok(Self {
            blocks,
            sectors_per_block: spb,
            inodes,
            per_group,
            inode_size,
            descriptor_size: u32::from(if wide {
                WIDE_DESCRIPTOR_BYTES
            } else {
                DESCRIPTOR_BYTES
            }),
            descriptors: (first + 1) * spb,
        })
    }

    fn inode<D: ReadBlocks>(
        &self,
        io: &mut Reader<'_, D>,
        number: u32,
    ) -> Result<Node, Error<D::Error>> {
        if !(1..=self.inodes).contains(&number) {
            return Err(Error::Corrupt);
        }
        let group = (number - 1) / self.per_group;
        let within = (number - 1) % self.per_group;
        let descriptors = SECTOR_BYTES as u32 / self.descriptor_size;
        let sector = io.sector(self.descriptors + group / descriptors)?;
        let offset = ((group % descriptors) * self.descriptor_size) as usize;
        let table = le32(sector, offset + INODE_TABLE_LO);
        if table == 0
            || table >= self.blocks
            || (self.descriptor_size == u32::from(WIDE_DESCRIPTOR_BYTES)
                && le32(sector, offset + INODE_TABLE_HI) != 0)
        {
            return Err(Error::Corrupt);
        }
        let per_sector = SECTOR_BYTES as u32 / self.inode_size;
        let lba = (table * self.sectors_per_block)
            .checked_add(within / per_sector)
            .ok_or(Error::Corrupt)?;
        let base = ((within % per_sector) * self.inode_size) as usize;
        let bytes = &io.sector(lba)?[base..base + INODE_BYTES];
        let mode = le16(bytes, INODE_MODE) & MODE_TYPE;
        let flags = le32(bytes, INODE_FLAGS);
        let size = le32(bytes, INODE_SIZE_LO);
        if !matches!(mode, DIRECTORY | REGULAR)
            || le32(bytes, INODE_SIZE_HI) != 0
            || le16(bytes, INODE_LINKS) == 0
            || flags & EXTENTS_FLAG == 0
            || flags & UNSUPPORTED_INODE_FLAGS != 0
        {
            return Err(Error::Unsupported);
        }
        let root = &bytes[INODE_BLOCKS..INODE_BLOCKS + INLINE_BYTES];
        if le16(root, EXTENT_MAGIC) != EXTENT_SIGNATURE
            || le16(root, EXTENT_CAPACITY) != INLINE_EXTENTS as u16
            || le16(root, EXTENT_DEPTH) != 0
        {
            return Err(Error::Unsupported);
        }
        let count = usize::from(le16(root, EXTENT_COUNT));
        if count > INLINE_EXTENTS {
            return Err(Error::Corrupt);
        }
        let mut node = Node {
            directory: mode == DIRECTORY,
            size,
            runs: [(0, 0); INLINE_EXTENTS],
        };
        let mut next = 0;
        for (i, run) in node.runs[..count].iter_mut().enumerate() {
            let pos = EXTENT_BYTES * (i + 1);
            let len = u32::from(le16(root, pos + EXTENT_LENGTH));
            let start = le32(root, pos + EXTENT_START_LO);
            if le32(root, pos + EXTENT_LOGICAL_BLOCK) != next
                || !(1..=MAX_INITIALIZED_BLOCKS).contains(&len)
                || le16(root, pos + EXTENT_START_HI) != 0
                || start == 0
                || start >= self.blocks
                || len > self.blocks - start
            {
                return Err(Error::Corrupt);
            }
            *run = (start, len);
            next += len;
        }
        if size.div_ceil(self.sectors_per_block * SECTOR_BYTES as u32) != next {
            return Err(Error::Corrupt);
        }
        Ok(node)
    }

    fn find<D: ReadBlocks>(
        &self,
        io: &mut Reader<'_, D>,
        dir: &Node,
        name: &[u8],
    ) -> Result<u32, Error<D::Error>> {
        let bytes = self.sectors_per_block * SECTOR_BYTES as u32;
        if !dir.directory || dir.size == 0 || !dir.size.is_multiple_of(bytes) {
            return Err(Error::Corrupt);
        }
        if dir.size > MAX_DIRECTORY {
            return Err(Error::TooLarge);
        }
        let mut found = None;
        for i in 0..dir.size / bytes {
            let start = dir.extent(i)?.0 * self.sectors_per_block;
            let mut pos = 0;
            while pos < bytes as usize {
                let mut header = [0; DIRENT_HEADER];
                if bytes as usize - pos < header.len() {
                    return Err(Error::Corrupt);
                }
                io.copy(start, pos, &mut header)?;
                let number = le32(&header, DIRENT_INODE);
                let len = le16(&header, DIRENT_LENGTH) as usize;
                let n = usize::from(header[DIRENT_NAME_SIZE]);
                if len < DIRENT_HEADER + n
                    || !len.is_multiple_of(DIRENT_ALIGNMENT)
                    || len > bytes as usize - pos
                {
                    return Err(Error::Corrupt);
                }
                if number != 0 && n == name.len() {
                    let mut candidate = [0; NAME_BYTES];
                    io.copy(start, pos + DIRENT_HEADER, &mut candidate[..n])?;
                    if &candidate[..n] == name && found.replace(number).is_some() {
                        return Err(Error::Corrupt);
                    }
                }
                pos += len;
            }
        }
        found.ok_or(Error::Missing)
    }
}

struct Node {
    directory: bool,
    size: u32,
    runs: [(u32, u32); INLINE_EXTENTS],
}

impl Node {
    fn extent<E>(&self, mut index: u32) -> Result<(u32, u32), Error<E>> {
        for &(start, len) in &self.runs {
            if index < len {
                return Ok((start + index, len - index));
            }
            index -= len;
        }
        Err(Error::Corrupt)
    }
}

struct File<'a, D> {
    io: Reader<'a, D>,
    node: Node,
    sectors_per_block: u32,
}

impl<D: ReadBlocks> ReadAt for File<'_, D> {
    type Error = Error<D::Error>;

    fn size(&self) -> u32 {
        self.node.size
    }

    fn read_at(&mut self, mut offset: u32, mut out: &mut [u8]) -> Result<(), Self::Error> {
        if offset > self.size() || out.len() > (self.size() - offset) as usize {
            return Err(Error::TooLarge);
        }
        let bytes = self.sectors_per_block * SECTOR_BYTES as u32;
        while !out.is_empty() {
            let (block, remaining) = self.node.extent(offset / bytes)?;
            let start = block * self.sectors_per_block;
            let pos = offset % bytes;
            let n = out.len().min((remaining * bytes - pos) as usize);
            self.io.copy(start, pos as usize, &mut out[..n])?;
            offset += n as u32;
            out = &mut out[n..];
        }
        Ok(())
    }
}

pub(super) fn open<'a, D: ReadBlocks>(
    disk: &'a mut D,
    relative: &str,
    scratch: &'a mut Block,
    data_sectors: Option<u32>,
) -> Result<impl ReadAt<Error = Error<D::Error>> + use<'a, D>, Error<D::Error>> {
    let capacity = disk.sectors();
    let mut io = Reader {
        disk,
        buf: scratch,
        current: None,
        left: LOOKUP_SECTORS,
        limit: capacity,
    };
    let fs = Geometry::parse(io.sector(SUPERBLOCK_SECTOR)?, capacity)?;
    io.limit = fs.blocks * fs.sectors_per_block;
    let mut node = fs.inode(&mut io, ROOT_INODE)?;
    for component in relative.split('/') {
        let number = fs.find(&mut io, &node, component.as_bytes())?;
        node = fs.inode(&mut io, number)?;
    }
    if node.directory {
        return Err(Error::Unsupported);
    }
    if let Some(budget) = data_sectors {
        io.current = None;
        io.left = budget;
    }
    Ok(File {
        io,
        node,
        sectors_per_block: fs.sectors_per_block,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[derive(Default)]
    struct Runs(Vec<(u32, usize)>);
    impl ReadBlocks for Runs {
        type Error = ();
        fn sectors(&self) -> u32 {
            128
        }
        fn read(&mut self, lba: u32, block: &mut Block) -> Result<(), ()> {
            self.read_blocks(lba, core::slice::from_mut(block))
        }
        fn read_blocks(&mut self, lba: u32, blocks: &mut [Block]) -> Result<(), ()> {
            self.0.push((lba, blocks.len()));
            for (i, block) in blocks.iter_mut().enumerate() {
                block.fill((lba as usize + i) as u8);
            }
            Ok(())
        }
    }

    #[test]
    fn runs_stop_at_extent_edges_and_charge_the_sector_budget() {
        let mut disk = Runs::default();
        let mut file = File {
            io: Reader {
                disk: &mut disk,
                buf: &mut [0; 512],
                current: None,
                left: 10,
                limit: 64,
            },
            node: Node {
                directory: false,
                size: 10 * 512,
                runs: [(6, 3), (30, 2), (0, 0), (0, 0)],
            },
            sectors_per_block: 2,
        };
        let mut data = [0; 10 * 512];
        file.read_at(1, &mut data[1..10 * 512 - 1]).unwrap();
        file.read_at(10 * 512 - 1, &mut data[10 * 512 - 1..])
            .unwrap();
        assert_eq!(file.read_at(0, &mut data[..1]), Err(Error::TooLarge));
        assert_eq!(disk.0, [(12, 1), (13, 5), (60, 3), (63, 1)]);
        for (i, byte) in data.iter().enumerate().skip(1) {
            assert_eq!(
                usize::from(*byte),
                i / 512 + if i < 6 * 512 { 12 } else { 54 }
            );
        }
    }
}
