//! Tegra124 SDHCI configuration. The port verifies the active CAR source.
use super::{emmc::Width, sdhci::Slot};
use crate::drivers::clock::tegra124::SDMMC_SOURCE_HZ;

/// Tegra124 uses the SDMMC clock divider for HS without HOST_CONTROL.HISPD.
/// See the Tegra host driver's SDHCI_QUIRK_NO_HISPD_BIT.
pub fn slot(width: Width, max_hz: u32) -> Slot {
    Slot {
        source_hz: SDMMC_SOURCE_HZ,
        wired: width,
        max_hz,
        use_high_speed_bit: false,
    }
}
