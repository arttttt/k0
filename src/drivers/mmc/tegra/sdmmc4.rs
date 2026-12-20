//! Tegra K1 TRM 29.7.1, 29.7.2 and 29.7.9. Only SDMMC4 is owned.
//! The parent PLL and voltage rails are outside the controller lease.
use super::pads::{
    AUTO_CAL_CONFIG, AUTO_CAL_INTERVAL, AUTO_CAL_STATUS, CAL_ENABLE, Calibration, PAD_CONTROL, Pads,
};
use super::{Delays, DriveGroup, DriveProfile, TAP, TAP_SHIFT, TRIM, VENDOR_CLOCK};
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
const VENDOR_MISC: usize = 0x120;
const ENABLE_SDR104: u32 = 1 << 3;
const ENABLE_DDR50: u32 = 1 << 9;
const MHZ: u32 = 1_000_000;
const SOURCE_SETTLE_US: u32 = 2;

/// Board limits for a fixed 1.8 V I/O supply and 3.3 V device supply.
#[derive(Clone, Copy, Default)]
pub struct Wiring {
    pub vcc: Option<Supply>,
    pub hs200_hz: u32,
    pub ddr_hz: u32,
    pub power_class: u8,
    pub calibration: Option<Calibration>,
    pub delays: Option<Delays>,
    pub drive: Option<DriveProfile>,
}

#[derive(Clone, Copy)]
struct Snapshot {
    source: u32,
    clock: u32,
    misc: u32,
}

/// Separate instance per eMMC lease. No CAR capability is given to SD.
pub struct Sdmmc4<'a, R, C, T, G> {
    io: &'a mut R,
    car: &'a mut C,
    timer: &'a T,
    width: Width,
    wiring: Wiring,
    saved: Cell<Option<Snapshot>>,
    pads: Pads,
    drive: DriveGroup<G>,
}

impl<'a, R: Port, C: Registers, T: Timer, G: Registers> Sdmmc4<'a, R, C, T, G> {
    pub fn new(
        io: &'a mut R,
        car: &'a mut C,
        timer: &'a T,
        width: Width,
        wiring: Wiring,
        drive: DriveGroup<G>,
    ) -> Self {
        Self {
            io,
            car,
            timer,
            width,
            wiring,
            saved: Cell::new(None),
            pads: Pads::default(),
            drive,
        }
    }

