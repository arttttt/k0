//! SDMMC4 pad compensation. K1 TRM 29.7.1.6 and 29.8.2.15–18.
use crate::drivers::{Registers, Timer, mmc::Error};
use core::cell::Cell;

pub(super) const PAD_CONTROL: usize = 0x1e0;
pub(super) const AUTO_CAL_CONFIG: usize = 0x1e4;
pub(super) const AUTO_CAL_INTERVAL: usize = 0x1e8;
pub(super) const AUTO_CAL_STATUS: usize = 0x1ec;
const POWER: u32 = 1 << 31;
const VREF: u32 = 0xf;
pub(super) const VREF_DEFAULT: u32 = 7;
const START: u32 = 1 << 31;
const OVERRIDE: u32 = 1 << 30;
pub(super) const CAL_ENABLE: u32 = 1 << 29;
const SLEW_OVERRIDE: u32 = 1 << 28;
const ACTIVE: u32 = 1 << 31;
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

#[derive(Default)]
pub(super) struct Pads {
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
    pub(super) fn available(&self, io: &impl Registers, profile: Calibration) -> bool {
        let control = io.read(PAD_CONTROL);
        let config = io.read(AUTO_CAL_CONFIG);
        let status = io.read(AUTO_CAL_STATUS);
        if self.failed.get()
            || control == u32::MAX
            || config & (START | OVERRIDE | SLEW_OVERRIDE) != 0
            || io.read(AUTO_CAL_INTERVAL) != 0
            || status & ACTIVE != 0
        {
            return false;
        }
        // Never overwrite another owner's live calibration. Its generated
        // codes are read-only and cannot be restored from a snapshot.
        config & CAL_ENABLE == 0
            || (config & OFFSETS == profile.0
                && control & VREF == VREF_DEFAULT
                && valid_codes(status))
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
        if old.config & CAL_ENABLE != 0 {
            return Ok(());
        }
        self.saved.set(Some(old));
        self.failed.set(true);
        // R24.1 tegra_sdhci_do_calibration: SDCLK off, internal clock on.
        let powered = (old.control & !VREF) | VREF_DEFAULT | POWER;
        io.write(PAD_CONTROL, powered);
        if io.read(PAD_CONTROL) != powered || !timer.delay(1) {
            return Err(Error::Controller);
        }
        let before = io.read(AUTO_CAL_STATUS);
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
            busy |= status & ACTIVE != 0;
            if (busy || before != status)
                && valid_codes(status)
                && io.read(AUTO_CAL_CONFIG) == config
            {
                let ready = powered & !POWER;
                io.write(PAD_CONTROL, ready);
                if io.read(PAD_CONTROL) != ready {
                    return Err(Error::Controller);
                }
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
        self.saved.set(None);
        Ok(())
    }
}
