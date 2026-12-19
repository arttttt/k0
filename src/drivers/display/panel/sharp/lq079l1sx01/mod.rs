//! Sharp LQ079L1SX01 cold power sequence, LCY-W13Z51 tables 16 and 17.
use crate::drivers::{
    Timer,
    power::{Reset as ResetSignal, Supply},
};

pub mod commands;

/// Each accessor borrows the same resource throughout the session.
/// VSP and VSN must start off and permit independent switching. IOVCC
/// may already be supplied if the provider guarantees it stays stable.
pub trait PowerResources {
    fn iovcc(&mut self) -> impl Supply + '_;
    fn vsp(&mut self) -> impl Supply + '_;
    fn vsn(&mut self) -> impl Supply + '_;
    fn reset(&mut self) -> impl ResetSignal + '_;
    fn backlight_off(&mut self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Iovcc,
    Vsp,
    Vsn,
    Reset,
}

use Line::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Backlight,
    Unavailable(Line),
    Enable(Line),
    Release(Line),
    SetReset { asserted: bool },
    Delay(u32),
}

#[derive(Debug, PartialEq, Eq)]
pub struct StartError {
    pub failed: Fault,
    /// A second failure during cleanup leaves the panel state unresolved.
    pub rollback: Option<Fault>,
}

#[derive(Default)]
struct Supplies {
    iovcc: bool,
    vsp: bool,
    vsn: bool,
}

/// Only release power after the caller has confirmed video stop.
#[must_use = "finish the panel protocol and call power_off_after_video_stop"]
pub struct Powered<'a, R, T> {
    resources: &'a mut R,
    timer: &'a T,
    touched: Supplies,
    reset_hold: u32,
}

pub fn power_on<'a, R: PowerResources, T: Timer>(
    resources: &'a mut R,
    timer: &'a T,
) -> Result<Powered<'a, R, T>, StartError> {
    let refused = |failed| StartError {
        failed,
        rollback: None,
    };
    if !resources.backlight_off() {
        return Err(refused(Fault::Backlight));
    }
    if resources.reset().asserted() != Some(true) {
        return Err(refused(Fault::Unavailable(Reset)));
    }
    if !resources.iovcc().ready() {
        return Err(refused(Fault::Unavailable(Iovcc)));
    }
    if !resources.vsp().ready() {
        return Err(refused(Fault::Unavailable(Vsp)));
    }
    if !resources.vsn().ready() {
        return Err(refused(Fault::Unavailable(Vsn)));
    }
    let mut panel = Powered {
        resources,
        timer,
        touched: Supplies::default(),
        reset_hold: 0,
    };
    if let Err(failed) = panel.start() {
        return Err(StartError {
            failed,
            rollback: panel.shutdown().err(),
        });
    }
    Ok(panel)
}

