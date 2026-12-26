//! Protocols use only the register and time capabilities they need.

#[cfg(feature = "panel")]
pub mod backlight;
pub mod clock;
#[cfg(feature = "display")]
pub mod display;
#[cfg(any(feature = "display", feature = "sd"))]
pub mod gpio;
#[cfg(any(feature = "panel", feature = "storage"))]
pub mod i2c;
#[cfg(any(feature = "verify", feature = "ram-info"))]
pub mod memory;
#[cfg(feature = "storage")]
pub mod mmc;
#[cfg(any(feature = "panel", feature = "storage"))]
pub mod pmic;
#[cfg(feature = "panel")]
pub mod power;
#[cfg(feature = "handoff")]
pub mod reset;
#[cfg(feature = "trial-model")]
pub mod watchdog;

pub trait Registers {
    fn read(&self, offset: usize) -> u32;
    fn write(&self, offset: usize, value: u32);
}

pub(crate) const WAIT_WINDOW_MS: u16 = 100;
pub(crate) const WAIT_WINDOW_US: u32 = WAIT_WINDOW_MS as u32 * 1_000;
const WAIT_POLLS: usize = 2_000_000;

pub trait Timer {
    fn now(&self) -> u32;

    fn delay(&self, us: u32) -> bool {
        let start = self.now();
        // Keep a second bound in case the hardware counter stops.
        (0..1_000_000).any(|_| self.now().wrapping_sub(start) >= us)
    }

    fn wait(&self, mut ready: impl FnMut() -> bool) -> bool {
        let start = self.now();
        for _ in 0..WAIT_POLLS {
            if ready() {
                return true;
            }
            if self.now().wrapping_sub(start) >= WAIT_WINDOW_US {
                break;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Counter(Cell<u32>);
    impl Timer for Counter {
        fn now(&self) -> u32 {
            let time = self.0.get();
            self.0.set(time.wrapping_add(1000));
            time
        }
    }

    #[test]
    fn stopped_counter_terminates_at_the_poll_limit() {
        struct Stopped;
        impl Timer for Stopped {
            fn now(&self) -> u32 {
                0
            }
        }
        let mut polls = 0;
        assert!(!Stopped.wait(|| {
            polls += 1;
            assert!(polls <= WAIT_POLLS);
            false
        }));
        assert_eq!(polls, WAIT_POLLS);
    }

    #[test]
    fn waits_survive_timer_wrap() {
        let timer = Counter(Cell::new(u32::MAX - 500));
        assert!(timer.delay(2000));
        assert_eq!(timer.0.get(), 2499);
        assert!(timer.wait(|| true));
        assert!(!timer.wait(|| false));
    }
}
