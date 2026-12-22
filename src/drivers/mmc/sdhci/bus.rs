//! SDHCI host and slot limits. No board lookup or clock tree programming.
use super::{CLOCK, CONTROL, Error, Phy, Port, Session, Timer};
use crate::drivers::mmc::emmc::{EmmcHost, FastBus, Limits, Rejection, Setting, Timing, Width};

#[derive(Clone, Copy)]
pub struct Slot {
    pub high_speed: bool,
    pub source_hz: u32,
    pub wired: Width,
    pub max_hz: u32,
    pub use_high_speed_bit: bool,
}

const CAPABILITIES: usize = 0x40;
const EIGHT_BIT: u32 = 1 << 18;
const SUPPORTS_HIGH_SPEED: u32 = 1 << 21;
const WIDE4: u32 = 1 << 1;
const HIGH_SPEED: u32 = 1 << 2;
const WIDE8: u32 = 1 << 5;
const INTERNAL: u16 = 1;
pub(super) const STABLE: u16 = 1 << 1;
pub(super) const CARD: u16 = 1 << 2;
const DIVIDER: u16 = 0xff << 8 | 3 << 6;
const CLOCK_FIELDS: u16 = DIVIDER | CARD | STABLE | INTERNAL;
const IDENTIFICATION_HZ: u32 = 400_000;

/// Preserve the divided clock and internal oscillator. The inherited card
/// clock was gated. Never write back the read-only STABLE indication.
pub(super) fn idle_clock(saved: u16) -> u16 {
    saved & (DIVIDER | INTERNAL)
}

pub(super) struct Clock {
    pub(super) hz: u32,
    encoded: u16,
}

impl Slot {
    // Divided-clock mode. Power-of-two ratios work on SDHCI v2 and v3.
    pub(super) fn clock(self, ceiling: u32) -> Option<Clock> {
        let ceiling = ceiling.min(self.max_hz);
        if self.source_hz == 0 {
            return None;
        }
        (0..=8).find_map(|shift| {
            let ratio = 1u32 << shift;
            let hz = self.source_hz.div_ceil(ratio);
            (hz <= ceiling).then_some(Clock {
                hz,
                encoded: ((ratio / 2) << 8) as u16,
            })
        })
    }
}

impl<R: Port, T: Timer> Session<'_, R, T> {
    pub(super) fn program_clock(&self, clock: Clock, high_speed: bool) -> Result<(), Error> {
        self.wait(super::PRESENT, super::INHIBIT, 0)?;
        self.io.write16(CLOCK, 0);
        let mut ctrl = self.io.read(CONTROL) & !HIGH_SPEED;
        if high_speed && self.slot.use_high_speed_bit {
            ctrl |= HIGH_SPEED;
        }
        self.io.write(CONTROL, ctrl);
        if self.io.read(CONTROL) & HIGH_SPEED != ctrl & HIGH_SPEED {
            return Err(Error::Controller);
        }
        let base = clock.encoded | INTERNAL;
        self.io.write16(CLOCK, base);
        self.wait(CLOCK, CLOCK_FIELDS.into(), (base | STABLE).into())?;
        self.io.write16(CLOCK, base | CARD);
        self.wait(CLOCK, CLOCK_FIELDS.into(), (base | STABLE | CARD).into())
    }

    pub(super) fn identification_clock(&self) -> Result<(), Error> {
        self.program_clock(
            self.slot.clock(IDENTIFICATION_HZ).ok_or(Error::NotReady)?,
            false,
        )
    }

    #[cfg(feature = "sd")]
    pub(super) fn sd_clock(&mut self, max_hz: u32) -> Result<(), Error> {
        let clock = self.slot.clock(max_hz).ok_or(Error::NotReady)?;
        let hz = clock.hz;
        self.program_clock(clock, false)?;
        self.sd_hz = Some(hz);
        self.status.fast = true;
        Ok(())
    }
}

