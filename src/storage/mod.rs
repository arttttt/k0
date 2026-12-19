//! Sector-addressed storage. Device drivers supply read access only.

pub mod gpt;

pub type Block = [u8; 512];

pub trait ReadBlocks {
    type Error;

    fn sectors(&self) -> u32;
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), Self::Error>;
}
