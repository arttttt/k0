//! Single-block reads from the user area of a sector-addressed eMMC.

use crate::storage::{Block, ReadBlocks};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    Idle = 0,
    OpCond = 1,
    Cid = 2,
    SetRca = 3,
    Select = 7,
    ExtCsd = 8,
    Csd = 9,
    Status = 13,
    Read = 17,
}

#[derive(Debug, PartialEq, Eq)]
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
    fn command(&mut self, cmd: Command, arg: u32, data: Option<&mut Block>) -> Result<u32, Error>;
    fn delay(&self, us: u32) -> Result<(), Error>;
}

/// Only a successful identification grants access to the block reader.
pub struct UserArea<'a, H> {
    host: &'a mut H,
    sectors: u32,
}

impl<'a, H: Host> UserArea<'a, H> {
    pub fn identify(host: &'a mut H) -> Result<Self, Error> {
        use Command::*;
        const RCA: u32 = 1 << 16;
        host.command(Idle, 0, None)?;
        host.delay(2000)?;
        let mut tries = 100;
        loop {
            let ocr = host.command(OpCond, 0x40ff_8080, None)?;
            if ocr & (1 << 31) != 0 {
                if (ocr >> 29) & 3 != 2 {
                    return Err(Error::Addressing);
                }
                break;
            }
            tries -= 1;
            if tries == 0 {
                return Err(Error::Timeout);
            }
            host.delay(10000)?;
        }
        host.command(Cid, 0, None)?;
        host.command(SetRca, RCA, None)?;
        host.command(Csd, RCA, None)?;
        host.command(Select, RCA, None)?;
        if host.command(Status, RCA, None)? & 0x1f00 != 0x900 {
            return Err(Error::NotReady);
        }

        let mut ext = [0; 512];
        host.command(ExtCsd, 0, Some(&mut ext))?;
        if ext[192] < 2 || ext[179] & 7 != 0 || ext[61] != 0 {
            return Err(Error::UnsupportedArea);
        }
        let sectors = u32::from_le_bytes([ext[212], ext[213], ext[214], ext[215]]);
        Ok(Self { host, sectors })
    }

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[derive(Default)]
    struct Card {
        commands: Vec<Command>,
        fault: u8,
    }

    impl Host for Card {
        fn command(
            &mut self,
            cmd: Command,
            arg: u32,
            data: Option<&mut Block>,
        ) -> Result<u32, Error> {
            use Command::*;
            self.commands.push(cmd);
            assert_eq!(data.is_some(), matches!(cmd, ExtCsd | Read));
            match cmd {
                OpCond if self.commands.len() == 2 || self.fault == 6 => Ok(0),
                OpCond if self.fault == 1 => Ok(0x8000_0000),
                OpCond => Ok(0xc000_0000),
                Status if self.fault == 2 => Ok(0x800),
                Status => Ok(0x900),
                ExtCsd => {
                    let ext = data.unwrap();
                    ext[192] = 7;
                    ext[179] = u8::from(self.fault == 3);
                    ext[61] = u8::from(self.fault == 4);
                    ext[212] = if self.fault == 5 { 1 } else { 2 };
                    Ok(0)
                }
                Read => {
                    assert_eq!(arg, 1);
                    data.unwrap()[0] = 42;
                    Ok(0)
                }
                _ => Ok(0),
            }
        }

        fn delay(&self, us: u32) -> Result<(), Error> {
            assert!(matches!(us, 2000 | 10000));
            Ok(())
        }
    }

    #[test]
    fn read_only_after_selection() {
        use Command::*;
        let mut host = Card::default();
        let mut block = [0; 512];
        let mut card = UserArea::identify(&mut host).unwrap();
        assert_eq!(card.sectors(), 2);
        card.read(1, &mut block).unwrap();
        assert_eq!(block[0], 42);
        assert_eq!(
            host.commands,
            [
                Idle, OpCond, OpCond, Cid, SetRca, Csd, Select, Status, ExtCsd, Read
            ]
        );
    }

    #[test]
    fn reject_invalid_area_state_or_address_before_reading() {
        for fault in 1..=6 {
            let mut host = Card {
                fault,
                ..Card::default()
            };
            let mut block = [0; 512];
            let result =
                UserArea::identify(&mut host).and_then(|mut card| card.read(1, &mut block));
            assert!(result.is_err());
            assert!(!host.commands.contains(&Command::Read));
            assert_eq!(block, [0; 512]);
            if fault == 6 {
                assert_eq!(host.commands.len(), 101);
            }
        }
    }
}
