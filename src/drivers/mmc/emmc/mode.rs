//! JESD84 EXT_CSD BUS_WIDTH and HS_TIMING for volatile bus transitions.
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
    Ddr52,
    Hs200,
}

impl Timing {
    pub fn hs_timing(self) -> u8 {
        match self {
            Self::Legacy => 0,
            Self::HighSpeed | Self::Ddr52 => 1,
            Self::Hs200 => 2,
        }
    }

    pub fn advanced(self) -> bool {
        matches!(self, Self::Ddr52 | Self::Hs200)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub timing: Timing,
    pub max_hz: u32,
    pub(super) min_hz: u32,
    pub(super) widths: [Option<Width>; 3],
}

impl Mode {
    /// Prefer a specific HS200 operating point before the wider fallback policy.
    pub const fn hs200_x8(hz: u32) -> Self {
        Self {
            timing: Timing::Hs200,
            min_hz: hz,
            max_hz: hz,
            widths: [Some(Width::Eight), None, None],
        }
    }

    pub const fn capped(mut self, hz: u32) -> Self {
        if hz < self.max_hz {
            self.max_hz = hz;
        }
        self
    }
}

const SDR_WIDTHS: [Option<Width>; 3] = [Some(Width::Eight), Some(Width::Four), Some(Width::One)];
const WIDE: [Option<Width>; 3] = [Some(Width::Eight), Some(Width::Four), None];

pub const HS200: Mode = Mode {
    timing: Timing::Hs200,
    max_hz: 200_000_000,
    min_hz: 0,
    widths: WIDE,
};
pub const DDR52: Mode = Mode {
    timing: Timing::Ddr52,
    max_hz: 52_000_000,
    min_hz: 0,
    widths: WIDE,
};
pub const HS_SDR: Mode = Mode {
    timing: Timing::HighSpeed,
    max_hz: 52_000_000,
    min_hz: 0,
    widths: SDR_WIDTHS,
};
pub const LEGACY: Mode = Mode {
    timing: Timing::Legacy,
    max_hz: 26_000_000,
    min_hz: 0,
    widths: SDR_WIDTHS,
};

/// Physical limits after applying board wiring and controller capabilities.
#[derive(Clone, Copy)]
pub struct Limits {
    pub vcc: Option<Supply>,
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

impl Setting {
    pub(crate) fn bits_per_second(self) -> u32 {
        let lanes = match self.width {
            Width::One => 1,
            Width::Four => 4,
            Width::Eight => 8,
        };
        let edges = if self.timing == Timing::Ddr52 { 2 } else { 1 };
        self.hz.saturating_mul(lanes * edges)
    }
}

/// A host may grant a separate 1.8 V path. Its limits are independent
/// of the inherited SDR clock and wiring restrictions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FastBus {
    pub width: Width,
    pub hz: u32,
    pub vcc: Supply,
    pub max_power_class: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Supply {
    Low,
    High,
}

/// First reason a faster timing could not be used, for storage inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Rejection {
    Card = 1,
    Host = 2,
    Wiring = 3,
    Clock = 4,
    Calibration = 5,
    Power = 6,
    Transition = 7,
    Tuning = 8,
    Verify = 9,
    Read = 10,
}

pub trait EmmcHost: Host {
    fn rejected(&mut self, _timing: Timing, _reason: Rejection) {}
    fn fast_bus(&self, _timing: Timing, _ceiling: u32) -> Result<FastBus, Rejection> {
        Err(Rejection::Host)
    }
    fn enter(&mut self, _setting: Setting) -> Result<(), Error> {
        Err(Error::NotReady)
    }
    fn tune(&mut self, _width: Width) -> Result<(), Error> {
        Err(Error::NotReady)
    }
    /// Only a synchronized HS200 card can use an orderly HS downgrade.
    fn lower_hs200(&mut self) -> Result<Option<u16>, Error> {
        Ok(None)
    }
    fn limits(&self) -> Limits;
    /// Return a realizable clock at or below the requested ceiling without I/O.
    fn rate(&self, ceiling: u32) -> Option<u32>;
    fn width(&mut self, width: Width) -> Result<(), Error>;
    fn clock(&mut self, setting: Setting) -> Result<(), Error>;
    /// Recover the host command and data paths after a lost response.
    fn reset_transport(&mut self) -> Result<(), Error>;
    /// Restore the identification clock and one data line before a new CMD0.
    fn identification_bus(&mut self) -> Result<(), Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    Power(PowerClass),
    Width(Width),
    HighSpeed,
    DdrFour,
    DdrEight,
    Hs200,
}

/// Only the low nibble of volatile EXT_CSD POWER_CLASS may be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerClass(pub(super) u8);

impl Switch {
    // Limit CMD6 to volatile bus settings. No partition or persistent changes.
    pub(crate) fn argument(self) -> u32 {
        const WRITE_BYTE: u32 = 3 << 24;
        const BUS_WIDTH: u32 = 183;
        const HS_TIMING: u32 = 185;
        let (index, value) = match self {
            Self::Power(class) => (super::POWER_CLASS as u32, u32::from(class.0)),
            Self::Width(width) => (
                BUS_WIDTH,
                match width {
                    Width::One => 0,
                    Width::Four => 1,
                    Width::Eight => 2,
                },
            ),
            Self::HighSpeed => (HS_TIMING, 1),
            Self::Hs200 => (HS_TIMING, 2),
            Self::DdrFour => (BUS_WIDTH, 5),
            Self::DdrEight => (BUS_WIDTH, 6),
        };
        WRITE_BYTE | (index << 16) | (value << 8)
    }

