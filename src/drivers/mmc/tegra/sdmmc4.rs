//! Tegra K1 TRM 29.7.1, 29.7.2 and 29.7.9. Only SDMMC4 is owned.
//! The parent PLL, voltage rails and pad calibration remain firmware-owned.
use super::{SDR_TRIM, TAP, TRIM, VENDOR_CLOCK};
use crate::drivers::{
    Registers, Timer,
    clock::tegra124 as car,
    mmc::{
        Error,
        emmc::{FastBus, Rejection, Setting, Supply, Timing, Width},
        sdhci::{Phy, Port},
    },
};
use core::cell::Cell;

const SPI_OVERRIDE: u32 = 1 << 2;
const PADPIPE_OVERRIDE: u32 = 1 << 3;
const BASE_MHZ: u32 = 0xff << 8;
const TAP_SHIFT: u32 = 16;
const INITIAL_TAP: u32 = 4 << TAP_SHIFT;
const VENDOR_MISC: usize = 0x120;
const ENABLE_SDR104: u32 = 1 << 3;
const ENABLE_DDR50: u32 = 1 << 9;
const PAD_CONTROL: usize = 0x1e0;
const VREF: u32 = 0xf;
const VREF_DEFAULT: u32 = 7;
const AUTO_CAL_INTERVAL: usize = 0x1e8;
const AUTO_CAL_CONFIG: usize = 0x1e4;
const AUTO_CAL_STATUS: usize = 0x1ec;
const CAL_ENABLE: u32 = 1 << 29;
const CAL_OVERRIDE: u32 = 1 << 30;
const CAL_ACTIVE: u32 = 1 << 31;
const OFFSETS: u32 = 0x7f7f;
const MHZ: u32 = 1_000_000;
const SOURCE_SETTLE_US: u32 = 2;

/// Board limits for a fixed 1.8 V I/O supply and 3.3 V device supply.
#[derive(Clone, Copy, Default)]
pub struct Wiring {
    pub hs200_hz: u32,
    pub ddr_hz: u32,
    pub power_class: u8,
    pub calibration_offsets: u16,
}

#[derive(Clone, Copy)]
struct Snapshot {
    source: u32,
    clock: u32,
    misc: u32,
}

/// Separate instance per eMMC lease. No CAR capability is given to SD.
pub struct Sdmmc4<'a, R, C, T> {
    io: &'a mut R,
    car: &'a mut C,
    timer: &'a T,
    width: Width,
    wiring: Wiring,
    saved: Cell<Option<Snapshot>>,
}

impl<'a, R: Port, C: Registers, T: Timer> Sdmmc4<'a, R, C, T> {
    pub fn new(io: &'a mut R, car: &'a mut C, timer: &'a T, width: Width, wiring: Wiring) -> Self {
        Self {
            io,
            car,
            timer,
            width,
            wiring,
            saved: Cell::new(None),
        }
    }

    fn state(&self) -> Result<Snapshot, Rejection> {
        let source = self.car.read(car::SDMMC4_SOURCE);
        if source != car::SDMMC_PLLP_51MHZ || !car::PllP::read(self.car).fixed_rate() {
            return Err(Rejection::Clock);
        }
        let clock = self.io.read(VENDOR_CLOCK);
        let misc = self.io.read(VENDOR_MISC);
        let cal = self.io.read(AUTO_CAL_CONFIG);
        let status = self.io.read(AUTO_CAL_STATUS);
        let mask = CAL_ACTIVE | CAL_OVERRIDE | CAL_ENABLE | OFFSETS;
        let expected = CAL_ENABLE | u32::from(self.wiring.calibration_offsets);
        if clock == u32::MAX
            || misc == u32::MAX
            || self.io.read(PAD_CONTROL) & VREF != VREF_DEFAULT
            || cal & mask != expected
            || status & CAL_ACTIVE != 0
        {
            return Err(Rejection::Calibration);
        }
        Ok(Snapshot {
            source,
            clock,
            misc,
        })
    }

    fn source(&self, value: u32) -> bool {
        self.car.write(car::SDMMC4_SOURCE, value);
        self.car.read(car::SDMMC4_SOURCE) == value
            && self.timer.delay(SOURCE_SETTLE_US)
            && car::PllP::read(self.car).fixed_rate()
    }

    fn write_checked(&self, reg: usize, value: u32) -> bool {
        self.io.write(reg, value);
        self.io.read(reg) == value
    }

    // PLLP /5 is a Tegra12 tuning point. It stays in the same DVFS
    // column as 51 MHz without a PMIC transaction or a new voltage vote.
    fn plan(&self, timing: Timing, ceiling: u32) -> Option<(u32, u32)> {
        const DIVIDER: u32 = 5;
        let (limit, card_divider) = match timing {
            Timing::Hs200 => (self.wiring.hs200_hz, 1),
            Timing::Ddr52 => (self.wiring.ddr_hz, 2),
            _ => return None,
        };
        let hz = car::PLLP_OUT0_HZ / DIVIDER / card_divider;
        (hz <= limit.min(ceiling)).then_some((hz, DIVIDER))
    }
}

