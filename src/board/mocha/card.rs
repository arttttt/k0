//! Bind the selected card protocol to its one-shot host session.
use crate::hardware::soc::tegra124::Sdmmc;
use k0::drivers::mmc::{
    emmc::{DDR52, HS_SDR, HS200, LEGACY, Mode},
    sdhci::Slot,
    tegra,
};

// The order expresses board preference. Both endpoints must grant each mode.
pub(super) const MODES: &[Mode] = &[HS200, DDR52, HS_SDR, LEGACY];

#[cfg(feature = "verify")]
pub(super) const SDR: &[Mode] = &[HS_SDR, LEGACY];

#[cfg(feature = "sd")]
const SD_MAX_HZ: u32 = tegra::LEGACY_HZ;

pub(super) fn emmc_slot(io: &impl Port, port: &Sdmmc) -> Slot {
    tegra::emmc(io, port.width, port.max_hz.unwrap_or(0))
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

#[cfg(feature = "verify")]
impl Measurements {
    pub fn retry_sdr(&self) -> Option<k0::drivers::mmc::emmc::Timing> {
        let transfer = self.host.transfer.as_ref()?;
        let timing = transfer.status.setting?.timing;
        (timing.advanced()
            && transfer.status.read_error
            && transfer.result.as_ref().err()?.cleanup.is_none())
        .then_some(timing)
    }
}

pub(super) struct Card<'io, 'out, R, T> {
    pub controller: Controller<'io, R, T>,
    pub ready: bool,
    pub modes: &'static [Mode],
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
        self.controller.with_host(
            self.ready,
            host,
            |session, pending| match self.device {
                k0::config::request::BootDevice::Emmc => {
                    k0::drivers::mmc::emmc::restore(session, pending)
                }
                #[cfg(feature = "sd")]
                k0::config::request::BootDevice::Sd => Ok(()),
            },
            |session| {
                use k0::config::request::BootDevice;
                let mut disk = match self.device {
                    BootDevice::Emmc => UserArea::identify(session, self.modes)?,
                    #[cfg(feature = "sd")]
                    BootDevice::Sd => k0::drivers::mmc::sd::identify(session)?,
                };
                if let Some(count) = sectors {
                    *count = disk.sectors();
                }
                run(&mut disk)
            },
        )
    }
}
