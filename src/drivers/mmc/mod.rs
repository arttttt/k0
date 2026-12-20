//! Shared single-block transport. Each card family owns identification.
use crate::storage::{Block, ReadBlocks};
mod emmc;
#[cfg(feature = "sd")]
pub mod sd;
pub mod tegra;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Idle,
    OpCond,
    Cid,
    SetRca,
    Select,
    ExtCsd,
    Csd,
    Status,
    Read,
    #[cfg(feature = "sd")]
    App,
    #[cfg(feature = "sd")]
    SdOpCond,
    #[cfg(feature = "sd")]
    SdIfCond,
    #[cfg(feature = "sd")]
    SdRca,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Timeout,
    Controller,
    Card,
    Addressing,
    NotReady,
    UnsupportedArea,
    OutOfRange,
}

pub trait Host {
    /// CMD9 returns CSD[127:96], including TRAN_SPEED in the low byte.
    fn command(&mut self, cmd: Command, arg: u32, data: Option<&mut Block>) -> Result<u32, Error>;
    fn delay(&self, us: u32) -> Result<(), Error>;

    /// Called only after identification. A zero limit keeps the current clock.
    #[cfg(feature = "fast-emmc")]
    fn set_read_clock(&mut self, max_hz: u32) -> Result<(), Error>;
}

/// Only a successful identification grants access to the block reader.
pub struct UserArea<'a, H> {
    host: &'a mut H,
    sectors: u32,
}

impl<H: Host> ReadBlocks for UserArea<'_, H> {
    type Error = Error;

    fn sectors(&self) -> u32 {
        self.sectors
    }

    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), Error> {
        if lba >= self.sectors {
            return Err(Error::OutOfRange);
        }
        self.host.command(Command::Read, lba, Some(out))?;
        Ok(())
    }
}
