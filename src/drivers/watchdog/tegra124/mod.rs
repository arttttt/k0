//! Tegra K1 TRM 7.7–7.10. One register map for TMR5 and WDT0, shared by
//! two contracts which never hold the pair at the same time:
//!
//! - `start` hands a running counter to the operating system.
//! - `diagnostic::expire` is a terminal experiment. Its counter never
//!   reaches an operating system.
//!
//! Each refuses a pair which is already in use.
use crate::drivers::Registers;

// TMR5.
const PTV: usize = 0;
const ENABLE: u32 = 1 << 31;
const PERIODIC: u32 = 1 << 30;
// Match the Linux reload field. The hardware counts reload + 1 microseconds.
const RELOAD: u32 = 250_000;
const TICK: u32 = ENABLE | PERIODIC | RELOAD;

// WDT0.
const CFG: usize = 0;
const STATUS: usize = 4;
const COMMAND: usize = 8;
const TIMER5: u32 = 5;
const PERIOD_SHIFT: u32 = 4;
const PMC_TO_CAR: u32 = 1 << 15;
const ENABLED: u32 = 1;
const COUNTER: u32 = 0xff << 4;
const EXPIRATIONS: u32 = 3 << 12;
const START: u32 = 1;

/// Reset through the PMC after four periods of `seconds` quarter seconds.
fn config(seconds: u32) -> u32 {
    PMC_TO_CAR | (seconds << PERIOD_SHIFT) | TIMER5
}

/// The timer is stopped and the watchdog was neither set up nor run.
fn idle(timer5: &impl Registers, wdt0: &impl Registers) -> bool {
    timer5.read(PTV) & ENABLE == 0
        && wdt0.read(CFG) == 0
        && wdt0.read(STATUS) & (ENABLED | COUNTER | EXPIRATIONS) == 0
}

#[cfg(feature = "wdt-probe")]
pub mod diagnostic;
#[cfg(feature = "trial-model")]
mod handoff;
#[cfg(feature = "trial-model")]
pub use handoff::{Failure, available, start, supports_period};

#[cfg(all(test, feature = "trial-model", feature = "wdt-probe"))]
mod tests {
    use super::*;
    use crate::drivers::Timer;
    use core::cell::Cell;

    /// Keeps its setting and runs once started.
    #[derive(Default)]
    struct Bank {
        setting: Cell<u32>,
        status: Cell<u32>,
        writes: Cell<u32>,
    }

    impl Registers for Bank {
        fn read(&self, reg: usize) -> u32 {
            if reg == STATUS {
                self.status.get()
            } else {
                self.setting.get()
            }
        }

        fn write(&self, reg: usize, value: u32) {
            self.writes.set(self.writes.get() + 1);
            if reg == COMMAND {
                self.status.set(ENABLED);
            } else {
                self.setting.set(value);
            }
        }
    }

    struct Clock(Cell<u32>);

    impl Timer for Clock {
        fn now(&self) -> u32 {
            let time = self.0.get();
            self.0.set(time.wrapping_add(1_000_000));
            time
        }
    }

    #[test]
    fn neither_contract_takes_a_pair_held_by_the_other() {
        let clock = Clock(Cell::new(0));
        // After a handoff the experiment must not touch either bank.
        let (mut timer, mut wdt) = (Bank::default(), Bank::default());
        assert_eq!(start(&mut timer, &mut wdt, 30_000), Ok(()));
        assert_eq!((timer.setting.get(), wdt.setting.get()), (TICK, config(30)));
        let writes = (timer.writes.get(), wdt.writes.get());
        assert_eq!(
            diagnostic::expire(&mut timer, &mut wdt, &clock, true),
            diagnostic::Failure::Busy
        );
        assert_eq!((timer.writes.get(), wdt.writes.get()), writes);

        // The experiment leaves a running counter. No handoff adopts it.
        let (mut timer, mut wdt) = (Bank::default(), Bank::default());
        diagnostic::expire(&mut timer, &mut wdt, &clock, false);
        let writes = (timer.writes.get(), wdt.writes.get());
        assert!(!available(&timer, &wdt));
        assert_eq!(
            start(&mut timer, &mut wdt, 30_000),
            Err(Failure::Uncertain)
        );
        assert_eq!((timer.writes.get(), wdt.writes.get()), writes);
    }
}
