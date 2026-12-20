//! Request stock bootloader mode, preserving unrelated PMC scratch bits.
//! Linux drivers/soc/tegra/pmc.c, tegra_pmc_program_reboot_reason.
use crate::drivers::Registers;
const CONTROL: usize = 0;
const SCRATCH0: usize = 0x50;
const MAIN_RESET: u32 = 1 << 4;
const RECOVERY: u32 = 1 << 31;
const BOOTLOADER: u32 = 1 << 30;
const RCM: u32 = 1 << 1;
const MODES: u32 = RECOVERY | BOOTLOADER | RCM;

/// A return never permits Linux entry. Do not retry a rejected reset or
/// a request still pending on a subsequent entry.
pub fn bootloader(pmc: &mut impl Registers) {
    bootloader_after(pmc, || {});
}

pub fn bootloader_after(pmc: &mut impl Registers, before_reset: impl FnOnce()) {
    let old = pmc.read(SCRATCH0);
    let control = pmc.read(CONTROL);
    if old == u32::MAX || old & MODES != 0 || control == u32::MAX || control & MAIN_RESET != 0 {
        return;
    }
    let next = old | BOOTLOADER;
    pmc.write(SCRATCH0, next);
    if pmc.read(SCRATCH0) == next {
        before_reset();
        pmc.write(CONTROL, control | MAIN_RESET);
        pmc.read(CONTROL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    struct Pmc {
        scratch: Cell<u32>,
        control: Cell<u32>,
        lost: bool,
    }
    impl Registers for Pmc {
        fn read(&self, reg: usize) -> u32 {
            match reg {
                0 => self.control.get(),
                0x50 => self.scratch.get(),
                _ => panic!(),
            }
        }
        fn write(&self, reg: usize, value: u32) {
            match reg {
                0 => self.control.set(value),
                0x50 if !self.lost => self.scratch.set(value),
                0x50 => {}
                _ => panic!(),
            }
        }
    }
    #[test]
    fn only_a_confirmed_fresh_request_can_reset() {
        for old in [1, 2, 1 << 30, 1 << 31, u32::MAX] {
            for lost in [false, true] {
                let mut bank = Pmc {
                    scratch: Cell::new(old),
                    control: Cell::new(0x100),
                    lost,
                };
                bootloader(&mut bank);
                let accepted = old == 1 && !lost;
                assert_eq!(bank.scratch.get(), if accepted { 0x40000001 } else { old });
                assert_eq!(bank.control.get(), if accepted { 0x110 } else { 0x100 });
                bank.control.set(0x100);
                bootloader(&mut bank);
                assert_eq!(bank.control.get(), 0x100);
            }
        }
    }
}
