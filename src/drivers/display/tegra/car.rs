//! Tegra124 display clocks. Byte offsets and bit positions from
//! t12x/arclk_rst.h. Banks L/H/U use matching gate and reset bits.
//! DSIA_LP and DSIB_LP in W only have gates.
use crate::drivers::Registers;

pub use crate::drivers::clock::tegra124::{
    CLEAR_L, GATES_H, GATES_L, GATES_U, GATES_W, RESET_H, RESET_L, RESET_U, SET_L, enabled, live,
};
pub const HOST1X: u32 = 1 << 28;
pub const DISP1: u32 = 1 << 27;
pub const DSIA: u32 = 1 << 16;
pub const DSIB: u32 = 1 << 18;
pub const MIPI_CAL: u32 = 1 << 24;
pub const DSIA_LP: u32 = 1 << 19;
pub const DSIB_LP: u32 = 1 << 20;
pub const LP_SOURCE_A: usize = 0x620;
pub const LP_SOURCE_B: usize = 0x624;
pub const SOURCE_SHIFT: u32 = 29;
pub const LP_DIVISOR: u32 = 0xff;

pub fn display_source(car: &impl Registers) -> u32 {
    const DISP1_SOURCE: usize = 0x138;
    car.read(DISP1_SOURCE) >> SOURCE_SHIFT
}

pub fn display_uses_plld(car: &impl Registers) -> bool {
    const PLLD_OUT0: u32 = 2;
    display_source(car) == PLLD_OUT0
}

use crate::drivers::clock::tegra124::{BYPASS, ENABLE, LOCK, REF_DISABLE};
pub use crate::drivers::clock::tegra124::{PllP, PllPFault};

/// HOST1X and the LP receive clocks have distinct source selector values.
pub fn host1x_source(car: &impl Registers) -> u32 {
    const HOST1X_SOURCE: usize = 0x180;
    car.read(HOST1X_SOURCE) >> SOURCE_SHIFT
}

pub const HOST1X_PLLP_OUT0: u32 = 4;

pub struct PllD {
    pub base: u32,
    pub misc: u32,
}

impl PllD {
    pub fn read(car: &impl Registers) -> Self {
        const PLLD_BASE: usize = 0xd0;
        const PLLD_MISC: usize = 0xdc;
        Self {
            base: car.read(PLLD_BASE),
            misc: car.read(PLLD_MISC),
        }
    }

    pub fn running(&self) -> bool {
        // NVIDIA ap15rm_clock_config.c applies an extra /8 in FO_MODE.
        // Neither the inherited video profile nor the rate model uses it.
        const FO_MODE: u32 = 1 << 31;
        const CLOCK_ENABLE: u32 = 1 << 30;
        const DIVIDER_RESET: u32 = 1 << 23;
        const LOCK_ENABLE: u32 = 1 << 22;
        self.base & (BYPASS | ENABLE | REF_DISABLE | LOCK) == ENABLE | LOCK
            && self.misc & (FO_MODE | CLOCK_ENABLE | DIVIDER_RESET | LOCK_ENABLE)
                == CLOCK_ENABLE | LOCK_ENABLE
    }

    pub fn feeds_dsi(&self) -> bool {
        const DSIA_ALTERNATE_SOURCE: u32 = 1 << 25;
        self.base & DSIA_ALTERNATE_SOURCE == 0
    }
}
