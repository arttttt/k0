//! Tegra124 SDHCI configuration. The port verifies the active CAR source.
mod pads;
mod pins;
pub use pins::{Bias, Drive, Signals};
mod sdmmc4;
use super::{emmc::Width, sdhci::Slot};
use crate::drivers::{Registers, clock::tegra124::SDMMC_SOURCE_HZ};
pub use pads::Calibration;
pub use sdmmc4::{Sdmmc4, Wiring};
const VENDOR_CLOCK: usize = 0x100;
const TAP: u32 = 0xff << 16;
const TRIM: u32 = 0x1f << 24;
const SDR_TRIM: u32 = 4 << 24;
pub const LEGACY_HZ: u32 = SDMMC_SOURCE_HZ / 8;

pub fn vendor_clock(io: &impl Registers) -> u32 {
    io.read(VENDOR_CLOCK)
}

/// Tegra124 uses the SDMMC clock divider for HS without HOST_CONTROL.HISPD.
/// See the Tegra host driver's SDHCI_QUIRK_NO_HISPD_BIT.
pub fn slot(width: Width, max_hz: u32) -> Slot {
    Slot {
        high_speed: false,
        source_hz: SDMMC_SOURCE_HZ,
        wired: width,
        max_hz,
        use_high_speed_bit: false,
    }
}

/// Tegra K1 TRM 29.7.2. SDR uses the existing delay settings.
/// Keep the established one-line /8 path on unknown delay settings.
pub fn emmc(io: &impl Registers, width: Width, max_hz: u32) -> Slot {
    let mut slot = slot(width, max_hz);
    if vendor_clock(io) & (TAP | TRIM) == SDR_TRIM && super::sdhci::long_timeout(io) {
        slot.high_speed = true;
    } else {
        slot.wired = Width::One;
        slot.max_hz = slot.max_hz.min(LEGACY_HZ);
    }
    slot
}
