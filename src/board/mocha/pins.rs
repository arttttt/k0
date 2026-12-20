//! Mocha wiring. The same polarity translates reads and writes.
use k0::drivers::gpio::tegra::{Pin, Sample, tegra124};

pub struct Samples {
    pub reset: Sample,
    pub vsp: Sample,
    pub vsn: Sample,
    pub backlight_io: Sample,
}

#[derive(Clone, Copy)]
enum Polarity {
    ActiveHigh,
    ActiveLow,
}

#[derive(Clone, Copy)]
pub struct Line {
    pub pin: Pin,
    polarity: Polarity,
}

impl Line {
    pub fn active(self, sample: Sample) -> Option<bool> {
        sample.output().map(|high| high == self.level(true))
    }

    pub fn level(self, active: bool) -> bool {
        active == matches!(self.polarity, Polarity::ActiveHigh)
    }
}

pub struct Wiring {
    pub reset: Line,
    pub vsp: Line,
    pub vsn: Line,
    pub backlight_io: Line,
}

pub const PANEL: Wiring = Wiring {
    reset: Line {
        pin: tegra124::PH3,
        polarity: Polarity::ActiveLow,
    },
    vsp: Line {
        pin: tegra124::PI4,
        polarity: Polarity::ActiveHigh,
    },
    vsn: Line {
        pin: tegra124::PS2,
        polarity: Polarity::ActiveHigh,
    },
    backlight_io: Line {
        pin: tegra124::PBB4,
        polarity: Polarity::ActiveHigh,
    },
};

/// Logical requests, independent of the provider. A PMIC with no
/// trustworthy readback contributes None, never a default level.
pub struct Requests {
    pub reset_asserted: Option<bool>,
    pub vsp_enabled: Option<bool>,
    pub vsn_enabled: Option<bool>,
}

impl Requests {
    pub fn panel_requested(&self) -> bool {
        self.reset_asserted == Some(false)
            && self.vsp_enabled == Some(true)
            && self.vsn_enabled == Some(true)
    }
}

impl Wiring {
    pub fn observe(&self, mut read: impl FnMut(Pin) -> Sample) -> (Samples, Requests) {
        let reset = read(self.reset.pin);
        let vsp = read(self.vsp.pin);
        let vsn = read(self.vsn.pin);
        let pins = Samples {
            reset,
            vsp,
            vsn,
            backlight_io: read(self.backlight_io.pin),
        };
        let requests = Requests {
            reset_asserted: self.reset.active(pins.reset),
            vsp_enabled: self.vsp.active(pins.vsp),
            vsn_enabled: self.vsn.active(pins.vsn),
        };
        (pins, requests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use k0::drivers::pmic::palmas::{self, Level};

    const OUTPUT_LOW: Sample = Sample {
        gpio: 0b0011,
        mux: 0,
    };
    const OUTPUT_HIGH: Sample = Sample {
        gpio: 0b0111,
        mux: 0,
    };

    #[test]
    fn inverted_reset_uses_the_same_polarity_for_reads_and_writes() {
        let wiring = Wiring {
            reset: Line {
                polarity: Polarity::ActiveHigh,
                ..PANEL.reset
            },
            ..PANEL
        };
        for (line, asserted, released) in [
            (PANEL.reset, OUTPUT_LOW, OUTPUT_HIGH),
            (wiring.reset, OUTPUT_HIGH, OUTPUT_LOW),
        ] {
            assert_eq!(line.active(asserted), Some(true));
            assert_eq!(line.active(released), Some(false));
            assert_eq!(asserted.output(), Some(line.level(true)));
            assert_eq!(released.output(), Some(line.level(false)));
        }
        let (_, requests) = wiring.observe(|_| OUTPUT_HIGH);
        assert!(!requests.panel_requested());
        let (_, requests) = PANEL.observe(|_| OUTPUT_HIGH);
        assert!(requests.panel_requested());
    }

    #[test]
    fn required_supply_can_come_from_a_pmic_but_must_be_observed() {
        for (readback, running) in [
            (Some(Level::SharedHigh), true),
            (Some(Level::High), true),
            (Some(Level::Low), false),
            (None, false),
        ] {
            let requests = Requests {
                reset_asserted: Some(false),
                vsp_enabled: readback.map(palmas::Level::enabled),
                vsn_enabled: Some(true),
            };
            assert_eq!(requests.panel_requested(), running);
        }
        let unknown = Requests {
            reset_asserted: None,
            vsp_enabled: None,
            vsn_enabled: None,
        };
        assert!(!unknown.panel_requested());
    }
}
