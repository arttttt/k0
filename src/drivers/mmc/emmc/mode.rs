//! JESD84 EXT_CSD BUS_WIDTH and HS_TIMING in SDR operation.
use super::{Command, Error, Host};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Width {
    One,
    Four,
    Eight,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Timing {
    Legacy,
    HighSpeed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub timing: Timing,
    pub max_hz: u32,
    pub widths: [Width; 3],
}

const SDR_WIDTHS: [Width; 3] = [Width::Eight, Width::Four, Width::One];
pub const HS_SDR: Mode = Mode {
    timing: Timing::HighSpeed,
    max_hz: 52_000_000,
    widths: SDR_WIDTHS,
};
pub const LEGACY: Mode = Mode {
    timing: Timing::Legacy,
    max_hz: 26_000_000,
    widths: SDR_WIDTHS,
};

/// Physical limits after applying board wiring and controller capabilities.
#[derive(Clone, Copy)]
pub struct Limits {
    pub width: Width,
    pub max_hz: u32,
    pub high_speed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    pub width: Width,
    pub timing: Timing,
    pub hz: u32,
}

pub trait EmmcHost: Host {
    fn limits(&self) -> Limits;
    /// Return a realizable clock at or below the requested ceiling without I/O.
    fn rate(&self, ceiling: u32) -> Option<u32>;
    fn width(&mut self, width: Width) -> Result<(), Error>;
    fn clock(&mut self, setting: Setting) -> Result<(), Error>;
    /// Restore the identification clock and one data line before a new CMD0.
    fn restart(&mut self) -> Result<(), Error>;
    fn identification_bus(&mut self) -> Result<(), Error> {
        self.restart()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    Width(Width),
    HighSpeed,
}

impl Switch {
    // Limit CMD6 to volatile bus settings. No partition or persistent changes.
    pub(crate) fn argument(self) -> u32 {
        const WRITE_BYTE: u32 = 3 << 24;
        const BUS_WIDTH: u32 = 183;
        const HS_TIMING: u32 = 185;
        let (index, value) = match self {
            Self::Width(width) => (
                BUS_WIDTH,
                match width {
                    Width::One => 0,
                    Width::Four => 1,
                    Width::Eight => 2,
                },
            ),
            Self::HighSpeed => (HS_TIMING, 1),
        };
        WRITE_BYTE | (index << 16) | (value << 8)
    }

    fn apply(self, host: &mut impl EmmcHost, timeout_ms: u16) -> Result<(), Error> {
        host.command(Command::Switch(self, timeout_ms), 0, None)?;
        super::ready(host)
    }
}

impl Setting {
    pub(super) fn apply(
        self,
        host: &mut impl EmmcHost,
        card: super::Identity,
    ) -> Result<(), Error> {
        if self.width != Width::One {
            Switch::Width(self.width).apply(host, card.switch_ms)?;
            host.width(self.width)?;
            // BUS_WIDTH itself is write-only. Verify the data lanes before
            // changing timing, while still running at identification speed.
            if super::Identity::read(host, card.legacy_hz, Timing::Legacy)? != card {
                return Err(Error::Card);
            }
        }
        if self.timing == Timing::HighSpeed {
            Switch::HighSpeed.apply(host, card.switch_ms)?;
        }
        host.clock(self)
    }
}
