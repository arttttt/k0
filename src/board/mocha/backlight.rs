//! Exclusive LP8556 session. The phase also lives in the GPIO owner so
//! dropping a session cannot turn an unresolved blank into a dark panel.
use super::{Outputs, PANEL};
use core::cell::Cell;
use k0::drivers::{
    Registers, Timer,
    backlight::lp8556,
    display::tegra::cold::{FrameEnd, Light},
    i2c::Bus,
};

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

// Linux lp855x_bl.c waits 1–2 ms after enabling this supply.
const ENABLE_SETTLE_US: u32 = 2000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Off,
    Settling,
    Check,
    Blank,
    Lower,
}

pub struct Backlight<'a, 'g, G, M> {
    pub(super) pins: &'a Outputs<'g, G, M>,
    pub(super) phase: &'a Cell<Phase>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault<E> {
    Gate,
    Settle,
    Pwm,
    Frame,
    Hold,
    Enable(lp8556::StartError<E>),
    Blank(lp8556::Fault<E>),
}

#[must_use = "retain this session until zero brightness and low PBB4 are confirmed"]
pub struct Session<'a, 'g, G, M, B: Bus, T> {
    gate: Backlight<'a, 'g, G, M>,
    bus: &'a mut B,
    timer: &'a T,
    pub failure: Option<Fault<B::Error>>,
}

impl<'a, 'g, G, M> Backlight<'a, 'g, G, M> {
    /// Bind the exclusively reserved device and its stable 3.3 V supply.
    pub fn bind<B: Bus, T: Timer>(
        self,
        bus: &'a mut B,
        timer: &'a T,
    ) -> Session<'a, 'g, G, M, B, T> {
        Session {
            gate: self,
            bus,
            timer,
            failure: None,
        }
    }
}

impl<G: Registers, M: Registers, B: Bus, T: Timer> Session<'_, '_, G, M, B, T> {
    fn level(&self) -> Option<bool> {
        let line = PANEL.backlight_io;
        line.active(self.gate.pins.sample(line.pin))
    }

    fn set(&self, enable: bool) -> Result<(), Fault<B::Error>> {
        let line = PANEL.backlight_io;
        self.gate
            .pins
            .set(line.pin, line.level(enable))
            .then_some(())
            .ok_or(Fault::Gate)
    }

    fn settle(&self) -> Result<(), Fault<B::Error>> {
        if !self.timer.delay(ENABLE_SETTLE_US) {
            return Err(Fault::Settle);
        }
        if self.level() != Some(true) {
            return Err(Fault::Gate);
        }
        self.gate.phase.set(Phase::Check);
        Ok(())
    }

    /// Keep DC and the panel running on Unknown. Call retry_off before
    /// attempting to stop video. An inherited high enable is never adopted.
    #[must_use]
    pub fn on_frame(
        &mut self,
        frame: FrameEnd<'_, impl Registers>,
        pwm: lp8556::Pwm,
        hold: impl FnOnce() -> bool,
    ) -> Light {
        if self.gate.phase.get() != Phase::Off {
            return Light::Unknown;
        }
        self.failure = self.show(frame, pwm, hold).err();
        if self.gate.phase.get() != Phase::Off || self.level() != Some(false) {
            Light::Unknown
        } else if self.failure.is_some() {
            Light::FailedOff
        } else {
            Light::Off
        }
    }

    fn show(
        &mut self,
        frame: FrameEnd<'_, impl Registers>,
        pwm: lp8556::Pwm,
        hold: impl FnOnce() -> bool,
    ) -> Result<(), Fault<B::Error>> {
        if self.level() != Some(false) {
            return Err(Fault::Gate);
        }
        if pwm != lp8556::Pwm::HeldHigh {
            return Err(Fault::Pwm);
        }
        if !frame.confirmed() {
            return Err(Fault::Frame);
        }
        self.gate.phase.set(Phase::Settling);
        self.set(true)?;
        self.settle()?;
        let completed =
            match lp8556::enable(self.bus, self.timer, BACKLIGHT, pwm, || frame.confirmed()) {
                Ok(light) => {
                    self.gate.phase.set(Phase::Blank);
                    let held = hold();
                    light.disable().map_err(Fault::Blank)?;
                    held
                }
                Err(error) => {
                    self.gate.phase.set(match error.cleanup {
                        lp8556::Cleanup::Untouched => Phase::Check,
                        lp8556::Cleanup::Unconfirmed(_) => Phase::Blank,
                        lp8556::Cleanup::ConfirmedZero => Phase::Lower,
                    });
                    return Err(Fault::Enable(error));
                }
            };
        self.gate.phase.set(Phase::Lower);
        self.retry_off()?;
        completed.then_some(()).ok_or(Fault::Hold)
    }

    /// Only a confirmed zero permits lowering EN after a brightness request.
    /// No new frame or brightness request is needed to retry cleanup.
    pub fn retry_off(&mut self) -> Result<(), Fault<B::Error>> {
        let phase = self.gate.phase;
        if phase.get() == Phase::Settling {
            if self.level() == Some(false) {
                phase.set(Phase::Off);
            } else {
                self.settle()?;
            }
        }
        if matches!(phase.get(), Phase::Blank | Phase::Check) {
            if self.level() != Some(true) {
                return Err(Fault::Gate);
            }
            lp8556::recover_dark(
                self.bus,
                self.timer,
                BACKLIGHT,
                lp8556::Pwm::HeldHigh,
                phase.get() == Phase::Blank,
            )
            .map_err(Fault::Blank)?;
            phase.set(Phase::Lower);
        }
        if phase.get() == Phase::Lower && self.level() != Some(false) {
            self.set(false)?;
        }
        if self.level() != Some(false) {
            return Err(Fault::Gate);
        }
        phase.set(Phase::Off);
        Ok(())
    }
}
