//! Tegra SDHCI vendor controls and board-provided phase limits.
mod drive;
mod pads;
mod pins;
pub use drive::{DriveFault, DriveGroup, DriveProfile, DriveStage};
pub use pins::{Bias, Signals};
mod host;
use super::{emmc::Width, sdhci::Slot};
use crate::drivers::Registers;
pub use host::{Host, Wiring};
pub use pads::{Calibration, CalibrationSample, Stage as CalibrationStage};
const VENDOR_CLOCK: usize = 0x100;
const TAP_SHIFT: u32 = 16;
const TRIM_SHIFT: u32 = 24;
const MAX_TRIM: u32 = 0x1f;
const TAP: u32 = 0xff << TAP_SHIFT;
const TRIM: u32 = MAX_TRIM << TRIM_SHIFT;

/// Board-specific phase settings for VENDOR_CLOCK. CMD21 replaces
/// only the initial TAP during HS200 tuning.
#[derive(Clone, Copy)]
pub struct Delays {
    tap: u8,
    trim: u8,
    ddr_trim: u8,
}

impl Delays {
    pub fn new(tap: u32, trim: u32, ddr_trim: u32) -> Option<Self> {
        if trim > MAX_TRIM || ddr_trim > MAX_TRIM {
            return None;
        }
        Some(Self {
            tap: tap.try_into().ok()?,
            trim: trim as u8,
            ddr_trim: ddr_trim as u8,
        })
    }

    fn sdr(self) -> u32 {
        // The borrowed SDR path qualifies TAP zero only (TRM 29.7.2).
        u32::from(self.trim) << TRIM_SHIFT
    }

    fn hs200(self) -> u32 {
        (u32::from(self.tap) << TAP_SHIFT) | self.sdr()
    }

    fn ddr52(self) -> u32 {
        (u32::from(self.tap) << TAP_SHIFT) | (u32::from(self.ddr_trim) << TRIM_SHIFT)
    }
}

pub const LEGACY_DIVIDER: u32 = 8;

pub fn vendor_clock(io: &impl Registers) -> u32 {
    io.read(VENDOR_CLOCK)
}

/// Tegra124 uses the SDMMC clock divider for HS without HOST_CONTROL.HISPD.
/// See the Tegra host driver's SDHCI_QUIRK_NO_HISPD_BIT.
pub fn slot(source_hz: u32, width: Width, max_hz: u32) -> Slot {
    Slot {
        high_speed: false,
        source_hz,
        wired: width,
        max_hz,
        use_high_speed_bit: false,
    }
}

/// Tegra K1 TRM 29.7.2. SDR uses the existing delay settings.
/// Keep the established one-line /8 path on unknown delay settings.
pub fn emmc(
    io: &impl Registers,
    source_hz: u32,
    width: Width,
    max_hz: u32,
    delays: Option<Delays>,
) -> Slot {
    let mut slot = slot(source_hz, width, max_hz);
    if delays.is_some_and(|profile| vendor_clock(io) & (TAP | TRIM) == profile.sdr())
        && super::sdhci::long_timeout(io)
    {
        slot.high_speed = true;
    } else {
        slot.wired = Width::One;
        slot.max_hz = slot.max_hz.min(source_hz / LEGACY_DIVIDER);
    }
    slot
}

pub struct Passive {
    pub misc: u32,
    pub control: u32,
    pub config: u32,
    pub interval: u32,
    pub status: u32,
}

pub enum Adjustment {
    Drive(DriveFault),
    Pads(CalibrationSample),
}

/// A Tegra port without a managed PHY can still report its vendor clock.
pub trait Monitor: super::sdhci::Port {
    fn passive(&self) -> Option<Passive> {
        None
    }
    fn adjustment(&self) -> Option<Adjustment> {
        None
    }
}

#[derive(Default)]
pub struct Diagnostics {
    pub clock: Option<u32>,
    pub passive: Option<Passive>,
    pub adjustment: Option<Adjustment>,
}
