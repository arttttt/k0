//! Mocha's independent power path. Only the board model constructs this
//! until a cold entry can grant the required GPIO, bus and supply ownership.
#[path = "backlight.rs"]
pub mod backlight;
use super::pins::{Line, PANEL};
use backlight::{Backlight, Phase};
use core::cell::Cell;
use k0::drivers::{
    Registers, Timer,
    display::panel::sharp::lq079l1sx01::{PowerResources, commands::Cabc},
    gpio::tegra::Outputs,
    i2c::Bus,
    pmic::palmas::{self, Grant, Ldo, Level, Palmas, Rail, Requirements},
    power::{Reset, State, Supply},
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

/// Assembly evidence, independent of the grants. Neither a high latch
/// nor a DT regulator name identifies the populated path.
#[derive(Clone, Copy)]
pub enum IoSource {
    Unverified,
    R1103Only,
    S1100Only,
}

/// Provider-specific settling bounds. These must be established separately
/// from the Sharp delays before wiring this model into a real entry.
#[derive(Clone, Copy)]
pub struct Profile {
    pub source: IoSource,
    pub io_rise_us: u32,
    pub vsp_rise_us: u32,
    pub vsn_rise_us: u32,
    pub io_fall_us: u32,
    pub vsp_fall_us: u32,
    pub vsn_fall_us: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Reset,
    Vsp,
    Vsn,
    Backlight,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Wiring,
    Initial(Signal, Option<bool>),
    DsiSupplyOff,
    FallTime,
    Gpio,
    RiseTime,
    Pmic(Rail, palmas::Error<E>),
}

pub struct Power<'a, 'b, G, M, B, T> {
    pins: Outputs<'a, G, M>,
    light: Cell<Phase>,
    pmic: &'a mut Palmas<'b, B, T>,
    source: Rail,
    profile: Profile,
}

impl<'a, 'b, G: Registers, M: Registers, B: Bus, T: Timer> Power<'a, 'b, G, M, B, T> {
    /// The caller has stopped DC, reserved the GPIOs and brought up LDO5.
    /// Both possible IOVCC paths feed the same node on P2B sheet 24.
    pub fn from_idle(
        gpio: &'a mut G,
        mux: &'a M,
        pmic: &'a mut Palmas<'b, B, T>,
        profile: Profile,
    ) -> Result<Self, Error<B::Error>> {
        let source = match profile.source {
            IoSource::R1103Only => Rail::Ldo2,
            IoSource::S1100Only => Rail::Gpio4,
            IoSource::Unverified => return Err(Error::Wiring),
        };
        if [profile.io_rise_us, profile.vsp_rise_us, profile.vsn_rise_us].contains(&0) {
            return Err(Error::RiseTime);
        }
        if [profile.io_fall_us, profile.vsp_fall_us, profile.vsn_fall_us].contains(&0) {
            return Err(Error::FallTime);
        }
        let pins = Outputs::new(gpio, mux);
        let (samples, requests) = PANEL.observe(|pin| pins.sample(pin));
        for (signal, observed, expected) in [
            (Signal::Reset, requests.reset_asserted, true),
            (Signal::Vsp, requests.vsp_enabled, false),
            (Signal::Vsn, requests.vsn_enabled, false),
            (
                Signal::Backlight,
                PANEL.backlight_io.active(samples.backlight_io),
                false,
            ),
        ] {
            if observed != Some(expected) {
                return Err(Error::Initial(signal, observed));
            }
        }
        if !pmic
            .state(Rail::Ldo5)
            .map_err(|e| match e {
                palmas::Error::SharedOff => Error::DsiSupplyOff,
                other => Error::Pmic(Rail::Ldo5, other),
            })?
            .enabled()
        {
            return Err(Error::DsiSupplyOff);
        }
        Ok(Self {
            pins,
            light: Cell::new(Phase::Off),
            pmic,
            source,
            profile,
        })
    }

    pub fn split(&mut self) -> (Lines<'_, 'a, 'b, G, M, B, T>, Backlight<'_, 'a, G, M>) {
        (
            Lines {
                pins: &self.pins,
                light: &self.light,
                pmic: self.pmic,
                source: self.source,
                profile: self.profile,
            },
            Backlight {
                pins: &self.pins,
                phase: &self.light,
            },
        )
    }
}

pub struct Lines<'a, 'g, 'b, G, M, B, T> {
    pins: &'a Outputs<'g, G, M>,
    light: &'a Cell<Phase>,
    pmic: &'a mut Palmas<'b, B, T>,
    source: Rail,
    profile: Profile,
}

struct Output<'a, 'g, G, M> {
    pins: &'a Outputs<'g, G, M>,
    line: Line,
    rise_us: u32,
    fall_us: u32,
}

impl<G: Registers, M: Registers> Output<'_, '_, G, M> {
    fn active(&self) -> Option<bool> {
        self.line.active(self.pins.sample(self.line.pin))
    }

