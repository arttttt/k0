//! Read-only DFLL checks for the shared power bus.
use crate::drivers::{Registers, Timer};

// K1 TRM §6.1. Only the reset profile with bus arbitration enabled.
// Check twice for a pending request, as in R24.1 tegra_cl_dvfs.c.
pub fn quiet(dfll: &impl Registers, timer: &impl Timer) -> bool {
    const CTRL: usize = 0;
    const FREQ_REQ: usize = 0x14;
    const FREQ_RESET: u32 = 0xff40;
    const VDD_ADDR: usize = 0x44;
    const INTR_ENABLE: usize = 0x60;
    const DIVISOR: usize = 0x16c;
    const DIVISOR_RESET: u32 = 0x0019_0001;
    const OUTPUT: usize = 0x20;
    const FORCE: usize = 0x24;
    const I2C_CFG: usize = 0x40;
    const I2C_STATUS: usize = 0x48;
    const OUTPUT_RESET: u32 = 0x5020_0000;
    const ARBITRATED_RESET: u32 = 0x0010_f000;
    const PENDING: u32 = 1;
    const SAMPLE_US: u32 = 2;
    dfll.read(CTRL) == 0
        && dfll.read(FREQ_REQ) == FREQ_RESET
        && dfll.read(VDD_ADDR) == 0
        && dfll.read(INTR_ENABLE) == 0
        && dfll.read(DIVISOR) == DIVISOR_RESET
        && dfll.read(FORCE) == 0
        && dfll.read(OUTPUT) == OUTPUT_RESET
        && dfll.read(I2C_CFG) == ARBITRATED_RESET
        && dfll.read(I2C_STATUS) & PENDING == 0
        && timer.delay(SAMPLE_US)
        && dfll.read(I2C_STATUS) & PENDING == 0
}
