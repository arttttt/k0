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
    fn prepare(&self) -> Result<(), (Error, Rejection)> {
        Ok(())
    }
    /// Return the resulting SDHCI input rate, in Hz.
    fn activate(&self, _setting: Setting) -> Result<u32, Error> {
        Err(Error::NotReady)
    }
    /// Optional board-specific hold after signaling changes.
    fn settle(&self) -> Result<(), Error> {
        Ok(())
    }
    fn tune(&self, _host: &mut impl Tuning) -> Result<(), Error> {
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

/// SDHCI reports the completion of a command separately from the end of
/// tuning. An automatic controller can request several blocks per start.
pub struct Sample {
    pub block_ready: bool,
    pub executing: bool,
    pub sampled: bool,
    pub command_error: bool,
}

pub trait Tuning {
    fn retime(&mut self, adjust: impl FnOnce() -> Result<(), Error>) -> Result<(), Error>;
    fn begin(&mut self) -> Result<(), Error>;
    /// Use a positive deadline shorter than one Timer::wait window.
    /// No IRQ by that deadline yields a sample without a ready block.
    /// An expired session or a stalled timer aborts the operation.
    fn issue(&mut self, timeout_us: u32) -> Result<Sample, Error>;
    fn reset(&mut self) -> Result<(), Error>;
}

pub struct Fixed;
impl Phy for Fixed {}

const UHS_MODE: u16 = 7;
const SDR104: u16 = 3;
const DDR50: u16 = 4;
const SIGNAL_18: u16 = 1 << 3;
pub(super) const EXECUTE: u16 = 1 << 6;
pub(super) const SAMPLED: u16 = 1 << 7;
const TUNING: u16 = EXECUTE | SAMPLED;
const CMD21: u32 = 21;
const SHORT_CRC: u32 = 0x0a;
const COMMAND_ERRORS: u32 = 0xf << 16;
pub(super) const DATA_CRC: u32 = 1 << 21;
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
        if let Err((error, reason)) = self.io.phy().prepare() {
            self.status.rejected.get_or_insert((setting.timing, reason));
            return Err(error);
        }
        self.gate()?;
        let source = self.io.phy().activate(setting)?;
        self.set_mode((self.timing & !super::UHS_TUNING_PRESET) | SIGNAL_18 | mode)?;
        self.io.phy().settle()?;
        self.source = source;
        let target = self.physical_clock(setting.hz)?;
        if target.hz != setting.hz {
            return Err(Error::NotReady);
        }
        // Verify the HS200 switch at SDR speed before raising the rate.
        let clock = if setting.timing == Timing::Hs200 {
            self.physical_clock(setting.hz.min(emmc::HS_SDR.max_hz))?
        } else {
            target
        };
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
        let result = io.phy().tune(&mut Commands {
            session: self,
            idle: false,
            bytes,
        });
        io.write(super::IRQ, u32::MAX);
        io.write(super::ENABLE, super::PIO_EVENTS);
        result
    }
}

struct Commands<'s, 'io, R: Port, T: Timer> {
    session: &'s mut Session<'io, R, T>,
    idle: bool,
    bytes: u32,
}

impl<R: Port, T: Timer> Commands<'_, '_, R, T> {
    // Retime, begin and issue can share the pre-command idle check.
    // Every command consumes it, including intermediate automatic steps.
    fn ensure_idle(&mut self) -> Result<(), Error> {
        if !self.idle {
            self.session.check_deadline()?;
            self.session.wait(super::PRESENT, super::INHIBIT, 0)?;
            self.idle = true;
        }
        Ok(())
    }
}

impl<R: Port, T: Timer> Tuning for Commands<'_, '_, R, T> {
    fn retime(&mut self, adjust: impl FnOnce() -> Result<(), Error>) -> Result<(), Error> {
        self.ensure_idle()?;
        let host = &self.session;
        let hz = host.status.setting.ok_or(Error::NotReady)?.hz;
        host.gate()?;
        adjust()?;
        host.program_clock(host.physical_clock(hz)?, false)
    }

    fn begin(&mut self) -> Result<(), Error> {
        self.ensure_idle()?;
        let host = &self.session;
        let mode = host.host_mode() & !TUNING;
        if mode & (SIGNAL_18 | UHS_MODE) != (SIGNAL_18 | SDR104) {
            return Err(Error::Controller);
        }
        host.set_mode(mode)?;
        host.set_mode(mode | EXECUTE)?;
        host.io
            .write(super::ENABLE, super::BUFFER_READY | super::STANDARD_ERRORS);
        Ok(())
    }

    // The host consumes the pattern internally. No FIFO read follows.
    fn issue(&mut self, timeout_us: u32) -> Result<Sample, Error> {
        if !(1..crate::drivers::WAIT_WINDOW_US).contains(&timeout_us) {
            return Err(Error::NotReady);
        }
        self.ensure_idle()?;
        self.idle = false;
        let host = &mut self.session;
        host.io.write(super::IRQ, u32::MAX);
        host.io.write(super::BLOCK, self.bytes);
        host.io.write(super::ARG, 0);
        host.status.command = CMD21;
        host.io.write(
            super::COMMAND,
            (CMD21 << 24) | (SHORT_CRC << 16) | super::DATA_PRESENT | super::READ_DIRECTION,
        );
        let start = host.timer.now();
        let event = || host.io.read(super::IRQ) & (super::ERRORS | super::BUFFER_READY) != 0;
        if !host
            .timer
            .wait(|| event() || host.timer.now().wrapping_sub(start) >= timeout_us)
        {
            return Err(Error::Timeout);
        }
        let irq = host.io.read(super::IRQ);
        host.status.irq = irq;
        host.io.write(super::IRQ, irq);
        let result = host.host_mode() & TUNING;
        if irq
            & super::ERRORS
            & !(ERROR_SUMMARY | COMMAND_ERRORS | DATA_CRC | DATA_END_BIT | DATA_TIMEOUT)
            != 0
        {
            return Err(Error::Controller);
        }
        let block_ready = irq & super::ERRORS == 0 && irq & super::BUFFER_READY != 0;
        if block_ready && result == SAMPLED {
            host.wait(super::PRESENT, super::INHIBIT, 0)?;
        }
        Ok(Sample {
            block_ready,
            executing: result & EXECUTE != 0,
            sampled: result & SAMPLED != 0,
            command_error: irq & COMMAND_ERRORS != 0,
        })
    }

    fn reset(&mut self) -> Result<(), Error> {
        let host = &self.session;
        self.idle = false;
        host.reset_lines()?;
        host.io.write(super::IRQ, u32::MAX);
        host.set_mode(host.host_mode() & !TUNING)
    }
}
