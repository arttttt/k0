//! Tegra124 CAR gates, resets and SDMMC clock sources (t12x/arclk_rst.h).
use crate::drivers::Registers;

pub const RESET_L: usize = 0x04;
pub const RESET_H: usize = 0x08;
pub const RESET_U: usize = 0x0c;
pub const GATES_L: usize = 0x10;
pub const GATES_H: usize = 0x14;
pub const GATES_U: usize = 0x18;
pub const GATES_W: usize = 0x364;
pub const ASSERT_H: usize = 0x308;
pub const RELEASE_H: usize = 0x30c;
pub const ASSERT_U: usize = 0x310;
pub const RELEASE_U: usize = 0x314;
pub const SET_W: usize = 0x448;
pub const SET_L: usize = 0x320;
pub const CLEAR_L: usize = 0x324;
pub fn enabled(car: &impl Registers, reg: usize, mask: u32) -> bool {
    let value = car.read(reg);
    value != u32::MAX && value & mask == mask
}

pub fn live(car: &impl Registers, gates: usize, reset: usize, mask: u32) -> bool {
    enabled(car, gates, mask) && car.read(reset) & mask == 0
}

pub const SDMMC3_GATE: u32 = 69;
pub const SDMMC4_GATE: u32 = 15;
pub const SDMMC4_SOURCE: usize = 0x164;
pub const SDMMC3_SOURCE: usize = 0x1bc;
pub const SDMMC_SOURCE_HZ: u32 = 51_000_000;
pub const PLLP_OUT0_HZ: u32 = 408_000_000;
/// Source selector zero is PLLP_OUT0. The divider encodes 2 * ratio - 2.
pub const SDMMC_PLLP_51MHZ: u32 = 2 * (PLLP_OUT0_HZ / SDMMC_SOURCE_HZ - 1);

// Shared PLLD_BASE and PLLP_BASE fields.
pub(crate) const BYPASS: u32 = 1 << 31;
pub(crate) const ENABLE: u32 = 1 << 30;
pub(crate) const REF_DISABLE: u32 = 1 << 29;
pub(crate) const LOCK: u32 = 1 << 27;

#[derive(Clone, Copy)]
pub enum PllPFault {
    Unreadable,
    Bypass,
    Disabled,
    Reference,
    Detection,
    Unlocked,
}

pub struct PllP {
    base: u32,
    misc: u32,
}

impl PllP {
    pub fn read(car: &impl Registers) -> Self {
        const PLLP_BASE: usize = 0xa0;
        const PLLP_MISC: usize = 0xac;
        Self {
            base: car.read(PLLP_BASE),
            misc: car.read(PLLP_MISC),
        }
    }

    pub fn check(&self) -> Result<(), PllPFault> {
        const LOCK_ENABLE: u32 = 1 << 18;
        if self.base == u32::MAX || self.misc == u32::MAX {
            return Err(PllPFault::Unreadable);
        }
        if self.base & BYPASS != 0 {
            return Err(PllPFault::Bypass);
        }
        if self.base & ENABLE == 0 {
            return Err(PllPFault::Disabled);
        }
        if self.base & REF_DISABLE != 0 {
            return Err(PllPFault::Reference);
        }
        if self.misc & LOCK_ENABLE == 0 {
            return Err(PllPFault::Detection);
        }
        if self.base & LOCK == 0 {
            return Err(PllPFault::Unlocked);
        }
        Ok(())
    }

    /// The LP rate calculation assumes the fixed table. HOST1X register
    /// access only requires a running clock, regardless of divider ownership.
    pub fn fixed_rate(&self) -> bool {
        const OVERRIDE: u32 = 1 << 28;
        self.check().is_ok() && self.base & OVERRIDE == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Bank(u32, u32);
    impl Registers for Bank {
        fn read(&self, reg: usize) -> u32 {
            match reg {
                0x10 => self.0,
                0x04 => self.1,
                _ => panic!(),
            }
        }
        fn write(&self, _: usize, _: u32) {
            panic!()
        }
    }
    #[test]
    fn unavailable_gated_and_reset_hosts_are_not_live() {
        let host = 1 << SDMMC4_GATE;
        for bank in [
            Bank(u32::MAX, 0),
            Bank(0, 0),
            Bank(host, host),
            Bank(host, u32::MAX),
        ] {
            assert!(!live(&bank, GATES_L, RESET_L, host));
        }
        assert!(live(&Bank(host, 0), GATES_L, RESET_L, host));
        assert_eq!(SDMMC_PLLP_51MHZ, 14);
    }
}
