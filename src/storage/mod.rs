//! Sector-addressed storage. Device drivers supply read access only.

pub mod gpt;

pub type Block = [u8; 512];

pub trait ReadBlocks {
    type Error;

    fn sectors(&self) -> u32;
    /// Implementations reject every LBA at or beyond sectors().
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), Self::Error>;

    /// Exact contiguous sectors. An error invalidates the entire destination.
    fn read_blocks(&mut self, mut lba: u32, out: &mut [Block]) -> Result<(), Self::Error> {
        for block in out {
            self.read(lba, block)?;
            // u32::MAX is outside even the largest representable device.
            lba = lba.saturating_add(1);
        }
        Ok(())
    }
}

/// Exact byte reads on an object with a fixed size. An error invalidates
/// the entire destination, even if an earlier sector was already copied.
pub trait ReadAt {
    type Error;
    fn size(&self) -> u32;
    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<(), Self::Error>;
}

// Build the table at compile time. No mutable global state or stack workspace.
const CRC32: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// Update an IEEE CRC-32. Start with !0 and invert the final state.
pub(crate) fn crc32(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc = (crc >> 8) ^ CRC32[(crc as u8 ^ byte) as usize];
    }
    crc
}

#[cfg(any(feature = "verify", feature = "fastboot"))]
pub(crate) struct Bytes<'a>(pub(crate) &'a [u8]);

#[cfg(any(feature = "verify", feature = "fastboot"))]
impl ReadAt for Bytes<'_> {
    type Error = ();
    fn size(&self) -> u32 {
        self.0.len() as u32
    }
    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<(), ()> {
        let data = self
            .0
            .get(offset as usize..)
            .and_then(|b| b.get(..out.len()))
            .ok_or(())?;
        out.copy_from_slice(data);
        Ok(())
    }
}
