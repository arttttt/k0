//! Read-only SD v2 high-capacity cards with a bounded legacy SDR clock.
use super::{Command::*, Error, Host, UserArea};

pub(super) fn read(
    host: &mut impl Host,
    lba: u32,
    blocks: &mut [crate::storage::Block],
) -> Result<(), Error> {
    for (i, b) in blocks.iter_mut().enumerate() {
        let sector = lba.checked_add(i as u32).ok_or(Error::OutOfRange)?;
        host.command(Read, sector, Some(b))?;
    }
    Ok(())
}

pub trait SdHost: Host {
    fn transfer_clock(&mut self, max_hz: u32) -> Result<(), Error>;
    /// Bits 69..48 of the last R2 response, after removing SDHCI padding.
    fn capacity_field(&self) -> u32;
}

pub fn identify<H: SdHost>(host: &mut H) -> Result<UserArea<'_, H>, Error> {
    const VOLTAGE_CHECK: u32 = 0x1aa;
    const HIGH_CAPACITY: u32 = 1 << 30;
    const READY: u32 = 1 << 31;
    const VOLTAGE_32_TO_34: u32 = 3 << 20;
    const APP_CMD: u32 = 1 << 5;
    const RCA_MASK: u32 = 0xffff_0000;
    const R6_ERRORS: u32 = 0xe000;
    const CSD_V2: u32 = 1;
    const TRAN_READY: u32 = 0x900;
    host.command(Idle, 0, None)?;
    host.delay(2000)?;
    if host.command(SdIfCond, VOLTAGE_CHECK, None)? & 0xfff != VOLTAGE_CHECK {
        return Err(Error::Addressing);
    }
    for attempt in 0..=100 {
        if host.command(App, 0, None)? & APP_CMD == 0 {
            return Err(Error::Card);
        }
        let ocr = host.command(SdOpCond, HIGH_CAPACITY | VOLTAGE_32_TO_34, None)?;
        if ocr & READY != 0 {
            if ocr & HIGH_CAPACITY == 0 || ocr & VOLTAGE_32_TO_34 == 0 {
                return Err(Error::Addressing);
            }
            break;
        }
        if attempt == 100 {
            return Err(Error::Timeout);
        }
        host.delay(10000)?;
    }
    host.command(Cid, 0, None)?;
    let response = host.command(SdRca, 0, None)?;
    let rca = response & RCA_MASK;
    if rca == 0 || response & R6_ERRORS != 0 {
        return Err(Error::Card);
    }
    const DEFAULT_SPEED: u8 = 0x32;
    const DEFAULT_MAX_HZ: u32 = 25_000_000;
    let csd = host.command(Csd, rca, None)?;
    if csd >> 30 != CSD_V2 || csd as u8 != DEFAULT_SPEED {
        return Err(Error::Addressing);
    }
    let sectors = host
        .capacity_field()
        .checked_add(1)
        .and_then(|n| n.checked_mul(1024))
        .ok_or(Error::OutOfRange)?;
    host.command(Select, rca, None)?;
    if host.command(Status, rca, None)? & 0x1f00 != TRAN_READY {
        return Err(Error::NotReady);
    }
    host.transfer_clock(DEFAULT_MAX_HZ)?;
    Ok(UserArea {
        host,
        sectors,
        protocol: super::Protocol::Sd,
        failed: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        drivers::mmc::Command,
        storage::{Block, ReadBlocks},
    };
    struct Card {
        ocr: u32,
        capacity: u32,
        seen: std::vec::Vec<Command>,
    }
    impl SdHost for Card {
        fn transfer_clock(&mut self, hz: u32) -> Result<(), Error> {
            assert_eq!(hz, 25_000_000);
            assert_eq!(self.seen.last(), Some(&Status));
            Ok(())
        }
        fn capacity_field(&self) -> u32 {
            self.capacity
        }
    }
    impl Host for Card {
        fn delay(&self, _: u32) -> Result<(), Error> {
            Ok(())
        }
        fn command(
            &mut self,
            cmd: Command,
            arg: u32,
            block: Option<&mut Block>,
        ) -> Result<u32, Error> {
            self.seen.push(cmd);
            const ADDRESS: u32 = 0x1234_0000;
            Ok(match cmd {
                Idle | Cid => 0,
                SdIfCond => arg,
                App => 1 << 5,
                SdOpCond => self.ocr,
                SdRca => ADDRESS,
                Csd => (1 << 30) | 0x32,
                Select => {
                    assert_eq!(arg, ADDRESS);
                    0
                }
                Status => 0x900,
                Read => {
                    assert_eq!(arg, 7);
                    block.unwrap()[0] = 42;
                    0
                }
                _ => panic!("unexpected eMMC operation"),
            })
        }
    }
    #[test]
    fn only_a_selected_high_capacity_card_grants_sector_access() {
        let mut card = Card {
            ocr: 0xc030_0000,
            capacity: 8191,
            seen: std::vec::Vec::new(),
        };
        let mut disk = identify(&mut card).unwrap();
        let mut block = [0; 512];
        assert_eq!(disk.sectors(), 8388608);
        disk.read(7, &mut block).unwrap();
        assert_eq!(block[0], 42);
        assert_eq!(
            disk.read(disk.sectors(), &mut block),
            Err(Error::OutOfRange)
        );
        assert_eq!(
            card.seen,
            [
                Idle, SdIfCond, App, SdOpCond, Cid, SdRca, Csd, Select, Status, Read
            ]
        );
        card.capacity = 0x3f_ffff;
        assert_eq!(identify(&mut card).err(), Some(Error::OutOfRange));
        card.ocr = 0x8030_0000;
        assert_eq!(identify(&mut card).err(), Some(Error::Addressing));
        card.ocr = 0;
        assert_eq!(identify(&mut card).err(), Some(Error::Timeout));
    }
}