impl<R: Port, C, T> Registers for Sdmmc4<'_, R, C, T> {
    fn read(&self, reg: usize) -> u32 {
        self.io.read(reg)
    }
    fn write(&self, reg: usize, value: u32) {
        self.io.write(reg, value)
    }
}
impl<R: Port, C: Registers, T: Timer> Port for Sdmmc4<'_, R, C, T> {
    fn phy(&self) -> impl Phy + '_ {
        self
    }
    fn passive_sample(&self) -> Option<[u32; 5]> {
        Some(
            [
                VENDOR_MISC,
                PAD_CONTROL,
                AUTO_CAL_CONFIG,
                AUTO_CAL_INTERVAL,
                AUTO_CAL_STATUS,
            ]
            .map(|reg| self.io.read(reg)),
        )
    }
    fn diagnostic(&self) -> u32 {
        self.io.diagnostic()
    }
    fn write8(&self, reg: usize, value: u8) {
        self.io.write8(reg, value)
    }
    fn write16(&self, reg: usize, value: u16) {
        self.io.write16(reg, value)
    }
}
impl<R: Port, C: Registers, T: Timer> Phy for &Sdmmc4<'_, R, C, T> {
    fn bus(&self, timing: Timing, ceiling: u32) -> Result<FastBus, Rejection> {
        let (hz, _) = self.plan(timing, ceiling).ok_or(Rejection::Wiring)?;
        self.state()?;
        Ok(FastBus {
            width: self.width,
            hz,
            vcc: Supply::High,
            max_power_class: self.wiring.power_class,
        })
    }
    fn activate(&self, setting: Setting) -> Result<u32, Error> {
        let (hz, divider) = self
            .plan(setting.timing, setting.hz)
            .ok_or(Error::NotReady)?;
        if hz != setting.hz || self.saved.get().is_some() {
            return Err(Error::NotReady);
        }
        let old = self.state().map_err(|_| Error::NotReady)?;
        let source = car::PLLP_OUT0_HZ / divider;
        let (phase, cap) = match setting.timing {
            Timing::Hs200 => (INITIAL_TAP | SDR_TRIM, ENABLE_SDR104),
            Timing::Ddr52 => (INITIAL_TAP, ENABLE_DDR50),
            _ => return Err(Error::NotReady),
        };
        self.saved.set(Some(old));
        // Match R24.1 TEGRA_SDHCI_NVQUIRKS during active transfers.
        // BASE_CLK_FREQ is a whole-MHz capability, never used for dividers.
        let clock = (old.clock & !(BASE_MHZ | TAP | TRIM | SPI_OVERRIDE))
            | PADPIPE_OVERRIDE
            | (source.div_ceil(MHZ) << 8)
            | phase;
        if !self.source(2 * (divider - 1))
            || !self.write_checked(VENDOR_CLOCK, clock)
            || !self.write_checked(VENDOR_MISC, old.misc | cap)
        {
            return Err(Error::Controller);
        }
        Ok(source)
    }
    fn tap(&self, tap: u8) -> Result<(), Error> {
        let old = self.io.read(VENDOR_CLOCK);
        let value = (old & !TAP) | (u32::from(tap) << TAP_SHIFT);
        if self.saved.get().is_none() || old == u32::MAX || !self.write_checked(VENDOR_CLOCK, value)
        {
            return Err(Error::Controller);
        }
        Ok(())
    }
    fn tune(&self, sample: impl FnMut(u8) -> Result<bool, Error>) -> Result<(), Error> {
        sweep(sample)
    }
    fn restore(&self) -> Result<(), Error> {
        if let Some(old) = self.saved.get() {
            // Try all three even when one readback fails. Retain the snapshot
            // until the final session cleanup has confirmed restoration.
            let source = self.source(old.source);
            let clock = self.write_checked(VENDOR_CLOCK, old.clock);
            let misc = self.write_checked(VENDOR_MISC, old.misc);
            if !(source && clock && misc) {
                return Err(Error::Controller);
            }
            self.saved.set(None);
        }
        Ok(())
    }
}

fn sweep(mut sample: impl FnMut(u8) -> Result<bool, Error>) -> Result<(), Error> {
    // TRM 29.7.9 excludes 0..10. Require a guard on both sides.
    const FIRST: u8 = 11;
    const MIN_SPAN: u8 = 5; // Six inclusive taps, as in the Tegra12 window filter.
    let mut start = None;
    let mut best = None;
    let mut span = 0;
    for tap in FIRST..=u8::MAX {
        if !sample(tap)? {
            start = None;
            continue;
        }
        let low = *start.get_or_insert(tap);
        let run = tap - low;
        if run >= MIN_SPAN && run > span {
            span = run;
            best = Some(low + ((u16::from(run) * 3) / 4) as u8);
        }
    }
    let chosen = best.ok_or(Error::NotReady)?;
    if !sample(chosen)? {
        return Err(Error::Card);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_window_respects_edges_and_rechecks_the_winner() {
        let mut last = 0;
        sweep(|tap| {
            assert!(tap >= 11);
            last = tap;
            Ok((11..=20).contains(&tap) || tap >= 235)
        })
        .unwrap();
        assert_eq!(last, 250);
        assert_eq!(sweep(|tap| Ok(tap <= 15)), Err(Error::NotReady));
        assert_eq!(sweep(|tap| Ok(tap <= 16)), Ok(()));
        assert_eq!(sweep(|_| Err(Error::Timeout)), Err(Error::Timeout));
        let mut scanned = false;
        assert_eq!(
            sweep(|tap| {
                let passed = !scanned;
                scanned |= tap == u8::MAX;
                Ok(passed)
            }),
            Err(Error::Card)
        );
    }
}