impl<R: PowerResources, T: Timer> Powered<'_, R, T> {
    fn delay(&self, us: u32) -> Result<(), Fault> {
        if us == 0 || self.timer.delay(us) {
            Ok(())
        } else {
            Err(Fault::Delay(us))
        }
    }

    fn set_reset(&mut self, asserted: bool) -> Result<(), Fault> {
        let mut reset = self.resources.reset();
        let accepted = reset.set_asserted(asserted);
        if reset.asserted() != Some(asserted) || !accepted {
            return Err(Fault::SetReset { asserted });
        }
        Ok(())
    }

    fn start(&mut self) -> Result<(), Fault> {
        // Mark each attempt before issuing a potentially ambiguous write.
        self.touched.iovcc = true;
        if !self.resources.iovcc().enable() {
            return Err(Fault::Enable(Iovcc));
        }
        self.delay(12_000)?;
        self.touched.vsp = true;
        if !self.resources.vsp().enable() {
            return Err(Fault::Enable(Vsp));
        }
        self.delay(12_000)?;
        self.touched.vsn = true;
        if !self.resources.vsn().enable() {
            return Err(Fault::Enable(Vsn));
        }
        self.delay(20_000)?;
        for (asserted, us) in [(false, 10_000), (true, 10_000), (false, 32_000)] {
            self.reset_hold = if asserted { 0 } else { us };
            self.set_reset(asserted)?;
            self.delay(us)?;
            self.reset_hold = 0;
        }
        Ok(())
    }

    /// Keep the supplies up if the panel commands or video stop failed.
    pub fn power_off_after_video_stop(mut self) -> Result<(), Fault> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> Result<(), Fault> {
        if !self.resources.backlight_off() {
            return Err(Fault::Backlight);
        }
        let asserted = self
            .resources
            .reset()
            .asserted()
            .ok_or(Fault::Unavailable(Reset))?;
        if !asserted {
            self.delay(self.reset_hold)?;
            self.set_reset(true)?;
        }
        // Never remove positive bias while negative bias may still be on.
        if self.touched.vsn {
            self.delay(10_000)?;
            if !self.resources.vsn().release() {
                return Err(Fault::Release(Vsn));
            }
        }
        if self.touched.vsp {
            self.delay(10_000)?;
            if !self.resources.vsp().release() {
                return Err(Fault::Release(Vsp));
            }
        }
        if self.touched.iovcc {
            self.delay(10_000)?;
            if !self.resources.iovcc().release() {
                return Err(Fault::Release(Iovcc));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;
    use std::vec::Vec;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Event {
        Set(Line, bool),
        Wait(u32),
    }
    use Event::*;

    const ON: [Event; 12] = [
        Set(Iovcc, true),
        Wait(12_000),
        Set(Vsp, true),
        Wait(12_000),
        Set(Vsn, true),
        Wait(20_000),
        Set(Reset, true),
        Wait(10_000),
        Set(Reset, false),
        Wait(10_000),
        Set(Reset, true),
        Wait(32_000),
    ];
    const OFF: [Event; 7] = [
        Set(Reset, false),
        Wait(10_000),
        Set(Vsn, false),
        Wait(10_000),
        Set(Vsp, false),
        Wait(10_000),
        Set(Iovcc, false),
    ];

    #[derive(Default)]
    struct Model {
        log: RefCell<Vec<Event>>,
        once: Option<usize>,
        second: Option<usize>,
        applied_on_error: bool,
        lost_write: bool,
    }

    impl Model {
        fn step(&self, event: Event) -> bool {
            let mut log = self.log.borrow_mut();
            let index = log.len();
            log.push(event);
            self.once != Some(index) && self.second != Some(index)
        }

        fn lines(&self) -> Pins<'_> {
            Pins {
                model: self,
                levels: [State::Low; 4],
                dark: true,
            }
        }
    }

    impl Timer for Model {
        fn now(&self) -> u32 {
            unreachable!()
        }

        fn delay(&self, us: u32) -> bool {
            self.step(Wait(us))
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum State {
        Low,
        High,
        SharedHigh,
        Unknown,
    }

    struct Pins<'a> {
        model: &'a Model,
        levels: [State; 4],
        dark: bool,
    }

    struct Output<'a, 'm>(&'a mut Pins<'m>, Line);

    impl Output<'_, '_> {
        fn state(&self) -> State {
            self.0.levels[self.1 as usize]
        }

        fn drive(&mut self, high: bool) -> bool {
            assert_eq!(self.state(), if high { State::Low } else { State::High });
            let model = self.0.model;
            let ok = model.step(Set(self.1, high));
            if ok || model.applied_on_error {
                self.0.levels[self.1 as usize] = if high { State::High } else { State::Low };
            }
            ok || model.lost_write
        }
    }

    impl Supply for Output<'_, '_> {
        fn ready(&mut self) -> bool {
            self.state() == State::Low || (self.1 == Iovcc && self.state() == State::SharedHigh)
        }

        fn enable(&mut self) -> bool {
            self.state() == State::SharedHigh || (self.drive(true) && self.state() == State::High)
        }

        fn release(&mut self) -> bool {
            match self.state() {
                State::High => self.drive(false) && self.state() == State::Low,
                State::SharedHigh | State::Low => true,
                State::Unknown => false,
            }
        }
    }

    impl ResetSignal for Output<'_, '_> {
        fn asserted(&mut self) -> Option<bool> {
            match self.state() {
                State::Low => Some(true),
                State::High => Some(false),
                _ => None,
            }
        }

        fn set_asserted(&mut self, asserted: bool) -> bool {
            self.drive(!asserted)
        }
    }

    impl PowerResources for Pins<'_> {
        fn iovcc(&mut self) -> impl Supply + '_ {
            Output(self, Iovcc)
        }

        fn vsp(&mut self) -> impl Supply + '_ {
            Output(self, Vsp)
        }

        fn vsn(&mut self) -> impl Supply + '_ {
            Output(self, Vsn)
        }

        fn reset(&mut self) -> impl ResetSignal + '_ {
            Output(self, Reset)
        }

        fn backlight_off(&mut self) -> bool {
            self.dark
        }
    }

    #[test]
    fn exact_power_pulse_and_shutdown_order() {
        let model = Model::default();
        let mut pins = model.lines();
        let panel = power_on(&mut pins, &model).unwrap();
        assert_eq!(*model.log.borrow(), ON);
        panel.power_off_after_video_stop().unwrap();
        assert_eq!(model.log.borrow()[ON.len()..], OFF);
        assert_eq!(pins.levels, [State::Low; 4]);
    }

    #[test]
    fn refuse_unowned_or_live_panel_before_any_write() {
        let model = Model::default();
        for line in [Reset, Iovcc, Vsp, Vsn] {
            for state in [State::Unknown, State::High, State::SharedHigh] {
                if state == State::SharedHigh && line == Iovcc {
                    continue;
                }
                let mut pins = model.lines();
                pins.levels[line as usize] = state;
                let err = power_on(&mut pins, &model).err().unwrap();
                assert_eq!(err.failed, Fault::Unavailable(line));
                assert_eq!(err.rollback, None);
            }
        }
        let mut pins = model.lines();
        pins.dark = false;
        assert_eq!(
            power_on(&mut pins, &model).err().unwrap().failed,
            Fault::Backlight
        );
        assert!(model.log.borrow().is_empty());
    }

    #[test]
    fn fixed_iovcc_survives_normal_and_failed_starts() {
        for fail in [false, true] {
            let model = Model {
                once: fail.then_some(4),
                ..Model::default()
            };
            let mut pins = model.lines();
            pins.levels[Iovcc as usize] = State::SharedHigh;
            let original = pins.levels;
            match power_on(&mut pins, &model) {
                Ok(panel) if !fail => panel.power_off_after_video_stop().unwrap(),
                Err(error) if fail => {
                    assert_eq!(error.failed, Fault::Delay(20_000));
                    assert_eq!(error.rollback, None);
                }
                _ => panic!("unexpected startup result"),
            }
            assert_eq!(pins.levels, original);
        }
    }

    #[test]
    fn rollback_every_start_failure_including_uncertain_writes() {
        for i in 0..ON.len() {
            // A write can be rejected, applied despite error, or acknowledged
            // without a physical change. A delay can fail independently.
            for (applied_on_error, lost_write) in [(false, false), (true, false), (false, true)] {
                let model = Model {
                    once: Some(i),
                    applied_on_error,
                    lost_write,
                    ..Model::default()
                };
                let mut pins = model.lines();
                let error = power_on(&mut pins, &model).err().unwrap();
                assert_eq!(error.rollback, None);
                assert_eq!(pins.levels, [State::Low; 4]);
                let log = model.log.borrow();
                assert_eq!(log[..=i], ON[..=i]);
                assert!(!log[i + 1..].iter().any(|e| matches!(e, Set(_, true))));
            }
        }
    }

    #[test]
    fn unconfirmed_shutdown_stops_before_touching_dependent_supplies() {
        for i in 0..OFF.len() {
            let model = Model {
                once: Some(ON.len() + i),
                ..Model::default()
            };
            let mut pins = model.lines();
            let panel = power_on(&mut pins, &model).unwrap();
            assert!(panel.power_off_after_video_stop().is_err());
            assert_eq!(model.log.borrow()[ON.len()..], OFF[..=i]);
        }
    }

    #[test]
    fn shutdown_requires_light_off_and_known_bias() {
        let model = Model::default();
        let mut pins = model.lines();
        let panel = power_on(&mut pins, &model).unwrap();
        panel.resources.dark = false;
        assert_eq!(panel.power_off_after_video_stop(), Err(Fault::Backlight));
        assert_eq!(*model.log.borrow(), ON);

        let model = Model::default();
        let mut pins = model.lines();
        let panel = power_on(&mut pins, &model).unwrap();
        panel.resources.levels[Vsn as usize] = State::Unknown;
        assert_eq!(
            panel.power_off_after_video_stop(),
            Err(Fault::Release(Vsn))
        );
        assert_eq!(
            model.log.borrow()[ON.len()..],
            [Set(Reset, false), Wait(10_000)]
        );
        assert_eq!(pins.levels[Vsp as usize], State::High);
    }

    #[test]
    fn report_failed_rollback_without_dropping_positive_bias() {
        for (second, rollback) in [(6, Fault::Delay(10_000)), (7, Fault::Release(Vsn))] {
            let model = Model {
                once: Some(5),
                second: Some(second),
                ..Model::default()
            };
            let mut pins = model.lines();
            let error = power_on(&mut pins, &model).err().unwrap();
            assert_eq!(error.failed, Fault::Delay(20_000));
            assert_eq!(error.rollback, Some(rollback));
            assert_eq!(pins.levels[..3], [State::High; 3]);
            assert_eq!(pins.levels[Reset as usize], State::Low);
        }
    }
}
