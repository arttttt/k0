//! Sharp LQ079L1SX01 short writes on both links, following the tested
//! Linux command order. No command may be sent over an active video link.
use super::Powered;
use crate::drivers::{Timer, display::panel::DisplayCommandSetWriter};

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Command(u8, E),
    Delay(u32),
}

type Step = (u8, Option<u8>, u32);

// MIPI DCS short writes, Sharp LCY-W13Z51 and the Linux LP sequence.
const ENTER_SLEEP: u8 = 0x10;
const EXIT_SLEEP: u8 = 0x11;
const DISPLAY_OFF: u8 = 0x28;
const DISPLAY_ON: u8 = 0x29;
const WRITE_BRIGHTNESS: u8 = 0x51;
const WRITE_CONTROL_DISPLAY: u8 = 0x53;
const WRITE_CABC: u8 = 0x55;
const BRIGHTNESS_CONTROL: u8 = 1 << 5;
const DIMMING: u8 = 1 << 3;
const BACKLIGHT: u8 = 1 << 2;

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Cabc {
    Off = 0,
    On = 2,
}

fn wake_sequence(cabc: Cabc) -> [Step; 5] {
    const CONTROL: u8 = BRIGHTNESS_CONTROL | DIMMING | BACKLIGHT;
    [
        (EXIT_SLEEP, None, 120_000),
        (WRITE_BRIGHTNESS, Some(u8::MAX), 0),
        (WRITE_CABC, Some(cabc as u8), 0),
        (WRITE_CONTROL_DISPLAY, Some(CONTROL), 0),
        (DISPLAY_ON, None, 150_000),
    ]
}

const OFF: [Step; 2] = [(DISPLAY_OFF, None, 100_000), (ENTER_SLEEP, None, 150_000)];

fn send<D: DisplayCommandSetWriter>(
    io: &mut D,
    timer: &impl Timer,
    commands: &[Step],
) -> Result<(), Error<D::Error>> {
    for &(opcode, parameter, wait) in commands {
        io.write(opcode, parameter)
            .map_err(|e| Error::Command(opcode, e))?;
        if wait != 0 && !timer.delay(wait) {
            return Err(Error::Delay(wait));
        }
    }
    Ok(())
}

impl<L, T: Timer> Powered<'_, L, T> {
    /// Run once after reset and before video. A partial failure requires
    /// recovery of both links, even if only one host reported the fault.
    pub fn wake<D: DisplayCommandSetWriter>(
        &mut self,
        commands: &mut D,
        cabc: Cabc,
    ) -> Result<(), Error<D::Error>> {
        send(commands, self.timer, &wake_sequence(cabc))
    }

    /// The caller has stopped video and turned off the external light.
    /// Keep the supplies up if the link or settling interval fails.
    pub fn sleep<D: DisplayCommandSetWriter>(
        &mut self,
        commands: &mut D,
    ) -> Result<(), Error<D::Error>> {
        send(commands, self.timer, &OFF)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;
    use std::vec::Vec;

    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    enum Event {
        Write(u8, Option<u8>),
        Wait(u32),
    }

    use Event::*;
    struct Model {
        fail: usize,
        log: RefCell<Vec<Event>>,
    }

    impl Model {
        fn step(&self, event: Event) -> bool {
            let mut log = self.log.borrow_mut();
            log.push(event);
            self.fail != log.len()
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

    impl DisplayCommandSetWriter for &Model {
        type Error = ();

        fn write(&mut self, opcode: u8, parameter: Option<u8>) -> Result<(), ()> {
            self.step(Write(opcode, parameter)).then_some(()).ok_or(())
        }
    }

    #[test]
    fn exact_order_and_no_further_commands_after_failure() {
        // Linux ordering with the Sharp table 15 CABC-on parameter.
        let expected = [
            Write(0x11, None),
            Wait(120_000),
            Write(0x51, Some(255)),
            Write(0x55, Some(2)),
            Write(0x53, Some(44)),
            Write(0x29, None),
            Wait(150_000),
            Write(0x28, None),
            Wait(100_000),
            Write(0x10, None),
            Wait(150_000),
        ];
        for fail in 0..=expected.len() {
            let model = Model {
                fail,
                log: RefCell::default(),
            };
            let mut bus = &model;
            let result = send(&mut bus, &model, &wake_sequence(Cabc::On))
                .and_then(|_| send(&mut bus, &model, &OFF));
            let (length, outcome) = match fail {
                0 => (expected.len(), Ok(())),
                n => match expected[n - 1] {
                    Write(cmd, _) => (n, Err(Error::Command(cmd, ()))),
                    Wait(us) => (n, Err(Error::Delay(us))),
                },
            };
            assert_eq!(result, outcome);
            assert_eq!(*model.log.borrow(), expected[..length]);
        }
    }
}
