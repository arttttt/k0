//! Mocha's independent power path. Only the board model constructs this
//! until a cold entry can grant the required GPIO, bus and supply ownership.
use super::pins::{BL_IO, PANEL, RESET, VSN, VSP};
use k0::drivers::{
    Registers, Timer,
    display::panel::sharp::{Line, Lines, State},
    gpio::tegra::Pin,
    i2c::Bus,
    pmic::palmas::{Level, Palmas, Rail},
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
        let power = Self { gpio, mux, pmic };
        if !PANEL.iter().all(|&pin| power.level(pin) == State::Low)
            || !matches!(
                power.pmic.state(Rail::Ldo5),
                Ok(Level::High | Level::SharedHigh)
            )
        {
            return None;
        }
        Some(power)
    }

    fn level(&self, (number, pad): (u8, u16)) -> State {
        if self.mux.read(pad.into()) & (1 << 4) != 0 {
            return State::Unknown;
        }
        match Pin(number).output(self.gpio) {
            Some(true) => State::High,
            Some(false) => State::Low,
            None => State::Unknown,
        }
    }

    fn supply(&mut self, rail: Rail) -> State {
        match self.pmic.state(rail) {
            Ok(Level::Low) => State::Low,
            Ok(Level::High) => State::High,
            Ok(Level::SharedHigh) => State::SharedHigh,
            Err(_) => State::Unknown,
        }
    }
}

impl<G: Registers, M: Registers, B: Bus, T: Timer> Lines for Power<'_, '_, G, M, B, T> {
    fn backlight_off(&mut self) -> bool {
        self.level(BL_IO) == State::Low
    }

    fn state(&mut self, line: Line) -> State {
        match line {
            Line::Avdd => self.supply(Rail::Ldo2),
            Line::Vddio => self.supply(Rail::Gpio4),
            Line::Vsp => self.level(VSP),
            Line::Vsn => self.level(VSN),
            Line::Reset => self.level(RESET),
        }
    }

    fn drive(&mut self, line: Line, high: bool) -> bool {
        let pin = match line {
            Line::Avdd => return self.pmic.drive(Rail::Ldo2, high).is_ok(),
            Line::Vddio => return self.pmic.drive(Rail::Gpio4, high).is_ok(),
            Line::Vsp => VSP,
            Line::Vsn => VSN,
            Line::Reset => RESET,
        };
        self.level(pin) != State::Unknown && Pin(pin.0).set(self.gpio, high)
    }
}
