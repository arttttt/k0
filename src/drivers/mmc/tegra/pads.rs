//! Tegra pad compensation. K1 TRM 29.7.1.6 and 29.8.2.15–18.
use crate::drivers::{Registers, Timer, mmc::Error};
use core::cell::Cell;

pub(super) const PAD_CONTROL: usize = 0x1e0;
pub(super) const AUTO_CAL_CONFIG: usize = 0x1e4;
pub(super) const AUTO_CAL_INTERVAL: usize = 0x1e8;
pub(super) const AUTO_CAL_STATUS: usize = 0x1ec;
// Bit 31 requests pad power for calibration. TRM 29.8.2.15 names
// different physical signals per instance with the same enable polarity.
const POWER: u32 = 1 << 31;
const VREF: u32 = 0xf;
pub(super) const VREF_DEFAULT: u32 = 7;
pub(super) const START: u32 = 1 << 31;
const OVERRIDE: u32 = 1 << 30;
pub(super) const CAL_ENABLE: u32 = 1 << 29;
const SLEW_OVERRIDE: u32 = 1 << 28;
pub(super) const ACTIVE: u32 = 1 << 31;
const STEP: u32 = 7 << 16;
const STEP_1_US: u32 = 1 << 16;
const OFFSETS: u32 = 0x7f7f;
const TIMEOUT_US: u32 = 10_000;
const POLL_LIMIT: usize = 100_000;

#[derive(Clone, Copy)]
pub struct Calibration(u32);

impl Calibration {
    pub fn new(offsets: u32) -> Option<Self> {
        (offsets & !OFFSETS == 0).then_some(Self(offsets))
    }
}

#[derive(Clone, Copy)]
struct Snapshot {
    control: u32,
    config: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Power,
    Start,
    Busy,
    Codes,
    Readback,
    Ready,
}

#[derive(Clone, Copy)]
pub struct CalibrationSample {
    pub stage: Stage,
    pub control: u32,
    pub config: u32,
    pub status: u32,
    pub elapsed_us: u32,
}

#[derive(Default)]
pub(super) struct Pads {
    sample: Cell<Option<CalibrationSample>>,
    saved: Cell<Option<Snapshot>>,
    failed: Cell<bool>,
}

fn valid_codes(status: u32) -> bool {
    const CODE: u8 = 0x7f;
    status & ACTIVE == 0
        && status
            .to_le_bytes()
            .iter()
            .all(|field| !matches!(field & CODE, 0 | CODE))
}

impl Pads {
    pub(super) fn sample(&self) -> Option<CalibrationSample> {
        self.sample.get()
    }

    pub(super) fn busy(&self, io: &impl Registers) -> bool {
        self.saved.get().is_some() && io.read(AUTO_CAL_STATUS) & ACTIVE != 0
    }

    pub(super) fn ready(&self, io: &impl Registers) -> bool {
        self.saved.get().is_some()
            && !self.failed.get()
            && io.read(AUTO_CAL_CONFIG) & CAL_ENABLE != 0
            && valid_codes(io.read(AUTO_CAL_STATUS))
    }

    pub(super) fn available(&self, io: &impl Registers, profile: Calibration) -> bool {
        let control = io.read(PAD_CONTROL);
        let config = io.read(AUTO_CAL_CONFIG);
        let status = io.read(AUTO_CAL_STATUS);
        if self.failed.get()
            || control == u32::MAX
            || (self.saved.get().is_none() && config & START != 0)
            || config & (OVERRIDE | SLEW_OVERRIDE) != 0
            || io.read(AUTO_CAL_INTERVAL) != 0
            || status & ACTIVE != 0
        {
            return false;
        }
        // An enabled engine may be rerun under the same electrical
        // profile. Do not replace a different owner's settings.
        config & CAL_ENABLE == 0
            || (config & OFFSETS == profile.0 && control & VREF == VREF_DEFAULT)
    }

    pub(super) fn prepare(
        &self,
        io: &impl Registers,
        timer: &impl Timer,
        profile: Calibration,
    ) -> Result<(), Error> {
        if self.saved.get().is_some() || !self.available(io, profile) {
            return Err(Error::NotReady);
        }
        let old = Snapshot {
            control: io.read(PAD_CONTROL),
            config: io.read(AUTO_CAL_CONFIG),
        };
        let start = timer.now();
        let mut stage = Stage::Power;
        let result = self.run(io, timer, profile, old, &mut stage);
        self.sample.set(Some(CalibrationSample {
            stage,
            control: io.read(PAD_CONTROL),
            config: io.read(AUTO_CAL_CONFIG),
            status: io.read(AUTO_CAL_STATUS),
            elapsed_us: timer.now().wrapping_sub(start),
        }));
        result
    }