impl<R: Port, T: Timer> EmmcHost for Session<'_, R, T> {
    fn rejected(&mut self, timing: Timing, reason: Rejection) {
        self.status.rejected.get_or_insert((timing, reason));
    }
    fn fast_bus(&self, timing: Timing, ceiling: u32) -> Result<FastBus, Rejection> {
        let caps = self.io.read(CAPABILITIES);
        if caps == u32::MAX || caps & SUPPORTS_HIGH_SPEED == 0 || !super::long_timeout(self.io) {
            return Err(Rejection::Host);
        }
        let mut bus = self.io.phy().bus(timing, ceiling)?;
        if caps & EIGHT_BIT == 0 {
            bus.width = bus.width.min(Width::Four);
        }
        Ok(bus)
    }
    fn enter(&mut self, setting: Setting) -> Result<(), Error> {
        self.activate(setting)
    }
    fn tune(&mut self, width: Width) -> Result<(), Error> {
        #[cfg(feature = "app-profile")]
        {
            self.status.profile.tuning += 1;
        }
        self.tune_hs200(width)
    }
    fn lower_hs200(&mut self) -> Result<Option<u16>, Error> {
        if self.advanced
            && self
                .status
                .setting
                .is_some_and(|s| s.timing == Timing::Hs200)
        {
            self.program_clock(self.physical_clock(super::emmc::HS_SDR.max_hz)?, false)?;
            return self.hs200_timeout.ok_or(Error::NotReady).map(Some);
        }
        Ok(None)
    }
    fn limits(&self) -> Limits {
        let caps = self.io.read(CAPABILITIES);
        Limits {
            vcc: self.io.phy().vcc(),
            // An absent capabilities register cannot qualify a wide bus.
            width: if matches!(caps, 0 | u32::MAX) {
                Width::One
            } else if caps & EIGHT_BIT == 0 {
                self.slot.wired.min(Width::Four)
            } else {
                self.slot.wired
            },
            max_hz: self.slot.max_hz,
            high_speed: self.slot.high_speed && caps != u32::MAX && caps & SUPPORTS_HIGH_SPEED != 0,
        }
    }

    fn rate(&self, ceiling: u32) -> Option<u32> {
        self.slot.clock(ceiling).map(|c| c.hz)
    }

    fn width(&mut self, width: Width) -> Result<(), Error> {
        let bits = match width {
            Width::One => 0,
            Width::Four => WIDE4,
            Width::Eight => WIDE8,
        };
        self.wait(super::PRESENT, super::INHIBIT, 0)?;
        let ctrl = self.io.read(CONTROL) & !(WIDE4 | WIDE8);
        self.io.write(CONTROL, ctrl | bits);
        if self.io.read(CONTROL) & (WIDE4 | WIDE8) != bits {
            return Err(Error::Controller);
        }
        Ok(())
    }

    fn clock(&mut self, setting: Setting) -> Result<(), Error> {
        if setting.timing.advanced() {
            if !self.advanced {
                return Err(Error::NotReady);
            }
            let clock = self.physical_clock(setting.hz)?;
            if clock.hz != setting.hz {
                return Err(Error::NotReady);
            }
            if setting.timing == Timing::Hs200 {
                self.program_clock(clock, false)?;
            }
        } else {
            let clock = self.slot.clock(setting.hz).ok_or(Error::NotReady)?;
            self.program_clock(clock, setting.timing == Timing::HighSpeed)?;
        }
        self.status.fast = setting.hz > IDENTIFICATION_HZ;
        self.status.setting = Some(setting);
        Ok(())
    }

    fn reset_transport(&mut self) -> Result<(), Error> {
        self.reset_lines()?;
        self.io.write(super::IRQ, u32::MAX);
        Ok(())
    }

    fn identification_bus(&mut self) -> Result<(), Error> {
        self.restore_phy()?;
        self.identification_clock()?;
        self.width(Width::One)?;
        self.status.fast = false;
        self.status.setting = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dividers_respect_both_card_and_slot_limits() {
        let slot = Slot {
            high_speed: true,
            source_hz: 51_000_000,
            wired: Width::Eight,
            max_hz: 25_500_000,
            use_high_speed_bit: false,
        };
        for (limit, expected) in [
            (400_000, 398438),
            (25_000_000, 12_750_000),
            (52_000_000, 25_500_000),
        ] {
            assert_eq!(slot.clock(limit).unwrap().hz, expected);
        }
        let other = Slot {
            source_hz: 48_000_000,
            max_hz: 12_000_000,
            ..slot
        };
        assert_eq!(other.clock(25_000_000).unwrap().hz, 12_000_000);
        assert!(other.clock(0).is_none());
    }
    #[test]
    fn restore_keeps_divider_without_restarting_card_clock() {
        for divider in [0, 0x400, 0x4000, 0xffc0] {
            assert_eq!(
                idle_clock(divider | INTERNAL | STABLE | CARD),
                divider | INTERNAL
            );
        }
    }
}
