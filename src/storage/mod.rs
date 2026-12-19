//! Sector-addressed storage. Device drivers supply read access only.

pub mod gpt;

pub type Block = [u8; 512];

pub trait ReadBlocks {
    type Error;

    fn sectors(&self) -> u32;
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), Self::Error>;
}

/// Exact byte reads on an object with a fixed size. An error invalidates
/// the entire destination, even if an earlier sector was already copied.
pub trait ReadAt {
    type Error;
    fn size(&self) -> u32;
    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<(), Self::Error>;
}

/// Update an IEEE CRC-32. Start with !0 and invert the final state.
pub(crate) fn crc32(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    crc
}
