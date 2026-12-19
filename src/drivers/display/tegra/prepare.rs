//! Prepare a pair of freshly reset Tegra124 DSI hosts for LP writes.
//! Register numbers below are word offsets.
use super::{
    calibration,
    command::{self, Commands, Link},
};
use crate::drivers::{Registers, Timer};

const HOST_SETTLE_US: u32 = 5_000;
const POWER: usize = 0x0b;
const HOST: usize = 0x0f;
// DSI_HOST_DSI_CONTROL on T124 resets to RAW, CS and ECC enabled.
const HOST_RESET: u32 = 0x43;
const CONTROL: usize = 0x10;
const TRIGGER: usize = 0x13;
const STATUS: usize = 0x15;
const PHY_TIMING: usize = 0x3c;
const TIMEOUT: usize = 0x44;
const TALLY: usize = 0x46;
const GANGED: usize = 0x53;
const CRC_RESET: u32 = 1 << 20;
const LP_WRITE: u32 = (2 << 12) | 3;
const IDLE: u32 = 1 << 10;

/// Clock rates for one data lane and the panel reset timeout.
#[derive(Clone, Copy, Debug)]
pub struct TimingConfig {
    /// Nominal payload rate per lane, before PLL rounding.
    pub bytes_per_second: u32,
    /// Achieved line rate per lane, at least 8 × bytes_per_second.
    /// The caller must validate the clock rates against the actual hardware.
    pub bits_per_second: u32,
    /// Frame timeout must fit 1..=65535 units of 512 byte clocks.
    pub refresh_hz: u32,
    /// Nonzero raw TIMEOUT_1.PR. Linux and the vendor tree disagree
    /// on its derivation. Validate the board value before use.
    pub reset_timeout_ticks: u16,
}

#[derive(Clone, Copy)]
pub struct Timing {
    phy: [u32; 4],
    timeouts: [u32; 2],
}

impl Timing {
    /// Match the integer timing model in Linux drm/tegra/{mipi-phy,dsi}.c.
    /// Use the nominal byte rate and the achieved line rate after PLL rounding.
    /// The rounded bit period must be 1 or 2 ns for CLKPRE to fit.
    pub fn new(config: TimingConfig) -> Option<Self> {
        let TimingConfig {
            bytes_per_second,
            bits_per_second,
            refresh_hz,
            reset_timeout_ticks: reset_ticks,
        } = config;
        if bytes_per_second == 0
            || bits_per_second < bytes_per_second.checked_mul(8)?
            || reset_ticks == 0
        {
            return None;
        }
        let htx = bytes_per_second.checked_div(refresh_hz)? / 512;
        if !(1..=0xffff).contains(&htx) {
            return None;
        }
        let ui = (1_000_000_000 + bits_per_second / 2) / bits_per_second;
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
    write(TIMEOUT, &timing.timeouts)?;
    io.write(4 * TALLY, 0);
    if io.read(4 * TALLY) & 0x00ff_ffff != 0 {
        return Err(Error::Timing(link));
    }
    write(PHY_TIMING, &timing.phy)
}

fn enable(io: &impl Registers, link: Link, timer: &impl Timer) -> Result<(), Error> {
    stopped(io, link)?;
    io.write(4 * POWER, 1);
    if !timer.delay(HOST_SETTLE_US) {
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
