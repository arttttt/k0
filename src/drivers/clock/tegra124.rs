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

pub const SDMMC4_SOURCE: usize = 0x164;
pub const SDMMC3_SOURCE: usize = 0x1bc;
pub const SDMMC_SOURCE_HZ: u32 = 51_000_000;
const PLLP_OUT0_HZ: u32 = 408_000_000;
/// Source selector zero is PLLP_OUT0. The divider encodes 2 * ratio - 2.
pub const SDMMC_PLLP_51MHZ: u32 = 2 * (PLLP_OUT0_HZ / SDMMC_SOURCE_HZ - 1);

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
        let host = 1 << 15;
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