    fn run(
        &self,
        io: &impl Registers,
        timer: &impl Timer,
        profile: Calibration,
        old: Snapshot,
        stage: &mut Stage,
    ) -> Result<(), Error> {
        self.saved.set(Some(old));
        self.failed.set(true);
        // R24.1 tegra_sdhci_do_calibration: SDCLK off, internal clock on.
        let powered = (old.control & !VREF) | VREF_DEFAULT | POWER;
        io.write(PAD_CONTROL, powered);
        if io.read(PAD_CONTROL) != powered || !timer.delay(1) {
            return Err(Error::Controller);
        }
        *stage = Stage::Start;
        let config = (old.config & !(STEP | OFFSETS)) | STEP_1_US | CAL_ENABLE | profile.0;
        let start = timer.now();
        io.write(AUTO_CAL_CONFIG, config | START);
        let mut busy = false;
        for _ in 0..POLL_LIMIT {
            let status = io.read(AUTO_CAL_STATUS);
            if timer.now().wrapping_sub(start) >= TIMEOUT_US {
                break;
            }
            if status == u32::MAX {
                return Err(Error::Controller);
            }
            if status & ACTIVE != 0 {
                busy = true;
                *stage = Stage::Busy;
            } else if busy {
                // A code change alone can be an offset taking effect.
                // Require a complete ACTIVE pulse for this invocation.
                *stage = Stage::Codes;
                if !valid_codes(status) {
                    return Err(Error::Controller);
                }
                *stage = Stage::Readback;
                if io.read(AUTO_CAL_CONFIG) & !START != config {
                    return Err(Error::Controller);
                }
                let ready = powered & !POWER;
                io.write(PAD_CONTROL, ready);
                if io.read(PAD_CONTROL) != ready {
                    return Err(Error::Controller);
                }
                *stage = Stage::Ready;
                self.failed.set(false);
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }

    pub(super) fn restore(&self, io: &impl Registers) -> Result<(), Error> {
        let Some(old) = self.saved.get() else {
            return Ok(());
        };
        // Do not race an active engine, or re-enable the card clock on
        // unconfirmed pads. Retain the snapshot for final session cleanup.
        if io.read(AUTO_CAL_STATUS) & ACTIVE != 0 {
            return Err(Error::Controller);
        }
        io.write(AUTO_CAL_CONFIG, old.config);
        if io.read(AUTO_CAL_CONFIG) != old.config {
            return Err(Error::Controller);
        }
        io.write(PAD_CONTROL, old.control);
        if io.read(PAD_CONTROL) != old.control {
            return Err(Error::Controller);
        }
        // Generated codes cannot be written back. An enabled engine must
        // still be driving a verified result under the original profile.
        if old.config & CAL_ENABLE != 0
            && (self.failed.get() || !valid_codes(io.read(AUTO_CAL_STATUS)))
        {
            return Err(Error::Controller);
        }
        self.saved.set(None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OFFSETS_18V: u32 = 0x0202;
    const CODES: u32 = 0x1212_1010;
    const ORIGINAL: u32 = 0xa931_8007;

    #[derive(Default)]
    struct Bank {
        control: Cell<u32>,
        config: Cell<u32>,
        status: Cell<u32>,
        completion: Cell<u32>,
        pulse: Cell<bool>,
        pulse_on_invalid: Cell<bool>,
        lost: Cell<Option<usize>>,
        writes: Cell<u32>,
    }
    impl Registers for Bank {
        fn read(&self, reg: usize) -> u32 {
            match reg {
                PAD_CONTROL => self.control.get(),
                AUTO_CAL_CONFIG => self.config.get(),
                AUTO_CAL_STATUS if self.pulse.replace(false) => ACTIVE,
                AUTO_CAL_STATUS => self.status.get(),
                AUTO_CAL_INTERVAL => 0,
                _ => unreachable!(),
            }
        }
        fn write(&self, reg: usize, value: u32) {
            self.writes.set(self.writes.get() + 1);
            if self.lost.get() == Some(reg) {
                self.lost.set(None);
                return;
            }
            match reg {
                PAD_CONTROL => self.control.set(value),
                AUTO_CAL_CONFIG => {
                    self.config.set(value & !START);
                    if value & START != 0 {
                        self.pulse
                            .set(self.completion.get() == CODES || self.pulse_on_invalid.get());
                        self.status.set(self.completion.get());
                    }
                }
                _ => unreachable!(),
            }
        }
    }

    #[derive(Default)]
    struct Clock(Cell<u32>);
    impl Timer for Clock {
        fn now(&self) -> u32 {
            let time = self.0.get();
            self.0.set(time.wrapping_add(1));
            time
        }
    }

    #[test]
    fn reject_invalid_offsets_and_foreign_settings_without_writes() {
        assert!(Calibration::new(!OFFSETS).is_none());
        let profile = Calibration::new(OFFSETS_18V).unwrap();
        let io = Bank::default();
        io.control.set(ORIGINAL);
        io.status.set(CODES);
        let pads = Pads::default();
        for config in [CAL_ENABLE, START, OVERRIDE, SLEW_OVERRIDE] {
            io.config.set(config);
            assert!(pads.prepare(&io, &Clock::default(), profile).is_err());
        }
        assert_eq!(io.writes.get(), 0);
        io.config.set(CAL_ENABLE | OFFSETS_18V);
        io.completion.set(CODES);
        for _ in 0..2 {
            pads.prepare(&io, &Clock::default(), profile).unwrap();
            pads.restore(&io).unwrap();
            assert_eq!(io.config.get(), CAL_ENABLE | OFFSETS_18V);
        }
        assert!(io.writes.get() > 0);
    }

    #[test]
    fn invalid_result_cannot_restore_an_enabled_profile() {
        let io = Bank::default();
        io.control.set(ORIGINAL);
        io.config.set(CAL_ENABLE | OFFSETS_18V);
        io.pulse_on_invalid.set(true);
        let pads = Pads::default();
        let profile = Calibration::new(OFFSETS_18V).unwrap();
        assert_eq!(
            pads.prepare(&io, &Clock::default(), profile),
            Err(Error::Controller)
        );
        assert_eq!(pads.sample().unwrap().stage, Stage::Codes);
        assert_eq!(pads.restore(&io), Err(Error::Controller));
        assert_eq!(pads.restore(&io), Err(Error::Controller));
    }

    #[test]
    fn lost_comparator_power_write_never_starts_calibration() {
        let io = Bank::default();
        io.lost.set(Some(PAD_CONTROL));
        let pads = Pads::default();
        let profile = Calibration::new(OFFSETS_18V).unwrap();
        assert_eq!(
            pads.prepare(&io, &Clock::default(), profile),
            Err(Error::Controller)
        );
        assert_eq!(io.writes.get(), 1);
        assert_eq!(pads.sample().unwrap().stage, Stage::Power);
        pads.restore(&io).unwrap();
    }

    #[test]
    fn restore_retries_each_lost_write_and_keeps_generated_codes_read_only() {
        for reg in [PAD_CONTROL, AUTO_CAL_CONFIG] {
            let io = Bank::default();
            let pads = Pads::default();
            io.control.set(ORIGINAL);
            io.completion.set(CODES);
            pads.prepare(
                &io,
                &Clock::default(),
                Calibration::new(OFFSETS_18V).unwrap(),
            )
            .unwrap();
            assert_eq!(io.control.get(), ORIGINAL & !POWER);
            io.lost.set(Some(reg));
            assert_eq!(pads.restore(&io), Err(Error::Controller));
            pads.restore(&io).unwrap();
            assert_eq!(io.control.get(), ORIGINAL);
            assert_eq!(io.config.get(), 0);
            assert_eq!(io.status.get(), CODES);
        }
    }

    #[test]
    fn timeout_blocks_retry_and_never_races_a_busy_engine() {
        let profile = Calibration::new(OFFSETS_18V).unwrap();
        for status in [ACTIVE, CODES + 1, 0x7f7f_7f7f] {
            let io = Bank::default();
            let pads = Pads::default();
            let timer = Clock(Cell::new(u32::MAX - TIMEOUT_US / 2));
            io.status.set(CODES);
            io.completion.set(status);
            assert_eq!(pads.prepare(&io, &timer, profile), Err(Error::Timeout));
            if status == ACTIVE {
                let writes = io.writes.get();
                assert_eq!(pads.restore(&io), Err(Error::Controller));
                assert_eq!(io.writes.get(), writes);
                io.status.set(CODES);
            }
            pads.restore(&io).unwrap();
            assert!(!pads.available(&io, profile));
        }
    }
}
