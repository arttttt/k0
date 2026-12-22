//! Bind the selected card protocol to its one-shot host session.
use crate::hardware::soc::tegra124::Sdmmc;
use k0::drivers::clock::tegra124::{
    SDMMC_SOURCE_HZ,
    sdmmc::{FAST_HZ, NORMAL_HZ},
};
use k0::drivers::mmc::{
    emmc::{DDR52, HS_SDR, HS200, LEGACY, Mode},
    sdhci::Slot,
    tegra,
};

// The order expresses board preference. Both endpoints must grant each mode.
pub(super) const MODES: &[Mode] = &[
    Mode::hs200_x8(FAST_HZ),
    HS200.capped(NORMAL_HZ),
    DDR52,
    HS_SDR,
    LEGACY,
];

/// Mocha connects VDD_CORE to TPS65913 SMPS7 on the power I2C bus.
/// R24.1 tegra12_dvfs.c, SDMMC4 column above 136 MHz.
pub(super) fn qualify(
    port: &mut Sdmmc,
    clocks: &mut crate::hardware::soc::tegra124::Clocks,
    timer: &crate::hardware::soc::tegra124::Counter,
) -> Result<(), k0::boot::Error> {
    use k0::drivers::{mmc::emmc::Width, pmic::palmas};
    const MOCHA_SKU: u8 = 0x27; // R24.1 tegra12_speedo.c, SoC speedo ID 0.
    const MIN_CORE_MV: u16 = 1125;
    const NOMINAL_CORE_MV: u16 = 1150;
    if port.width == Width::Eight
        && port.hs200_limit() >= FAST_HZ
        && clocks.sku() == Some(MOCHA_SKU)
        && clocks
            .with_i2c5(timer, |bus| palmas::smps7_mv(bus))
            .map_err(|_| k0::boot::Error::PowerBus)?
            .is_some_and(|mv| (MIN_CORE_MV..=NOMINAL_CORE_MV).contains(&mv))
    {
        port.grant_hs200(FAST_HZ);
    }
    Ok(())
}

#[cfg(feature = "verify")]
pub(super) const SDR: &[Mode] = &[HS_SDR, LEGACY];

#[cfg(feature = "sd")]
const SD_MAX_HZ: u32 = SDMMC_SOURCE_HZ / tegra::LEGACY_DIVIDER;

/// The R24.1 Mocha pinmux routes CLK unbiased
/// and CMD pulled up. Also accept the K1 TRM 29.7.1.6 external pull-up layout.
pub(super) fn routed(signals: tegra::Signals) -> bool {
    use tegra::Bias;
    signals.matches(Bias::None, Bias::PullUp) || signals.matches(Bias::PullDown, Bias::None)
}

pub(super) fn emmc_slot(io: &impl Port, port: &Sdmmc) -> Slot {
    tegra::emmc(
        io,
        SDMMC_SOURCE_HZ,
        port.width,
        port.max_hz.unwrap_or(0),
        port.delays(),
    )
}

#[cfg(feature = "sd")]
pub(super) fn sd_slot(port: &Sdmmc) -> Slot {
    tegra::slot(
        SDMMC_SOURCE_HZ,
        port.width,
        port.max_hz.unwrap_or(SD_MAX_HZ).min(SD_MAX_HZ),
    )
}

use k0::{
    drivers::{
        Timer,
        mmc::{
            Error, UserArea,
            sdhci::{
                Controller, Initial, Observation, Observer, Port, Session, SessionError, Transfer,
            },
        },
    },
    storage::ReadBlocks,
};

#[derive(Default)]
pub(super) struct Samples {
    #[cfg(feature = "app-profile")]
    pub profile: bool,
    pub host: Observation,
    pub platform: tegra::Diagnostics,
}

impl<R: tegra::Monitor> Observer<R> for Samples {
    #[cfg(feature = "app-profile")]
    fn measure_pio(&self) -> bool {
        self.profile
    }
    fn initial(&mut self, port: &R, state: Initial, active: bool) {
        self.host.initial(port, state, active);
        self.platform = tegra::Diagnostics {
            clock: Some(tegra::vendor_clock(port)),
            passive: if active { None } else { port.passive() },
            adjustment: None,
        };
    }

    fn completed(&mut self, port: &R, transfer: Transfer) {
        self.host.completed(port, transfer);
        self.platform.adjustment = port.adjustment();
    }
}

#[derive(Default)]
pub(super) struct Measurements<M = Samples> {
    pub samples: M,
    pub sectors: u32,
}

pub(super) struct Card<'io, 'out, R, T, M> {
    pub controller: Controller<'io, R, T>,
    pub ready: bool,
    pub modes: &'static [Mode],
    pub device: k0::config::request::BootDevice,
    pub observer: Option<&'out mut Measurements<M>>,
}

impl<R: Port, T: Timer, M: Observer<R>> Card<'_, '_, R, T, M> {
    pub fn read<O>(
        self,
        run: impl FnOnce(&mut UserArea<'_, Session<'_, R, T>>) -> Result<O, Error>,
    ) -> Result<O, SessionError> {
        let (host, sectors) = match self.observer {
            Some(m) => (Some(&mut m.samples), Some(&mut m.sectors)),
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
