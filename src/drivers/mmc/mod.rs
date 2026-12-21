//! Shared card transport. Each card family owns identification.
use crate::storage::{Block, ReadBlocks};
pub mod emmc;
#[cfg(feature = "sd")]
pub mod sd;
pub mod sdhci;
pub mod tegra;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Idle,
    OpCond,
    Cid,
    SetRca,
    Select,
    ExtCsd,
    Switch(emmc::Switch, u16),
    Csd,
    Status,
    Read,
    SetBlockCount,
    ReadMultiple,
    Stop,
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

/// Keep the operation error independent of the ability to hand off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleanup {
    Reset,
    Card,
    Controller,
}

pub trait Host {
    /// CMD9 returns CSD[127:96], including TRAN_SPEED in the low byte.
    fn command(&mut self, cmd: Command, arg: u32, data: Option<&mut Block>) -> Result<u32, Error>;
    fn delay(&self, us: u32) -> Result<(), Error>;

    fn window(&self) -> crate::storage::Window {
        crate::storage::Window::default()
    }

    fn expired(&self) -> bool {
        false
    }

    fn max_blocks(&self) -> usize {
        1
    }
    fn multiple(&mut self, _lba: u32, _blocks: &mut [Block]) -> Result<(), Error> {
        Err(Error::NotReady)
    }
}

enum Protocol {
    Emmc,
    #[cfg(feature = "sd")]
    Sd,
}

impl Protocol {
    fn read(&self, host: &mut impl Host, lba: u32, blocks: &mut [Block]) -> Result<(), Error> {
        match self {
            Self::Emmc => emmc::read(host, lba, blocks),
            #[cfg(feature = "sd")]
            Self::Sd => sd::read(host, lba, blocks),
        }
    }
}

/// Only a successful identification grants access to the block reader.
pub struct UserArea<'a, H> {
    host: &'a mut H,
    sectors: u32,
    protocol: Protocol,
    failed: Option<Error>,
}

impl<H: Host> UserArea<'_, H> {
    /// Covers work between transfers, including verification inside a lease.
    pub fn expired(&self) -> bool {
        self.host.expired()
    }
}

impl<H: Host> crate::storage::Session for UserArea<'_, H> {
    fn window(&self) -> crate::storage::Window {
        self.host.window()
    }
}

impl<H: Host> ReadBlocks for UserArea<'_, H> {
    type Error = Error;

    fn sectors(&self) -> u32 {
        self.sectors
    }

    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), Error> {
        self.read_blocks(lba, core::slice::from_mut(out))
    }

    fn read_blocks(&mut self, lba: u32, blocks: &mut [Block]) -> Result<(), Error> {
        let left = self.sectors.checked_sub(lba).ok_or(Error::OutOfRange)?;
        if blocks.len() > left as usize {
            return Err(Error::OutOfRange);
        }
        if let Some(error) = self.failed {
            return Err(error);
        }
        let result = self.protocol.read(self.host, lba, blocks);
        // A failed transfer invalidates the entire range and this lease.
        self.failed = result.err();
        result
    }
}