    pub(super) fn apply(self, host: &mut impl Host, timeout_ms: u16) -> Result<(), Error> {
        host.command(Command::Switch(self, timeout_ms), 0, None)?;
        super::ready(host)
    }
}

impl Setting {
    pub(super) fn apply(
        self,
        host: &mut impl EmmcHost,
        card: super::Identity,
        class: PowerClass,
    ) -> Result<(), Error> {
        if self.width != Width::One {
            Switch::Width(self.width).apply(host, card.switch_ms)?;
            host.width(self.width)?;
            // BUS_WIDTH itself is write-only. Verify the data lanes before
            // changing timing, while still running at identification speed.
            if super::Identity::parse(
                &super::read_ext(host, Timing::Legacy)?,
                card.legacy_hz,
                PowerClass(0),
            )? != card
            {
                return Err(Error::Card);
            }
        }
        if class.0 != 0 {
            Switch::Power(class).apply(host, card.switch_ms)?;
            let ext = super::read_ext(host, Timing::Legacy)?;
            if ext[super::POWER_CLASS] != class.0 {
                return Err(Error::Card);
            }
        }
        let transition = match self.timing {
            Timing::Legacy => None,
            Timing::HighSpeed => {
                Switch::HighSpeed.apply(host, card.switch_ms)?;
                None
            }
            Timing::Ddr52 => {
                Switch::HighSpeed.apply(host, card.switch_ms)?;
                Some(match self.width {
                    Width::Eight => Switch::DdrEight,
                    Width::Four => Switch::DdrFour,
                    Width::One => return Err(Error::NotReady),
                })
            }
            Timing::Hs200 => Some(Switch::Hs200),
        };
        if let Some(field) = transition {
            // Complete R1b on the previous clock. Match host signaling to
            // the card before CMD13. Only HS200 needs a further clock change.
            host.command(Command::Switch(field, card.switch_ms), 0, None)?;
            host.enter(self)?;
            super::ready(host)?;
        }
        host.clock(self)?;
        if self.timing == Timing::Hs200 {
            host.tune(self.width)
                .inspect_err(|_| host.rejected(self.timing, Rejection::Tuning))?;
        }
        Ok(())
    }
}
