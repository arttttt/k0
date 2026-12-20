//! Tegra124 display clocks. Byte offsets and bit positions from
//! t12x/arclk_rst.h. Banks L/H/U use matching gate and reset bits.
//! DSIA_LP and DSIB_LP in W only have gates.
use crate::drivers::Registers;

pub const RESET_L: usize = 0x04;
pub const RESET_H: usize = 0x08;
pub const RESET_U: usize = 0x0c;
pub const GATES_L: usize = 0x10;
pub const GATES_H: usize = 0x14;
pub const GATES_U: usize = 0x18;
pub const GATES_W: usize = 0x364;
pub const SET_L: usize = 0x320;
pub const CLEAR_L: usize = 0x324;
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

pub fn enabled(car: &impl Registers, reg: usize, mask: u32) -> bool {
    let value = car.read(reg);
    value != u32::MAX && value & mask == mask
}

pub fn live(car: &impl Registers, gates: usize, reset: usize, mask: u32) -> bool {
    enabled(car, gates, mask) && car.read(reset) & mask == 0
}

// Shared PLLD_BASE and PLLP_BASE fields.
const BYPASS: u32 = 1 << 31;
const ENABLE: u32 = 1 << 30;
const REF_DISABLE: u32 = 1 << 29;
const LOCK: u32 = 1 << 27;

/// HOST1X and the LP receive clocks have distinct source selector values.
pub fn host1x_source(car: &impl Registers) -> u32 {
    const HOST1X_SOURCE: usize = 0x180;
    car.read(HOST1X_SOURCE) >> SOURCE_SHIFT
}

pub const HOST1X_PLLP_OUT0: u32 = 4;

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
