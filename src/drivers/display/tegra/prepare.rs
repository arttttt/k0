//! Prepare a pair of freshly reset Tegra124 DSI hosts for LP writes.
//! Register numbers below are word offsets.
use super::{
    calibration,
    command::{self, Commands, Link},
};
use crate::drivers::{Registers, Timer};

const POWER: usize = 0x0b;
const HOST: usize = 0x0f;
// DSI_HOST_DSI_CONTROL on T124 resets to RAW, CS and ECC enabled.
const HOST_RESET: u32 = 0x43;
const CONTROL: usize = 0x10;
const TRIGGER: usize = 0x13;
const STATUS: usize = 0x15;
const TALLY: usize = 0x46;
const GANGED: usize = 0x53;
const CRC_RESET: u32 = 1 << 20;
const LP_WRITE: u32 = (2 << 12) | 3;
const IDLE: u32 = 1 << 10;

#[derive(Clone, Copy)]
pub struct Timing {
    phy: [u32; 4],
    timeouts: [u32; 2],
}

impl Timing {
    /// Match the integer timing model in Linux drm/tegra/{mipi-phy,dsi}.c.
    /// `byte_hz` is the mode's nominal bytes/s on one lane. `lane_hz` is
    /// the actual bits/s per lane after PLL rounding, at least 8 * byte_hz.
    /// The rounded bit period must be 1 or 2 ns for CLKPRE to fit.
    /// `refresh_hz` sets a frame timeout in 512-byte-clock units (1..65535).
    /// `reset_ticks` is the board's nonzero raw 16-bit TIMEOUT_1.PR field.
    /// Linux and the vendor tree disagree on its derivation. The caller
    /// must validate it and the clock rates against the actual hardware.
    pub fn new(byte_hz: u32, lane_hz: u32, refresh_hz: u32, reset_ticks: u16) -> Option<Self> {
        if byte_hz == 0 || lane_hz < byte_hz.checked_mul(8)? || reset_ticks == 0 {
            return None;
        }
        let htx = byte_hz.checked_div(refresh_hz)? / 512;
        if !(1..=0xffff).contains(&htx) {
            return None;
        }
        let ui = (1_000_000_000 + lane_hz / 2) / lane_hz;
        if !(1..=2).contains(&ui) {
            return None;
        }
        let byte_ns = ui * 8;
        let field = |ns: u32, offset: u32| {
            let cycles = (ns + byte_ns / 2) / byte_ns;
            u8::try_from(cycles.checked_sub(offset)?).ok()
        };
        // The hardware adds a field-specific number of byte clocks.
        let data = u32::from_be_bytes([
            field(120, 1)?,
            field((32 * ui).max(60 + 16 * ui), 0)?,
            field(145 + 5 * ui, 3)?,
            field(65 + 5 * ui, 1)?,
        ]);
        let clock = u32::from_be_bytes([
            field(80, 1)?,
            field(70 + 52 * ui, 1)?,
            field(260, 1)?,
            field(60, 1)?,
        ]);
        let wake = u32::from_be_bytes([0, field(65, 1)?, field(8, 1)?, 0xff]);
        let bta = u32::from_be_bytes([0, field(300, 1)?, field(120, 1)?, field(240, 1)?]);
        Some(Self {
            phy: [data, clock, wake, bta],
            timeouts: [0x2000_0000 | htx, (u32::from(reset_ticks) << 16) | 0x2000],
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Calibration(calibration::Error),
    Active(Link),
    Timing(Link),
    Power(Link),
    Settle(Link),
    Control(Link),
    Idle(Link),
    Command(command::Error),
}

fn stopped(io: &impl Registers, link: Link) -> Result<(), Error> {
    if !matches!(io.read(4 * HOST), 0 | HOST_RESET) {
        return Err(Error::Active(link));
    }
    for reg in [POWER, CONTROL, TRIGGER, GANGED] {
        if io.read(4 * reg) != 0 {
            return Err(Error::Active(link));
        }
    }
    Ok(())
}

fn program(io: &impl Registers, link: Link, timing: Timing) -> Result<(), Error> {
    stopped(io, link)?;
    let write = |first: usize, words: &[u32]| {
        for (i, &value) in words.iter().enumerate() {
            let offset = 4 * (first + i);
            io.write(offset, value);
            if io.read(offset) != value {
                return Err(Error::Timing(link));
            }
        }
        Ok(())
    };
    write(0x44, &timing.timeouts)?;
    io.write(4 * TALLY, 0);
    if io.read(4 * TALLY) & 0x00ff_ffff != 0 {
        return Err(Error::Timing(link));
    }
    write(0x3c, &timing.phy)
}

fn enable(io: &impl Registers, link: Link, timer: &impl Timer) -> Result<(), Error> {
    stopped(io, link)?;
    io.write(4 * POWER, 1);
    if !timer.delay(5000) {
        return Err(Error::Settle(link));
    }
    if io.read(4 * POWER) != 1 {
        return Err(Error::Power(link));
    }
    if !matches!(io.read(4 * HOST), 0 | HOST_RESET)
        || [CONTROL, TRIGGER, GANGED]
            .iter()
            .any(|&reg| io.read(4 * reg) != 0)
    {
        return Err(Error::Active(link));
    }
    // VC0, one LP lane, host FIFO and hardware ECC. No video or BTA.
    io.write(4 * HOST, CRC_RESET | LP_WRITE);
    if io.read(4 * HOST) & !CRC_RESET != LP_WRITE {
        return Err(Error::Control(link));
    }
    io.write(4 * CONTROL, 1);
    if io.read(4 * CONTROL) != 1 {
        return Err(Error::Control(link));
    }
    if !timer.wait(|| io.read(4 * STATUS) & IDLE != 0)
        || io.read(4 * STATUS) & 0x31f != 0
        || io.read(4 * TRIGGER) != 0
        || io.read(4 * TALLY) & 0x00ff_ffff != 0
    {
        return Err(Error::Idle(link));
    }
    Ok(())
}

/// The owner must establish the power, mux, clocks, stopped DC and CSI
/// exclusion required by [calibration]. Both hosts must be freshly reset.
/// A failure may leave pads or a host powered. Keep the clocks and analog
/// supply until the owner has quiesced both hosts and MIPI_CAL. Dropping
/// the command session does not disable either host.
pub fn commands<'a, A: Registers, B: Registers, T: Timer>(
    mipi: &'a mut impl Registers,
    a: &'a mut A,
    b: &'a mut B,
    timer: &'a T,
    timing: Timing,
) -> Result<Commands<'a, A, B, T>, Error> {
    stopped(a, Link::A)?;
    stopped(b, Link::B)?;
    calibration::calibrate(mipi, a, b, timer).map_err(Error::Calibration)?;
    program(a, Link::A, timing)?;
    program(b, Link::B, timing)?;
    enable(a, Link::A, timer)?;
    enable(b, Link::B, timer)?;
    Commands::new(a, b, timer).map_err(Error::Command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    fn timing() -> Timing {
        // SmokeMainline's nominal 60 Hz mode and the R24.1 PR_TO default.
        Timing::new(80_559_000, 645_000_000, 60, 0x2000).unwrap()
    }

    #[derive(Default)]
    struct Clock {
        ticks: Cell<u32>,
        settled: Cell<u32>,
    }

    impl Timer for Clock {
        fn now(&self) -> u32 {
            self.ticks.set(self.ticks.get() + 100);
            self.ticks.get()
        }

        fn delay(&self, us: u32) -> bool {
            match us {
                75 => {}
                5000 => self.settled.set(self.settled.get() + 1),
                _ => panic!("unexpected delay"),
            }
            true
        }
    }

    struct Bank<const CAL: bool> {
        regs: [Cell<u32>; 0x54],
        writes: Cell<u32>,
        drop_write: Option<usize>,
        busy: bool,
    }

    type Host = Bank<false>;
    type Mipi = Bank<true>;

    impl<const CAL: bool> Default for Bank<CAL> {
        fn default() -> Self {
            Self {
                regs: [const { Cell::new(0) }; 0x54],
                writes: Cell::new(0),
                drop_write: None,
                busy: false,
            }
        }
    }

    impl<const CAL: bool> Registers for Bank<CAL> {
        fn read(&self, offset: usize) -> u32 {
            let reg = offset / 4;
            if !CAL && reg == 0x13 {
                return self.regs[reg].replace(0);
            }
            self.regs[reg].get()
        }

        fn write(&self, offset: usize, value: u32) {
            let reg = offset / 4;
            self.writes.set(self.writes.get() + 1);
            if Some(reg) == self.drop_write {
                return;
            }
            match (CAL, reg) {
                (true, 0) if value & 1 != 0 => self.regs[2].set(1 << 16),
                (true, 2) => self.regs[2].set(self.regs[2].get() & !value),
                (false, 0x10) => {
                    assert_eq!(self.regs[0x0b].get(), 1);
                    assert_eq!(self.regs[0x0f].get(), 0x10_2003);
                    self.regs[reg].set(value);
                    if !self.busy {
                        self.regs[0x15].set(0x400);
                    }
                }
                _ => self.regs[reg].set(value),
            }
        }
    }

    #[test]
    fn both_calibrated_hosts_can_send_a_command() {
        let (mut m, mut a, mut b) = (Mipi::default(), Host::default(), Host::default());
        let clock = Clock::default();
        a.regs[HOST].set(0x43);
        b.regs[HOST].set(0x43);
        let mut pair = commands(&mut m, &mut a, &mut b, &clock, timing()).unwrap();
        pair.write(0x11, None).unwrap();
        assert_eq!(clock.settled.get(), 2);
        for io in [a, b] {
            assert_eq!(io.read(0xf0), 0x0706_0704);
            assert_eq!(io.read(0xf4), 0x040a_0f03);
            assert_eq!(io.read(0xf8), 0x0003_00ff);
            assert_eq!(io.read(0xfc), 0x0012_070e);
            assert_eq!(io.read(0x110), 0x2000_0a3e);
            assert_eq!(io.read(0x114), 0x2000_2000);
            assert_eq!(io.read(0x28), 0x1105);
        }
    }

    #[test]
    fn invalid_timing_is_rejected_before_hardware_access() {
        for (byte, lane, hz, reset) in [
            (0, 0, 60, 1),
            (u32::MAX, u32::MAX, 60, 1),
            (80_559_000, 644_000_000, 60, 1),
            (80_559_000, 645_000_000, 0, 1),
            (80_559_000, 645_000_000, 1, 1),
            (80_559_000, 645_000_000, 60, 0),
            (30_000_000, 240_000_000, 60, 1),
        ] {
            assert!(Timing::new(byte, lane, hz, reset).is_none());
        }
    }

    #[test]
    fn active_second_host_prevents_even_calibration() {
        let (mut m, mut a, mut b) = (Mipi::default(), Host::default(), Host::default());
        b.regs[0x10].set(0x3032);
        let err = commands(&mut m, &mut a, &mut b, &Clock::default(), timing()).err();
        assert_eq!(err, Some(Error::Active(Link::B)));
        assert_eq!(m.writes.get() + a.writes.get() + b.writes.get(), 0);
    }

    #[test]
    fn partial_failures_never_publish_the_pair_or_send_packets() {
        for (reg, expected) in [
            (Some(0x3e), Error::Timing(Link::B)),
            (Some(0x0b), Error::Power(Link::B)),
            (Some(0x0f), Error::Control(Link::B)),
            (Some(0x10), Error::Control(Link::B)),
            (None, Error::Idle(Link::B)),
        ] {
            let (mut m, mut a) = (Mipi::default(), Host::default());
            let mut b = Host {
                drop_write: reg,
                busy: reg.is_none(),
                ..Host::default()
            };
            let err = commands(&mut m, &mut a, &mut b, &Clock::default(), timing()).err();
            assert_eq!(err, Some(expected));
            if reg == Some(0x3e) {
                assert_eq!(a.read(0x2c), 0);
            }
            assert_eq!(a.read(0x28) | b.read(0x28), 0);
        }
    }
}
