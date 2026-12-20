//! Model-only cold path. The port retains the buses, gates and coherent
//! frame until the same light session and both links have stopped.
use super::{CABC, backlight::Session};
use k0::drivers::{
    Registers, Timer,
    backlight::lp8556::Pwm,
    display::{
        Frame,
        panel::sharp::lq079l1sx01::{self as sharp, PowerResources},
        tegra::{Mode, cold, command, prepare, startup, video},
    },
    i2c::Bus,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Occupied,
    CommandMode(prepare::Error),
    Power,
    Wake(sharp::commands::Error<command::Error>),
    Video(video::Error),
    Frame(cold::Error),
    Command(command::Error),
    Sleep(sharp::commands::Error<command::Error>),
    Shutdown,
}

pub struct Display<'a, D, A, B, M, T> {
    pub head: &'a mut D,
    pub left: &'a mut A,
    pub right: &'a mut B,
    pub calibration: &'a mut M,
    pub timer: &'a T,
    pub mode: Mode,
    pub ready: startup::Ready,
}

/// Unresolved hardware ownership requires a terminal stop. In particular
/// a caller may never receive its frame if the head might still fetch it.
impl<D: Registers, A: Registers, B: Registers, M: Registers, T: Timer> Display<'_, D, A, B, M, T> {
    pub fn exercise<G: Registers, P: Registers, I: Bus>(
        self,
        lines: &mut impl PowerResources,
        light: &mut Session<'_, '_, G, P, I, T>,
        pwm: Pwm,
        frame: &Frame<'_>,
        hold: impl FnOnce() -> bool,
        halt: fn(Error) -> !,
    ) -> Result<(), Error> {
        if !cold::idle(self.head) {
            return Err(Error::Occupied);
        }
        let mut commands = prepare::commands(
            self.calibration,
            self.left,
            self.right,
            self.timer,
            self.ready.timing,
        )
        .map_err(Error::CommandMode)?;
        let mut panel = match sharp::power_on(lines, self.timer) {
            Ok(panel) => panel,
            Err(start) => {
                if let Some(stop) = start.rollback
                    && stop.retry().is_err()
                {
                    halt(Error::Shutdown);
                }
                return Err(Error::Power);
            }
        };
        if let Err(e) = panel.wake(&mut commands, CABC) {
            halt(Error::Wake(e));
        }
        if !cold::idle(self.head) {
            halt(Error::Occupied);
        }
        if let Err(e) = video::start(self.left, self.right, self.timer, self.mode) {
            halt(Error::Video(e));
        }
        let result = match cold::present(
            self.head,
            self.timer,
            self.mode,
            self.ready.shift,
            frame,
            |event| light.on_frame(event, pwm, hold),
        ) {
            Ok(()) => Ok(()),
            Err(cold::Failure::NoPendingStop(e)) => Err(Error::Frame(e)),
            Err(cold::Failure::Pending(stop)) => {
                let cause = stop.cause;
                match stop.retry(self.timer, || light.retry_off().is_ok()) {
                    Ok(first) => Err(Error::Frame(first.unwrap_or(cause))),
                    Err(pending) => halt(Error::Frame(pending.cause)),
                }
            }
        };
        if !cold::idle(self.head) {
            halt(Error::Occupied);
        }
        if let Err(e) = video::stop(self.left, self.right, self.timer, self.mode) {
            halt(Error::Video(e));
        }
        let mut commands = match command::Commands::new(self.left, self.right, self.timer) {
            Ok(commands) => commands,
            Err(e) => halt(Error::Command(e)),
        };
        if let Err(e) = panel.sleep(&mut commands) {
            halt(Error::Sleep(e));
        }
        if let Err(stop) = panel.power_off_after_video_stop()
            && stop.retry().is_err()
        {
            halt(Error::Shutdown);
        }
        result
    }
}
