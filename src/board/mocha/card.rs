//! Bind the selected card protocol to its one-shot host session.
use crate::hardware::soc::tegra124::Sdmmc;
use k0::drivers::mmc::{
    emmc::{HS_SDR, LEGACY, Mode},
    sdhci::Slot,
    tegra,
};

// Only SDR on the firmware's already powered and calibrated bus.
// No tuning, voltage changes or CAR reparenting during this boot.
const MODES: &[Mode] = &[HS_SDR, LEGACY];
const EMMC_MAX_HZ: u32 = 25_500_000;
#[cfg(feature = "sd")]
const SD_MAX_HZ: u32 = 6_375_000;

pub(super) fn emmc_slot(port: &Sdmmc) -> Slot {
    tegra::slot(
        port.width,
        port.max_hz.unwrap_or(EMMC_MAX_HZ).min(EMMC_MAX_HZ),
    )
}

#[cfg(feature = "sd")]
pub(super) fn sd_slot(port: &Sdmmc) -> Slot {
    tegra::slot(port.width, port.max_hz.unwrap_or(SD_MAX_HZ).min(SD_MAX_HZ))
}

use k0::{
    drivers::{
        Timer,
        mmc::{
            Error, UserArea,
            sdhci::{Controller, Observation, Port, Session, SessionError},
        },
    },
    storage::ReadBlocks,
};

#[derive(Default)]
pub(super) struct Measurements {
    pub host: Observation,
    pub sectors: u32,
}

pub(super) struct Card<'io, 'out, R, T> {
    pub controller: Controller<'io, R, T>,
    pub ready: bool,
    pub device: k0::config::request::BootDevice,
    pub observer: Option<&'out mut Measurements>,
}

impl<R: Port, T: Timer> Card<'_, '_, R, T> {
    pub fn read<O>(
        self,
        run: impl FnOnce(&mut UserArea<'_, Session<'_, R, T>>) -> Result<O, Error>,
    ) -> Result<O, SessionError> {
        let (host, sectors) = match self.observer {
            Some(m) => (Some(&mut m.host), Some(&mut m.sectors)),
            None => (None, None),
        };
        self.controller.with_host(self.ready, host, |session| {
            use k0::config::request::BootDevice;
            let mut disk = match self.device {
                BootDevice::Emmc => UserArea::identify(session, MODES)?,
                #[cfg(feature = "sd")]
                BootDevice::Sd => k0::drivers::mmc::sd::identify(session)?,
            };
            if let Some(count) = sectors {
                *count = disk.sectors();
            }
            run(&mut disk)
        })
    }
}
