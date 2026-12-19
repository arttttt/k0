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
