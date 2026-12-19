//! Mocha's independent power path. Only the board model constructs this
//! until a cold entry can grant the required GPIO, bus and supply ownership.
use super::pins::PANEL;
use k0::drivers::{
    Registers, Timer,
    display::panel::sharp::lq079l1sx01::PowerResources,
    gpio::tegra::Pin,
    i2c::Bus,
    pmic::palmas::{Level, Palmas, Rail},
    power::{Reset, Supply},
};

pub struct Power<'a, 'b, G, M, B, T> {
    gpio: &'a mut G,
    mux: &'a M,
    pmic: &'a mut Palmas<'b, B, T>,
}

impl<'a, 'b, G: Registers, M: Registers, B: Bus, T: Timer> Power<'a, 'b, G, M, B, T> {
    /// The caller has stopped DC, reserved the GPIOs and brought up
    /// the DSI supply. An active or unknown panel cannot enter here.
    pub fn from_idle(gpio: &'a mut G, mux: &'a M, pmic: &'a mut Palmas<'b, B, T>) -> Option<Self> {
        let levels = PANEL.map(|pin| pin.sample(gpio, mux).output());
        if levels.reset != Some(false)
            || levels.vsp != Some(false)
            || levels.vsn != Some(false)
            || levels.backlight_io != Some(false)
            || !matches!(pmic.state(Rail::Ldo5), Ok(Level::High | Level::SharedHigh))
        {
            return None;
        }
        Some(Self { gpio, mux, pmic })
    }

    fn output(&mut self, pin: Pin) -> Output<'_, G, M> {
        Output {
            gpio: self.gpio,
            mux: self.mux,
            pin,
        }
    }
}

struct Output<'a, G, M> {
    gpio: &'a mut G,
    mux: &'a M,
    pin: Pin,
}

impl<G: Registers, M: Registers> Output<'_, G, M> {
    fn level(&self) -> Option<bool> {
        self.pin.sample(self.gpio, self.mux).output()
    }

    fn set(&mut self, high: bool) -> bool {
        self.pin.set(self.gpio, self.mux, high)
    }
}

impl<G: Registers, M: Registers> Supply for Output<'_, G, M> {
    fn ready(&mut self) -> bool {
        self.level() == Some(false)
    }

    fn enable(&mut self) -> bool {
        self.ready() && self.set(true)
    }

    fn release(&mut self) -> bool {
        match self.level() {
            Some(false) => true,
            Some(true) => self.set(false),
            None => false,
        }
    }
}

impl<G: Registers, M: Registers> Reset for Output<'_, G, M> {
    fn asserted(&mut self) -> Option<bool> {
        self.level().map(|high| !high)
    }

    fn set_asserted(&mut self, asserted: bool) -> bool {
        self.set(!asserted)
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
        self.output(PANEL.backlight_io).level() == Some(false)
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
