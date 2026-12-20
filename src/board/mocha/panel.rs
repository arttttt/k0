//! Mocha's independent power path. Only the board model constructs this
//! until a cold entry can grant the required GPIO, bus and supply ownership.
use super::pins::{Line, PANEL};
use k0::drivers::{
    Registers, Timer,
    backlight::lp8556,
    display::panel::sharp::lq079l1sx01::{PowerResources, commands::Cabc},
    display::tegra::cold::{FrameEnd, Light},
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
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Wiring,
    Gpio,
    RiseTime,
    Pmic(Rail, palmas::Error<E>),
}

pub struct Power<'a, 'b, G, M, B, T> {
    pins: Outputs<'a, G, M>,
    pmic: &'a mut Palmas<'b, B, T>,
    source: Rail,
    profile: Profile,
}

impl<'a, 'b, G: Registers, M: Registers, B: Bus, T: Timer> Power<'a, 'b, G, M, B, T> {
    /// The caller has stopped DC, reserved the GPIOs and brought up LDO5.
    /// Both possible IOVCC paths feed the same node on P2B sheet 29.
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
        let pins = Outputs::new(gpio, mux);
        let (samples, requests) = PANEL.observe(|pin| pins.sample(pin));
        if requests.reset_asserted != Some(true)
            || requests.vsp_enabled != Some(false)
            || requests.vsn_enabled != Some(false)
            || PANEL.backlight_io.active(samples.backlight_io) != Some(false)
        {
            return Err(Error::Gpio);
        }
        if !pmic
            .state(Rail::Ldo5)
            .map_err(|e| Error::Pmic(Rail::Ldo5, e))?
            .enabled()
        {
            return Err(Error::Pmic(Rail::Ldo5, palmas::Error::Readback));
        }
        Ok(Self {
            pins,
            pmic,
            source,
            profile,
        })
    }

    pub fn split(&mut self) -> (Lines<'_, 'a, 'b, G, M, B, T>, Backlight<'_, 'a, G, M>) {
        (
            Lines {
                pins: &self.pins,
                pmic: self.pmic,
                source: self.source,
                profile: self.profile,
            },
            Backlight { pins: &self.pins },
        )
    }
}

pub struct Lines<'a, 'g, 'b, G, M, B, T> {
    pins: &'a Outputs<'g, G, M>,
    pmic: &'a mut Palmas<'b, B, T>,
    source: Rail,
    profile: Profile,
}

pub struct Backlight<'a, 'g, G, M> {
    pins: &'a Outputs<'g, G, M>,
}

struct Output<'a, 'g, G, M> {
    pins: &'a Outputs<'g, G, M>,
    line: Line,
    rise_us: u32,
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

    fn release(&mut self) -> Result<(), Error<E>> {
        match self.active() {
            Some(false) => Ok(()),
            Some(true) => self.set(false),
            None => Err(Error::Gpio),
        }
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

    fn release(&mut self) -> Result<(), Error<B::Error>> {
        match self.state()? {
            State::Off | State::Shared => Ok(()),
            State::Owned => self
                .pmic
                .drive(self.rail, false)
                .map_err(|e| Error::Pmic(self.rail, e)),
        }
    }
}

impl<G: Registers, M: Registers, B: Bus, T: Timer> PowerResources
    for Lines<'_, '_, '_, G, M, B, T>
{
    type Error = Error<B::Error>;

    fn backlight_off(&mut self) -> bool {
        PANEL
            .backlight_io
            .active(self.pins.sample(PANEL.backlight_io.pin))
            == Some(false)
    }

    fn iovcc(&mut self) -> impl Supply<Self::Error> + '_ {
        PanelIo {
            pmic: self.pmic,
            rail: self.source,
            rise_us: self.profile.io_rise_us,
        }
    }

    fn vsp(&mut self) -> impl Supply<Self::Error> + '_ {
        Output {
            pins: self.pins,
            line: PANEL.vsp,
            rise_us: self.profile.vsp_rise_us,
        }
    }

    fn vsn(&mut self) -> impl Supply<Self::Error> + '_ {
        Output {
            pins: self.pins,
            line: PANEL.vsn,
            rise_us: self.profile.vsn_rise_us,
        }
    }

    fn reset(&mut self) -> impl Reset<Self::Error> + '_ {
        Output {
            pins: self.pins,
            line: PANEL.reset,
            rise_us: 0,
        }
    }
}

// Mocha backlight@2c, verified by readback. Never program the EPROM.
const BACKLIGHT: lp8556::Config<'static> = lp8556::Config {
    device: 0x2c,
    control: 0x83,
    brightness: 0x1f,
    rom: &[
        (0x98, 0x80),
        (0x9e, 0x21),
        (0xa0, 0xff),
        (0xa1, 0x3f),
        (0xa2, 0x20),
        (0xa3, 0),
        (0xa4, 0x72),
        (0xa5, 0x24),
        (0xa6, 0x80),
        (0xa7, 0xf5),
        (0xa8, 0x24),
        (0xa9, 0xb2),
        (0xaa, 0x8f),
        (0xae, 0x0f),
    ],
};

impl<G: Registers, M: Registers> Backlight<'_, '_, G, M> {
    /// Called only from the DC frame-end callback, with 3.3 V stable
    /// and exclusive ownership of the enable supply and the LP8556.
    /// Unknown keeps video, RAM and panel power reserved for recovery.
    #[must_use]
    pub fn on_frame(
        &mut self,
        frame: FrameEnd<'_, impl Registers>,
        bus: &mut impl Bus,
        timer: &impl Timer,
        pwm: lp8556::Pwm,
        hold: impl FnOnce() -> bool,
    ) -> Light {
        let line = PANEL.backlight_io;
        let off = || line.active(self.pins.sample(line.pin)) == Some(false);
        if !off() {
            return Light::Unknown;
        }
        if pwm != lp8556::Pwm::HeldHigh || !frame.confirmed() {
            return Light::FailedOff;
        }
        // Linux lp855x_bl.c waits 1–2 ms after enabling this supply.
        const ENABLE_SETTLE_US: u32 = 2000;
        if !self.pins.set(line.pin, line.level(true))
            || !timer.delay(ENABLE_SETTLE_US)
            || line.active(self.pins.sample(line.pin)) != Some(true)
        {
            return Light::Unknown;
        }
        let shown = match lp8556::enable(bus, timer, BACKLIGHT, pwm, || frame.confirmed()) {
            Ok(light) => {
                let completed = hold();
                if light.disable().is_err() {
                    return Light::Unknown;
                }
                completed
            }
            Err(failure) if matches!(failure.cleanup, lp8556::Cleanup::ConfirmedZero) => false,
            Err(_) => return Light::Unknown,
        };
        if !self.pins.set(line.pin, line.level(false)) || !off() {
            return Light::Unknown;
        }
        if shown { Light::Off } else { Light::FailedOff }
    }
}
