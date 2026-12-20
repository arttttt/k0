//! Optional platform clock, signaling and sampling controls.
//! The SDHCI session gates SDCLK before changing platform registers.
use super::{Error, Port, Session, Timer, bus, emmc};
use emmc::{FastBus, Rejection, Setting, Timing, Width};

pub trait Phy {
    fn vcc(&self) -> Option<emmc::Supply> {
        None
    }
    /// Return the actual card rate without changing the clock tree.
    fn bus(&self, _timing: Timing, _ceiling: u32) -> Result<FastBus, Rejection> {
        Err(Rejection::Host)
    }
    /// Prepare signaling with SDCLK gated and the internal clock stable.
    fn prepare(&self) -> Result<(), Error> {
        Ok(())
    }
    /// Return the resulting SDHCI input rate, in Hz.
    fn activate(&self, _setting: Setting) -> Result<u32, Error> {
        Err(Error::NotReady)
    }
    fn tune(&self, _sample: impl FnMut(u8) -> Result<bool, Error>) -> Result<(), Error> {
        Err(Error::NotReady)
    }
    fn tap(&self, _tap: u8) -> Result<(), Error> {
        Err(Error::NotReady)
    }
    /// A running calibration must retain its internal clock.
    fn busy(&self) -> bool {
        false
    }
    fn restore(&self) -> Result<(), Error> {
        Ok(())
    }
}

pub struct Fixed;
impl Phy for Fixed {}

const UHS_MODE: u16 = 7;
const SDR104: u16 = 3;
const DDR50: u16 = 4;
const SIGNAL_18: u16 = 1 << 3;
const EXECUTE: u16 = 1 << 6;
const SAMPLED: u16 = 1 << 7;
const TUNING: u16 = EXECUTE | SAMPLED;
const CMD21: u32 = 21;
const SHORT_CRC: u32 = 0x0a;
const TUNING_TIMEOUT_US: u32 = 5_000;
// R24.1 sdhci_tegra_issue_tuning_cmd() leaves SDCLK running while the
// tuning block drains, even when the command response was corrupted.
const TUNING_DRAIN_US: u32 = 1_000;
const COMMAND_ERRORS: u32 = 0xf << 16;
const DATA_CRC: u32 = 1 << 21;
const DATA_END_BIT: u32 = 1 << 22;
const DATA_TIMEOUT: u32 = 1 << 20;
const ERROR_SUMMARY: u32 = 1 << 15;

