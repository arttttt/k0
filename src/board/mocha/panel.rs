//! Mocha's independent power path. Only the board model constructs this
//! until a cold entry can grant the required GPIO, bus and supply ownership.
use super::pins::{Line, PANEL};
use k0::drivers::{
    Registers, Timer,
    display::panel::sharp::lq079l1sx01::{PowerResources, commands::Cabc},
    i2c::Bus,
    pmic::palmas::{Grant, Ldo, Level, Palmas, Rail, Requirements},
    power::{Reset, Supply},
};

// LCY-W13Z51 tables 15 and 19 define 0x00 and 0x02 only.
pub const CABC: Cabc = Cabc::On;

// Check every consumer before granting exclusive access. The R24.1
// tegra124-mocha-pmic-e1736.dtsi also lists camera supplies on LDO2
// and DSI, CSI and USB HSIC consumers on LDO5.
pub struct Grants {
    pub ldo2: Grant,
    pub ldo5: Grant,
    pub gpio4: Grant,
}

impl Grants {
    pub const fn requirements(self) -> Requirements {
        Requirements {
            ldo2: Ldo::new(self.ldo2, 1800).expect("valid Mocha ldo2 voltage"),
            ldo5: Ldo::new(self.ldo5, 1200).expect("valid Mocha ldo5 voltage"),
            gpio4: self.gpio4,
        }
    }
}

pub struct Power<'a, 'b, G, M, B, T> {
    gpio: &'a mut G,
    mux: &'a M,
    pmic: &'a mut Palmas<'b, B, T>,
}

impl<'a, 'b, G: Registers, M: Registers, B: Bus, T: Timer> Power<'a, 'b, G, M, B, T> {
    /// The caller has stopped DC, reserved the GPIOs and brought up
    /// the DSI supply. An active or unknown panel cannot enter here.
    pub fn from_idle(gpio: &'a mut G, mux: &'a M, pmic: &'a mut Palmas<'b, B, T>) -> Option<Self> {
        let (pins, requests) = PANEL.observe(|pin| pin.sample(gpio, mux));
        if requests.reset_asserted != Some(true)
            || requests.vsp_enabled != Some(false)
            || requests.vsn_enabled != Some(false)
            || PANEL.backlight_io.active(pins.backlight_io) != Some(false)
            || !pmic.state(Rail::Ldo5).is_ok_and(Level::enabled)
        {
            return None;
        }
        Some(Self { gpio, mux, pmic })
    }

    fn output(&mut self, line: Line) -> Output<'_, G, M> {
        Output {
            gpio: self.gpio,
            mux: self.mux,
            line,
        }
    }
}

struct Output<'a, G, M> {
    gpio: &'a mut G,
    mux: &'a M,
    line: Line,
}

impl<G: Registers, M: Registers> Output<'_, G, M> {
    fn active(&self) -> Option<bool> {
        self.line.active(self.line.pin.sample(self.gpio, self.mux))
    }

    fn set(&mut self, active: bool) -> bool {
        self.line
            .pin
            .set(self.gpio, self.mux, self.line.level(active))
    }
}

impl<G: Registers, M: Registers> Supply for Output<'_, G, M> {
    fn ready(&mut self) -> bool {
        self.active() == Some(false)
    }

    fn enable(&mut self) -> bool {
        self.ready() && self.set(true)
    }

    fn release(&mut self) -> bool {
        match self.active() {
            Some(false) => true,
            Some(true) => self.set(false),
            None => false,
        }
    }
}

impl<G: Registers, M: Registers> Reset for Output<'_, G, M> {
    fn asserted(&mut self) -> Option<bool> {
        self.active()
    }

    fn set_asserted(&mut self, asserted: bool) -> bool {
        self.set(asserted)
    }
}

// Preserve both Mocha prerequisites in their original order. Their
// individual connections to the panel still need board verification.
struct PanelIo<'a, 'b, B, T>(&'a mut Palmas<'b, B, T>);

const IO_RAILS: [Rail; 2] = [Rail::Ldo2, Rail::Gpio4];

impl<B: Bus, T: Timer> Supply for PanelIo<'_, '_, B, T> {
    fn ready(&mut self) -> bool {
        IO_RAILS
            .into_iter()
            .all(|rail| matches!(self.0.state(rail), Ok(Level::Low | Level::SharedHigh)))
    }

    fn enable(&mut self) -> bool {
        IO_RAILS.into_iter().all(|rail| match self.0.state(rail) {
            Ok(Level::SharedHigh) => true,
            Ok(Level::Low) => self.0.drive(rail, true).is_ok(),
            _ => false,
        })
    }

    fn release(&mut self) -> bool {
        // Palmas tracks uncertain writes. Stop before LDO2 if GPIO4
        // cannot be confirmed back in its original state.
        IO_RAILS
            .into_iter()
            .rev()
            .all(|rail| match self.0.state(rail) {
                Ok(Level::Low | Level::SharedHigh) => true,
                Ok(Level::High) => self.0.drive(rail, false).is_ok(),
                Err(_) => false,
            })
    }
}

impl<G: Registers, M: Registers, B: Bus, T: Timer> PowerResources for Power<'_, '_, G, M, B, T> {
    fn backlight_off(&mut self) -> bool {
        self.output(PANEL.backlight_io).active() == Some(false)
    }

    fn iovcc(&mut self) -> impl Supply + '_ {
        PanelIo(self.pmic)
    }

    fn vsp(&mut self) -> impl Supply + '_ {
        self.output(PANEL.vsp)
    }

    fn vsn(&mut self) -> impl Supply + '_ {
        self.output(PANEL.vsn)
    }

    fn reset(&mut self) -> impl Reset + '_ {
        self.output(PANEL.reset)
    }
}
