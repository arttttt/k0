//! Opt-in RAM experiment: run the pair and wait for the hardware reset.
//! The caller has already selected stock fastboot as the reset destination.
//! Never return a live counter to an OS.
use super::{CFG, COMMAND, COUNTER, EXPIRATIONS, PTV, START, STATUS, TICK, config, idle};
use crate::drivers::{Registers, Timer};

const SECOND: u32 = 1_000_000;
const PERIOD_SECONDS: u32 = 3;
const POLL_LIMIT: u32 = 100_000_000;

/// Permits a ping only within `limit_us` of the start. Once that budget is
/// missed or the board suspends, a live feeder cannot extend it.
struct Deadline {
    start: u32,
    limit_us: u32,
    stopped: bool,
}

impl Deadline {
    fn new(start: u32, limit_us: u32) -> Self {
        Self {
            start,
            limit_us,
            stopped: false,
        }
    }

    fn may_service(&mut self, now: u32, suspended: bool) -> bool {
        self.stopped |= suspended || now.wrapping_sub(self.start) >= self.limit_us;
        !self.stopped
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Busy,
    Clock,
    Configure,
    NoProgress,
    DidNotReset,
}

/// Only for an exclusive, quiescent WDT0/TIMER5 pair. On any return
/// the caller must perform a software reset or halt without entering Linux.
///
/// The one optional ping falls between one and two seconds after the start.
/// The hardware expires three seconds after the last start, well inside the
/// nine seconds this function waits before it gives up.
pub fn expire(
    timer5: &mut impl Registers,
    wdt: &mut impl Registers,
    clock: &impl Timer,
    service: bool,
) -> Failure {
    if !idle(timer5, wdt) {
        return Failure::Busy;
    }
    timer5.write(PTV, TICK);
    if timer5.read(PTV) != TICK {
        return Failure::Clock;
    }
    let setting = config(PERIOD_SECONDS);
    wdt.write(CFG, setting);
    if wdt.read(CFG) != setting {
        return Failure::Configure;
    }
    wdt.write(COMMAND, START);
    let start = clock.now();
    let mut deadline = Deadline::new(start, 2 * SECOND);
    let mut pinged = false;
    let mut advanced = false;
    let mut previous = wdt.read(STATUS);
    for _ in 0..POLL_LIMIT {
        let now = clock.now();
        let delta = now.wrapping_sub(start);
        let status = wdt.read(STATUS);
        if status == u32::MAX {
            return Failure::NoProgress;
        }
        advanced |= (status ^ previous) & (COUNTER | EXPIRATIONS) != 0;
        previous = status;
        if service && !pinged && advanced && delta >= SECOND && deadline.may_service(now, false) {
            wdt.write(COMMAND, START);
            pinged = true;
        }
        // Separate the bounded software fallback from hardware expiry.
        if delta >= 9 * SECOND {
            break;
        }
    }
    if advanced {
        Failure::DidNotReset
    } else {
        Failure::NoProgress
    }
}

#[cfg(test)]
mod tests {
    use super::super::ENABLED;
    use super::*;
    use core::cell::Cell;

    #[derive(Default)]
    struct Bank<'a> {
        value: Cell<u32>,
        starts: Cell<u32>,
        lost: bool,
        moving: bool,
        status: Cell<u32>,
        clock: Option<&'a Cell<u32>>,
        started_at: [Cell<u32>; 2],
    }
    impl Registers for Bank<'_> {
        fn read(&self, reg: usize) -> u32 {
            if reg == STATUS {
                if self.moving && self.starts.get() != 0 {
                    self.status.set(self.status.get() + 16);
                }
                self.status.get()
            } else {
                self.value.get()
            }
        }
        fn write(&self, reg: usize, v: u32) {
            if reg == COMMAND {
                assert_eq!(v, 1);
                if let Some(clock) = self.clock {
                    self.started_at[self.starts.get() as usize].set(clock.get());
                }
                self.starts.set(self.starts.get() + 1);
            } else if !self.lost {
                self.value.set(v);
            }
        }
    }
    const STEP: u32 = 100_000;
    struct Clock(Cell<u32>);
    impl Timer for Clock {
        fn now(&self) -> u32 {
            let time = self.0.get();
            self.0.set(time.wrapping_add(STEP));
            time
        }
    }

    #[test]
    fn stall_suspend_and_wrap_do_not_renew_a_lease() {
        let mut d = Deadline::new(u32::MAX - 4, 10);
        assert!(d.may_service(4, false));
        assert!(!d.may_service(5, false));
        assert!(!d.may_service(0, false));
        let mut d = Deadline::new(0, 100);
        assert!(!d.may_service(1, true));
        assert!(!d.may_service(2, false));
    }

    #[test]
    fn busy_and_unconfirmed_counters_never_get_a_ping() {
        for expected in [
            Failure::Busy,
            Failure::Clock,
            Failure::Configure,
            Failure::NoProgress,
            Failure::DidNotReset,
        ] {
            let mut timer = Bank {
                lost: expected == Failure::Clock,
                ..Bank::default()
            };
            let mut wdt = Bank {
                moving: expected == Failure::DidNotReset,
                lost: expected == Failure::Configure,
                ..Bank::default()
            };
            if expected == Failure::Busy {
                wdt.value.set(5);
            }
            assert_eq!(
                expire(&mut timer, &mut wdt, &Clock(Cell::new(u32::MAX)), true),
                expected
            );
            assert_eq!(
                wdt.starts.get(),
                match expected {
                    Failure::DidNotReset => 2,
                    Failure::NoProgress => 1,
                    _ => 0,
                }
            );
            if expected == Failure::Busy {
                assert_eq!(timer.value.get(), 0);
            }
            if expected == Failure::DidNotReset {
                assert_eq!(wdt.value.get(), 0x8035);
                assert_eq!(timer.value.get(), 0xc003_d090);
            }
        }
    }

    #[test]
    fn an_enabled_watchdog_is_busy_even_without_a_setting() {
        let mut timer = Bank::default();
        let mut wdt = Bank::default();
        wdt.status.set(ENABLED);
        let clock = Clock(Cell::new(0));
        assert_eq!(expire(&mut timer, &mut wdt, &clock, true), Failure::Busy);
        assert_eq!((timer.value.get(), wdt.value.get()), (0, 0));
        assert_eq!(wdt.starts.get(), 0);
    }

    #[test]
    fn the_wait_outlasts_the_period_after_the_last_start() {
        for service in [false, true] {
            let clock = Clock(Cell::new(0));
            let mut timer = Bank::default();
            let mut wdt = Bank {
                moving: true,
                clock: Some(&clock.0),
                ..Bank::default()
            };
            assert_eq!(
                expire(&mut timer, &mut wdt, &clock, service),
                Failure::DidNotReset
            );
            assert_eq!(wdt.starts.get(), 1 + u32::from(service));
            // The clock already points one step past the sample it returned.
            let last = wdt.started_at[usize::from(service)].get();
            if service {
                assert!((SECOND..2 * SECOND).contains(&(last - STEP)));
            }
            assert!(clock.0.get() - last > PERIOD_SECONDS * SECOND);
        }
    }
}
