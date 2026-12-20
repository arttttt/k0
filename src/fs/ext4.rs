//! Read bounded ranges of a regular file on a trusted, clean ext4 volume.
//! See https://docs.kernel.org/filesystems/ext4/index.html
use super::Error;
use crate::storage::{Block, ReadAt, ReadBlocks};

fn le16(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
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

    // Only read within one contiguous, previously checked filesystem block.
    fn copy(
        &mut self,
        start: u32,
        mut pos: usize,
        mut out: &mut [u8],
    ) -> Result<(), Error<D::Error>> {
        while !out.is_empty() {
            let from = pos % 512;
            let n = out.len().min(512 - from);
            let block = self.sector(start + (pos / 512) as u32)?;
            out[..n].copy_from_slice(&block[from..from + n]);
            pos += n;
            out = &mut out[n..];
        }
        Ok(())
    }
}

/// Accept a reserved tail only outside the entire clean filesystem.
#[cfg(feature = "trial-model")]
pub(crate) fn fits_before(superblock: &Block, sectors: u32) -> bool {
    Geometry::parse::<()>(superblock, sectors).is_ok() && le32(superblock, 336) == 0
}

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
        if le16(sb, 56) != 0xef53 {
            return Err(Error::Format);
        }
        let log = le32(sb, 24);
        let flags = le32(sb, 96);
        // FILETYPE, EXTENTS, 64BIT, FLEX_BG and CSUM_SEED. Refuse recovery and
        // layouts with relocated descriptor blocks or nonstandard clusters.
        if log > 2
            || flags & 0x42 != 0x42
            || flags & !0x22c2 != 0
            || le16(sb, 58) != 1
            || le32(sb, 100) & 0x200 != 0
        {
            return Err(Error::Unsupported);
        }
        let wide = flags & 0x80 != 0;
        let inode_size = u32::from(le16(sb, 88));
        let blocks = le32(sb, 4);
        let first = le32(sb, 20);
        let per_group = le32(sb, 40);
        let block_group = le32(sb, 32);
        let spb = 2 << log;
        if first != u32::from(log == 0)
            || blocks <= first + 1
            || blocks > capacity / spb
            || !matches!(inode_size, 128 | 256 | 512)
            || per_group == 0
            || block_group == 0
            || (wide && (le32(sb, 336) != 0 || le16(sb, 254) != 64))
        {
            return Err(Error::Corrupt);
        }
        let inodes = le32(sb, 0);
        if inodes < 2 || inodes.div_ceil(per_group) > (blocks - first).div_ceil(block_group) {
            return Err(Error::Corrupt);
        }
        Ok(Self {
            blocks,
            sectors_per_block: spb,
            inodes,
            per_group,
            inode_size,
            descriptor_size: if wide { 64 } else { 32 },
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
        let descriptors = 512 / self.descriptor_size;
        let sector = io.sector(self.descriptors + group / descriptors)?;
        let offset = ((group % descriptors) * self.descriptor_size) as usize;
        let table = le32(sector, offset + 8);
        if table == 0
            || table >= self.blocks
            || (self.descriptor_size == 64 && le32(sector, offset + 40) != 0)
        {
            return Err(Error::Corrupt);
        }
        let per_sector = 512 / self.inode_size;
        let lba = (table * self.sectors_per_block)
            .checked_add(within / per_sector)
            .ok_or(Error::Corrupt)?;
        let base = ((within % per_sector) * self.inode_size) as usize;
        let bytes = &io.sector(lba)?[base..base + 128];
        let mode = le16(bytes, 0) & 0xf000;
        let flags = le32(bytes, 32);
        let size = le32(bytes, 4);
        if !matches!(mode, 0x4000 | 0x8000)
            || le32(bytes, 108) != 0
            || le16(bytes, 26) == 0
            || flags & 0x80000 == 0
            || flags & 0x5000_0804 != 0
        {
            return Err(Error::Unsupported);
        }
        let root = &bytes[40..100];
        if le16(root, 0) != 0xf30a || le16(root, 4) != 4 || le16(root, 6) != 0 {
            return Err(Error::Unsupported);
        }
        let count = usize::from(le16(root, 2));
        if count > 4 {
            return Err(Error::Corrupt);
        }
        let mut node = Node {
            directory: mode == 0x4000,
            size,
            runs: [(0, 0); 4],
        };
        let mut next = 0;
        for (i, run) in node.runs[..count].iter_mut().enumerate() {
            let pos = 12 * (i + 1);
            let len = u32::from(le16(root, pos + 4));
            let start = le32(root, pos + 8);
            if le32(root, pos) != next
                || !(1..=32768).contains(&len)
                || le16(root, pos + 6) != 0
                || start == 0
                || start >= self.blocks
                || len > self.blocks - start
            {
                return Err(Error::Corrupt);
            }
            *run = (start, len);
            next += len;
        }
        if size.div_ceil(self.sectors_per_block * 512) != next {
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
        let bytes = self.sectors_per_block * 512;
        if !dir.directory || dir.size == 0 || !dir.size.is_multiple_of(bytes) {
            return Err(Error::Corrupt);
        }
        if dir.size > 16384 {
            return Err(Error::TooLarge);
        }
        let mut found = None;
        for i in 0..dir.size / bytes {
            let start = dir.block(i)? * self.sectors_per_block;
            let mut pos = 0;
            while pos < bytes as usize {
                let mut header = [0; 8];
                if bytes as usize - pos < header.len() {
                    return Err(Error::Corrupt);
                }
                io.copy(start, pos, &mut header)?;
                let number = le32(&header, 0);
                let len = le16(&header, 4) as usize;
                let n = usize::from(header[6]);
                if len < 8 + n || !len.is_multiple_of(4) || len > bytes as usize - pos {
                    return Err(Error::Corrupt);
                }
                if number != 0 && n == name.len() {
                    let mut candidate = [0; 255];
                    io.copy(start, pos + 8, &mut candidate[..n])?;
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
    runs: [(u32, u32); 4],
}

impl Node {
    fn block<E>(&self, mut index: u32) -> Result<u32, Error<E>> {
        for &(start, len) in &self.runs {
            if index < len {
                return Ok(start + index);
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
        let bytes = self.sectors_per_block * 512;
        while !out.is_empty() {
            let start = self.node.block(offset / bytes)? * self.sectors_per_block;
            let pos = offset % bytes;
            let n = out.len().min((bytes - pos) as usize);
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
        left: 256,
        limit: capacity,
    };
    let fs = Geometry::parse(io.sector(2)?, capacity)?;
    io.limit = fs.blocks * fs.sectors_per_block;
    let mut node = fs.inode(&mut io, 2)?;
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
