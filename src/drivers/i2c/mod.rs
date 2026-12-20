//! Transactions with one-byte register addresses and 7-bit device addresses.
pub mod recovery;
pub mod tegra;

pub trait Bus {
    type Error;

    fn read(&mut self, device: u8, register: u8) -> Result<u8, Self::Error>;
    fn write(&mut self, device: u8, register: u8, value: u8) -> Result<(), Self::Error>;
}