impl<R: Port, T: Timer> Session<'_, R, T> {
    fn host_mode(&self) -> u16 {
        (self.io.read(super::HOST_CONTROL_2_WORD) >> 16) as u16
    }

    pub(super) fn set_mode(&self, mode: u16) -> Result<(), Error> {
        self.io.write16(super::TIMING, mode);
        if self.host_mode() != mode {
            return Err(Error::Controller);
        }
        Ok(())
    }

    pub(super) fn activate(&mut self, setting: Setting) -> Result<(), Error> {
        let mode = match setting.timing {
            Timing::Hs200 => SDR104,
            Timing::Ddr52 => DDR50,
            _ => return Err(Error::NotReady),
        };
        self.wait(super::PRESENT, super::INHIBIT, 0)?;
        let clock = self.io.read(super::CLOCK) as u16;
        self.io.write16(super::CLOCK, bus::idle_clock(clock));
        self.wait(super::CLOCK, super::CLOCK_ENABLES, super::INTERNAL_STABLE)?;
        self.advanced = true;
        if let Err(error) = self.io.phy().prepare() {
            self.status
                .rejected
                .get_or_insert((setting.timing, Rejection::Calibration));
            return Err(error);
        }
        self.gate()?;
        let source = self.io.phy().activate(setting)?;
        self.set_mode((self.timing & !super::UHS_TUNING_PRESET) | SIGNAL_18 | mode)?;
        self.delay_us(5)?;
        self.source = source;
        // Switch status first at a divided clock for HS200. DDR requires /2.
        let rate = if setting.timing == Timing::Hs200 {
            emmc::HS_SDR.max_hz
        } else {
            setting.hz
        };
        let clock = self.physical_clock(rate)?;
        if setting.timing == Timing::Ddr52
            && source != setting.hz.checked_mul(2).ok_or(Error::NotReady)?
        {
            return Err(Error::NotReady);
        }
        self.program_clock(clock, false)
    }

    pub(super) fn restore_phy(&mut self) -> Result<(), Error> {
        if self.advanced {
            if self.io.phy().busy() {
                return Err(Error::Controller);
            }
            self.gate()?;
            self.io.phy().restore()?;
            self.set_mode(self.timing & !super::UHS_TUNING_PRESET)?;
            self.source = self.slot.source_hz;
            self.advanced = false;
            self.hs200_timeout = None;
        }
        Ok(())
    }

    pub(super) fn physical_clock(&self, ceiling: u32) -> Result<bus::Clock, Error> {
        let slot = super::Slot {
            source_hz: self.source,
            max_hz: ceiling,
            ..self.slot
        };
        slot.clock(ceiling).ok_or(Error::NotReady)
    }

    fn delay_us(&self, us: u32) -> Result<(), Error> {
        self.timer.delay(us).then_some(()).ok_or(Error::Timeout)
    }

    pub(super) fn gate(&self) -> Result<(), Error> {
        self.io.write16(super::CLOCK, 0);
        self.wait(super::CLOCK, bus::CARD as u32, 0)
    }

    pub(super) fn tune_hs200(&mut self, width: Width) -> Result<(), Error> {
        let bytes = match width {
            Width::Eight => 128,
            Width::Four => 64,
            Width::One => return Err(Error::NotReady),
        };
        let io = self.io;
        let result = io.phy().tune(|tap| self.sample(tap, bytes));
        io.write(super::IRQ, u32::MAX);
        io.write(super::ENABLE, super::PIO_EVENTS);
        result
    }

    // SDHCI consumes the pattern internally. A tuning command is completed
    // by Buffer Read Ready, not a 512-byte FIFO read or Transfer Complete.
    fn sample(&mut self, tap: u8, bytes: u32) -> Result<bool, Error> {
        self.check_deadline()?;
        self.wait(super::PRESENT, super::INHIBIT, 0)?;
        let mode = self.host_mode() & !TUNING;
        if mode & (SIGNAL_18 | UHS_MODE) != (SIGNAL_18 | SDR104) {
            return Err(Error::Controller);
        }
        self.gate()?;
        self.io.phy().tap(tap)?;
        self.program_clock(self.physical_clock(self.source)?, false)?;
        self.set_mode(mode)?;
        self.set_mode(mode | EXECUTE)?;
        self.io
            .write(super::ENABLE, super::BUFFER_READY | super::STANDARD_ERRORS);
        self.io.write(super::IRQ, u32::MAX);
        self.io.write(super::BLOCK, bytes);
        self.io.write(super::ARG, 0);
        self.status.command = CMD21;
        self.io.write(
            super::COMMAND,
            (CMD21 << 24) | (SHORT_CRC << 16) | super::DATA_PRESENT | super::READ_DIRECTION,
        );
        let start = self.timer.now();
        let event = || self.io.read(super::IRQ) & (super::ERRORS | super::BUFFER_READY) != 0;
        if !self
            .timer
            .wait(|| event() || self.timer.now().wrapping_sub(start) >= TUNING_TIMEOUT_US)
        {
            return Err(Error::Timeout);
        }
        let irq = self.io.read(super::IRQ);
        self.status.irq = irq;
        self.io.write(super::IRQ, irq);
        let result = self.host_mode() & TUNING;
        if irq & super::ERRORS == 0 && irq & super::BUFFER_READY != 0 && result == SAMPLED {
            self.wait(super::PRESENT, super::INHIBIT, 0)?;
            return Ok(true);
        }
        if irq
            & super::ERRORS
            & !(ERROR_SUMMARY | COMMAND_ERRORS | DATA_CRC | DATA_END_BIT | DATA_TIMEOUT)
            != 0
        {
            return Err(Error::Controller);
        }
        if irq & COMMAND_ERRORS != 0 {
            self.delay_us(TUNING_DRAIN_US)?;
        }
        self.reset_lines()?;
        self.io.write(super::IRQ, u32::MAX);
        self.set_mode(mode)?;
        Ok(false)
    }
}