    fn state(&self) -> Result<Snapshot, Rejection> {
        let source = self.car.read(car::SDMMC4_SOURCE);
        if source != car::SDMMC_PLLP_51MHZ || !car::PllP::read(self.car).fixed_rate() {
            return Err(Rejection::Clock);
        }
        let clock = self.io.read(VENDOR_CLOCK);
        let misc = self.io.read(VENDOR_MISC);
        self.wiring.delays.ok_or(Rejection::Wiring)?;
        let profile = self.wiring.calibration.ok_or(Rejection::Wiring)?;
        if clock == u32::MAX || misc == u32::MAX || !self.pads.available(self.io, profile) {
            return Err(Rejection::Calibration);
        }
        let drive = self.wiring.drive.ok_or(Rejection::Wiring)?;
        if !self
            .drive
            .available(drive, self.io.read(AUTO_CAL_CONFIG) & CAL_ENABLE != 0)
        {
            return Err(Rejection::Wiring);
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

impl<R: Port, C, T, G> Registers for Sdmmc4<'_, R, C, T, G> {
    fn read(&self, reg: usize) -> u32 {
        self.io.read(reg)
    }
    fn write(&self, reg: usize, value: u32) {
        self.io.write(reg, value)
    }
}
impl<R: Port, C: Registers, T: Timer, G: Registers> Port for Sdmmc4<'_, R, C, T, G> {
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
    fn calibration_sample(&self) -> Option<[u32; 5]> {
        self.drive.failure_sample().or_else(|| self.pads.sample())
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
impl<R: Port, C: Registers, T: Timer, G: Registers> Phy for &Sdmmc4<'_, R, C, T, G> {
    fn vcc(&self) -> Option<Supply> {
        self.wiring.vcc
    }
    fn bus(&self, timing: Timing, ceiling: u32) -> Result<FastBus, Rejection> {
        let (hz, _) = self.plan(timing, ceiling).ok_or(Rejection::Wiring)?;
        self.state()?;
        Ok(FastBus {
            width: self.width,
            hz,
            vcc: self.vcc().ok_or(Rejection::Wiring)?,
            max_power_class: self.wiring.power_class,
        })
    }
    fn prepare(&self) -> Result<(), Error> {
        self.state().map_err(|_| Error::NotReady)?;
        let profile = self.wiring.calibration.ok_or(Error::NotReady)?;
        let drive = self.wiring.drive.ok_or(Error::NotReady)?;
        self.drive
            .prepare(drive, self.io.read(AUTO_CAL_CONFIG) & CAL_ENABLE != 0)?;
        self.pads.prepare(self.io, self.timer, profile)
    }
    fn activate(&self, setting: Setting) -> Result<u32, Error> {
        let (hz, divider) = self
            .plan(setting.timing, setting.hz)
            .ok_or(Error::NotReady)?;
        if hz != setting.hz || self.saved.get().is_some() {
            return Err(Error::NotReady);
        }
        let old = self.state().map_err(|_| Error::NotReady)?;
        if !self.pads.ready(self.io) {
            return Err(Error::NotReady);
        }
        let source = car::PLLP_OUT0_HZ / divider;
        let delays = self.wiring.delays.ok_or(Error::NotReady)?;
        let (phase, cap) = match setting.timing {
            Timing::Hs200 => (delays.hs200(), ENABLE_SDR104),
            Timing::Ddr52 => (delays.ddr52(), ENABLE_DDR50),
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
    fn busy(&self) -> bool {
        self.pads.busy(self.io)
    }
    fn restore(&self) -> Result<(), Error> {
        // Restore static drive only after the calibration engine is idle
        // and its original controls have been confirmed.
        let pads = self
            .pads
            .restore(self.io)
            .and_then(|()| self.drive.restore());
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
        pads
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

    #[derive(Default)]
    struct Bank {
        regs: std::cell::RefCell<std::collections::BTreeMap<usize, u32>>,
        drop_next: Cell<Option<usize>>,
        calibrating: Cell<bool>,
    }

    impl Registers for Bank {
        fn read(&self, reg: usize) -> u32 {
            if reg == AUTO_CAL_STATUS && self.calibrating.replace(false) {
                return super::super::pads::ACTIVE;
            }
            *self.regs.borrow().get(&reg).unwrap_or(&0)
        }

        fn write(&self, reg: usize, value: u32) {
            if self.drop_next.get() == Some(reg) {
                self.drop_next.set(None);
            } else {
                if reg == AUTO_CAL_CONFIG && value & super::super::pads::START != 0 {
                    self.calibrating.set(true);
                }
                self.regs.borrow_mut().insert(reg, value);
            }
        }
    }

    impl Port for Bank {
        fn write8(&self, _: usize, _: u8) {
            unreachable!()
        }
        fn write16(&self, _: usize, _: u16) {
            unreachable!()
        }
    }

    #[derive(Default)]
    struct Counter(Cell<u32>);
    impl Timer for Counter {
        fn now(&self) -> u32 {
            let time = self.0.get();
            self.0.set(time + 1);
            time
        }
    }

    #[test]
    fn board_delays_are_bounded_and_mode_specific() {
        let tap = 0xa5;
        let trim = 17;
        let ddr_trim = 23;
        let delays = Delays::new(tap, trim, ddr_trim).unwrap();
        assert_eq!(delays.sdr(), trim << super::super::TRIM_SHIFT);
        assert_eq!(delays.hs200(), (tap << TAP_SHIFT) | delays.sdr());
        assert_eq!(
            delays.ddr52(),
            (tap << TAP_SHIFT) | (ddr_trim << super::super::TRIM_SHIFT)
        );
        assert_eq!(Delays::new(255, 31, 31).unwrap().hs200(), TAP | TRIM);
        assert!(Delays::new(256, 0, 0).is_none());
        assert!(Delays::new(0, 32, 0).is_none());
        assert!(Delays::new(0, 0, 32).is_none());
    }

    #[test]
    fn lost_register_write_keeps_the_snapshot_until_all_registers_match() {
        const PLLP_BASE: usize = 0xa0;
        const PLLP_MISC: usize = 0xac;
        const LOCK_DETECTION: u32 = 1 << 18;
        const EBT_CLOCK: u32 = 0x0004_d00d;
        use super::super::pads::{CAL_ENABLE, VREF_DEFAULT};
        const OFFSETS_18V: u32 = 0x0202;
        const RATE: u32 = 81_600_000;
        for reg in [car::SDMMC4_SOURCE, VENDOR_CLOCK, VENDOR_MISC] {
            for restoring in [false, true] {
                let mut io = Bank::default();
                let mut car = Bank::default();
                let timer = Counter::default();
                car.write(PLLP_BASE, car::ENABLE | car::LOCK);
                car.write(PLLP_MISC, LOCK_DETECTION);
                car.write(car::SDMMC4_SOURCE, car::SDMMC_PLLP_51MHZ);
                io.write(VENDOR_CLOCK, EBT_CLOCK);
                io.write(PAD_CONTROL, VREF_DEFAULT);
                const VALID_PAD_CODES: u32 = 0x1212_1010;
                io.write(AUTO_CAL_STATUS, VALID_PAD_CODES);
                io.write(AUTO_CAL_CONFIG, CAL_ENABLE | OFFSETS_18V);
                let wiring = Wiring {
                    hs200_hz: RATE,
                    calibration: Calibration::new(OFFSETS_18V),
                    delays: Delays::new(4, 4, 0),
                    drive: DriveProfile::new(50, true),
                    ..Wiring::default()
                };
                let group = Bank::default();
                const GMA_50_OHMS: u32 = 0x0020_4044;
                group.write(0, GMA_50_OHMS);
                let port = Sdmmc4::new(
                    &mut io,
                    &mut car,
                    &timer,
                    Width::Eight,
                    wiring,
                    DriveGroup::new(group),
                );
                let phy = port.phy();
                let setting = Setting {
                    width: Width::Eight,
                    timing: Timing::Hs200,
                    hz: RATE,
                };
                assert_eq!(phy.activate(setting), Err(Error::NotReady));
                phy.prepare().unwrap();
                let fail_once = || {
                    let bank = if reg == car::SDMMC4_SOURCE {
                        &*port.car
                    } else {
                        &*port.io
                    };
                    bank.drop_next.set(Some(reg));
                };
                if restoring {
                    assert_eq!(phy.activate(setting), Ok(RATE));
                    fail_once();
                    assert_eq!(phy.restore(), Err(Error::Controller));
                } else {
                    fail_once();
                    assert_eq!(phy.activate(setting), Err(Error::Controller));
                }
                assert!(port.saved.get().is_some());
                assert_eq!(phy.restore(), Ok(()));
                assert!(port.saved.get().is_none());
                assert_eq!(port.car.read(car::SDMMC4_SOURCE), car::SDMMC_PLLP_51MHZ);
                assert_eq!(port.read(VENDOR_CLOCK), EBT_CLOCK);
                assert_eq!(port.read(VENDOR_MISC), 0);
            }
        }
    }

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
