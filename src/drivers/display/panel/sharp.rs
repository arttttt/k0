//! Sharp LQ079L1SX01 cold power sequence, LCY-W13Z51 tables 16 and 17.
//! The transport owns DCS and video. This driver never enables the light.
use crate::drivers::Timer;

pub mod dcs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Avdd,
    Vddio,
    Vsp,
    Vsn,
    /// Physical level. Low asserts the active-low reset.
    Reset,
}

use Line::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Known levels under exclusive control for the entire borrow.
    Low,
    High,
    /// Another owner guarantees a stable supply throughout the borrow.
    SharedHigh,
    /// A level or grant that cannot be established.
    Unknown,
}

/// A board provider holds the grants and keeps the backlight disabled.
/// A failed write may have reached the hardware. Always sample actual levels.
pub trait Lines {
    /// True only when the light is confirmed off.
    fn backlight_off(&mut self) -> bool;
    fn state(&mut self, line: Line) -> State;
    fn drive(&mut self, line: Line, high: bool) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Backlight,
    Unavailable(Line),
    Drive(Line, bool),
    Delay(u32),
}

#[derive(Debug, PartialEq, Eq)]
pub struct StartError {
    pub failed: Fault,
    /// A second failure during cleanup leaves the panel state unresolved.
    pub rollback: Option<Fault>,
}

// Linux's Mocha sequence leaves margin over the 10/10/20 ms minima.
const SUPPLIES: [(Line, u32); 4] = [(Avdd, 0), (Vddio, 12_000), (Vsp, 12_000), (Vsn, 20_000)];

/// The caller must stop video before powering down. Drop cannot establish
/// that condition and must never cut power to a streaming panel.
#[must_use = "finish the panel protocol and call power_off_after_video_stop"]
pub struct Powered<'a, L, T> {
    lines: &'a mut L,
    timer: &'a T,
    touched: [bool; 4],
    reset_hold: u32,
}

/// Only for an idle panel. No transition is permitted until all five
/// line grants and the backlight state are known.
pub fn power_on<'a, L: Lines, T: Timer>(
    lines: &'a mut L,
    timer: &'a T,
) -> Result<Powered<'a, L, T>, StartError> {
    let refused = |failed| StartError {
        failed,
        rollback: None,
    };
    if !lines.backlight_off() {
        return Err(refused(Fault::Backlight));
    }
    if lines.state(Reset) != State::Low {
        return Err(refused(Fault::Unavailable(Reset)));
    }
    let mut shared = [false; 4];
    for (i, (line, _)) in SUPPLIES.into_iter().enumerate() {
        match lines.state(line) {
            State::Low => {}
            State::SharedHigh if matches!(line, Avdd | Vddio) => shared[i] = true,
            _ => return Err(refused(Fault::Unavailable(line))),
        }
    }
    let mut panel = Powered {
        lines,
        timer,
        touched: [false; 4],
        reset_hold: 0,
    };
    if let Err(failed) = panel.start(shared) {
        return Err(StartError {
            failed,
            rollback: panel.shutdown().err(),
        });
    }
    Ok(panel)
}