    fn set<E>(&mut self, active: bool) -> Result<(), Error<E>> {
        self.pins
            .set(self.line.pin, self.line.level(active))
            .then_some(())
            .ok_or(Error::Gpio)
    }
}

impl<G: Registers, M: Registers, E> Supply<Error<E>> for Output<'_, '_, G, M> {
    fn state(&mut self) -> Result<State, Error<E>> {
        match self.active() {
            Some(false) => Ok(State::Off),
            Some(true) => Ok(State::Owned),
            None => Err(Error::Gpio),
        }
    }

    fn enable(&mut self, timer: &impl Timer) -> Result<(), Error<E>> {
        if self.active() != Some(false) {
            return Err(Error::Gpio);
        }
        self.set(true)?;
        if !timer.delay(self.rise_us) {
            return Err(Error::RiseTime);
        }
        (self.active() == Some(true))
            .then_some(())
            .ok_or(Error::Gpio)
    }

    fn release(&mut self, timer: &impl Timer) -> Result<(), Error<E>> {
        match self.active() {
            Some(false) => {}
            Some(true) => self.set(false)?,
            None => return Err(Error::Gpio),
        }
        timer
            .delay(self.fall_us)
            .then_some(())
            .ok_or(Error::FallTime)
    }
}

impl<G: Registers, M: Registers, E> Reset<Error<E>> for Output<'_, '_, G, M> {
    fn asserted(&mut self) -> Result<bool, Error<E>> {
        self.active().ok_or(Error::Gpio)
    }
    fn set_asserted(&mut self, asserted: bool) -> Result<(), Error<E>> {
        self.set(asserted)
    }
}

struct PanelIo<'a, 'b, B, T> {
    pmic: &'a mut Palmas<'b, B, T>,
    rail: Rail,
    rise_us: u32,
    fall_us: u32,
}

impl<B: Bus, T: Timer> Supply<Error<B::Error>> for PanelIo<'_, '_, B, T> {
    fn state(&mut self) -> Result<State, Error<B::Error>> {
        match self
            .pmic
            .state(self.rail)
            .map_err(|e| Error::Pmic(self.rail, e))?
        {
            Level::Low => Ok(State::Off),
            Level::High => Ok(State::Owned),
            Level::SharedHigh => Ok(State::Shared),
        }
    }

    fn enable(&mut self, timer: &impl Timer) -> Result<(), Error<B::Error>> {
        match self.state()? {
            State::Shared => return Ok(()),
            State::Off => self
                .pmic
                .drive(self.rail, true)
                .map_err(|e| Error::Pmic(self.rail, e))?,
            State::Owned => return Err(Error::Pmic(self.rail, palmas::Error::Grant)),
        }
        if !timer.delay(self.rise_us) {
            return Err(Error::RiseTime);
        }
        if self.state()? != State::Owned {
            return Err(Error::Pmic(self.rail, palmas::Error::Readback));
        }
        Ok(())
    }

    fn release(&mut self, timer: &impl Timer) -> Result<(), Error<B::Error>> {
        match self.state()? {
            State::Shared => return Ok(()),
            State::Off => {}
            State::Owned => self
                .pmic
                .drive(self.rail, false)
                .map_err(|e| Error::Pmic(self.rail, e))?,
        }
        timer
            .delay(self.fall_us)
            .then_some(())
            .ok_or(Error::FallTime)
    }
}

impl<G: Registers, M: Registers, B: Bus, T: Timer> PowerResources
    for Lines<'_, '_, '_, G, M, B, T>
{
    type Error = Error<B::Error>;

    fn backlight_off(&mut self) -> bool {
        self.light.get() == Phase::Off
            && PANEL
                .backlight_io
                .active(self.pins.sample(PANEL.backlight_io.pin))
                == Some(false)
    }

    fn iovcc(&mut self) -> impl Supply<Self::Error> + '_ {
        PanelIo {
            pmic: self.pmic,
            rail: self.source,
            rise_us: self.profile.io_rise_us,
            fall_us: self.profile.io_fall_us,
        }
    }

    fn vsp(&mut self) -> impl Supply<Self::Error> + '_ {
        Output {
            pins: self.pins,
            line: PANEL.vsp,
            rise_us: self.profile.vsp_rise_us,
            fall_us: self.profile.vsp_fall_us,
        }
    }

    fn vsn(&mut self) -> impl Supply<Self::Error> + '_ {
        Output {
            pins: self.pins,
            line: PANEL.vsn,
            rise_us: self.profile.vsn_rise_us,
            fall_us: self.profile.vsn_fall_us,
        }
    }

    fn reset(&mut self) -> impl Reset<Self::Error> + '_ {
        Output {
            pins: self.pins,
            line: PANEL.reset,
            rise_us: 0,
            fall_us: 0,
        }
    }
}