impl<L: Lines, T: Timer> Powered<'_, L, T> {
    fn delay(&self, us: u32) -> Result<(), Fault> {
        if us == 0 || self.timer.delay(us) {
            Ok(())
        } else {
            Err(Fault::Delay(us))
        }
    }

    fn set(&mut self, line: Line, high: bool) -> Result<(), Fault> {
        let accepted = self.lines.drive(line, high);
        let expected = if high { State::High } else { State::Low };
        if self.lines.state(line) != expected || !accepted {
            return Err(Fault::Drive(line, high));
        }
        Ok(())
    }

    fn start(&mut self, shared: [bool; 4]) -> Result<(), Fault> {
        for (i, (line, settle)) in SUPPLIES.into_iter().enumerate() {
            if !shared[i] {
                // Include an ambiguous write in the rollback check.
                self.touched[i] = true;
                self.set(line, true)?;
            }
            self.delay(settle)?;
        }
        for (high, us) in [(true, 10_000), (false, 10_000), (true, 32_000)] {
            self.reset_hold = if high { us } else { 0 };
            self.set(Reset, high)?;
            self.delay(us)?;
            self.reset_hold = 0;
        }
        Ok(())
    }

    /// Call after display off, sleep in, the transport's settling delays
    /// and confirmed video stop. An error requires retaining the supplies.
    pub fn power_off_after_video_stop(mut self) -> Result<(), Fault> {
        self.shutdown()
    }

    fn needs_low(&mut self, line: Line) -> Result<bool, Fault> {
        match self.lines.state(line) {
            State::Low => Ok(false),
            State::High => Ok(true),
            _ => Err(Fault::Unavailable(line)),
        }
    }

    fn shutdown(&mut self) -> Result<(), Fault> {
        if !self.lines.backlight_off() {
            return Err(Fault::Backlight);
        }
        if self.needs_low(Reset)? {
            // A failed high pulse may have started. Give it its full width.
            self.delay(self.reset_hold)?;
            self.set(Reset, false)?;
        }
        // Stop on any uncertain transition. In particular VSP must stay
        // powered until VSN is confirmed off.
        for (i, (line, _)) in SUPPLIES.into_iter().enumerate().rev() {
            if !self.touched[i] || !self.needs_low(line)? {
                continue;
            }
            if line != Avdd {
                self.delay(10_000)?;
            }
            self.set(line, false)?;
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

    const ON: [Event; 13] = [
        Set(Avdd, true),
        Set(Vddio, true),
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
    const OFF: [Event; 8] = [
        Set(Reset, false),
        Wait(10_000),
        Set(Vsn, false),
        Wait(10_000),
        Set(Vsp, false),
        Wait(10_000),
        Set(Vddio, false),
        Set(Avdd, false),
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
                levels: [State::Low; 5],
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

    struct Pins<'a> {
        model: &'a Model,
        levels: [State; 5],
        dark: bool,
    }

    impl Lines for Pins<'_> {
        fn backlight_off(&mut self) -> bool {
            self.dark
        }

        fn state(&mut self, line: Line) -> State {
            self.levels[line as usize]
        }

        fn drive(&mut self, line: Line, high: bool) -> bool {
            // Catch any write to a borrowed rail or an untouched step.
            assert_eq!(
                self.state(line),
                if high { State::Low } else { State::High }
            );
            let ok = self.model.step(Set(line, high));
            if ok || self.model.applied_on_error {
                self.levels[line as usize] = if high { State::High } else { State::Low };
            }
            ok || self.model.lost_write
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
        assert_eq!(pins.levels, [State::Low; 5]);
    }

    #[test]
    fn refuse_unowned_or_live_panel_before_any_write() {
        let model = Model::default();
        for line in [Reset, Avdd, Vddio, Vsp, Vsn] {
            for state in [State::Unknown, State::High, State::SharedHigh] {
                if state == State::SharedHigh && matches!(line, Avdd | Vddio) {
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
    fn keep_shared_rails_on_during_normal_and_failed_starts() {
        for shared in [[true, false], [false, true], [true, true]] {
            for fail in [false, true] {
                let model = Model {
                    // Fail the wait after both bias supplies have risen.
                    once: fail.then_some(6 - shared.iter().filter(|&&b| b).count()),
                    ..Model::default()
                };
                let mut pins = model.lines();
                for (i, active) in shared.into_iter().enumerate() {
                    if active {
                        pins.levels[i] = State::SharedHigh;
                    }
                }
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
                assert_eq!(pins.levels, [State::Low; 5]);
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
        panel.lines.dark = false;
        assert_eq!(panel.power_off_after_video_stop(), Err(Fault::Backlight));
        assert_eq!(*model.log.borrow(), ON);

        let model = Model::default();
        let mut pins = model.lines();
        let panel = power_on(&mut pins, &model).unwrap();
        panel.lines.levels[Vsn as usize] = State::Unknown;
        assert_eq!(
            panel.power_off_after_video_stop(),
            Err(Fault::Unavailable(Vsn))
        );
        assert_eq!(model.log.borrow()[ON.len()..], [Set(Reset, false)]);
        assert_eq!(pins.state(Vsp), State::High);
    }

    #[test]
    fn report_failed_rollback_without_dropping_positive_bias() {
        for (second, rollback) in [(7, Fault::Delay(10_000)), (8, Fault::Drive(Vsn, false))] {
            let model = Model {
                once: Some(6),
                second: Some(second),
                ..Model::default()
            };
            let mut pins = model.lines();
            let error = power_on(&mut pins, &model).err().unwrap();
            assert_eq!(error.failed, Fault::Delay(20_000));
            assert_eq!(error.rollback, Some(rollback));
            assert_eq!(pins.levels[..4], [State::High; 4]);
            assert_eq!(pins.state(Reset), State::Low);
        }
    }
}
