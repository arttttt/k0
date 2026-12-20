//! Opt-in RAM diagnostic. The caller has already selected stock fastboot
//! as the reset destination. Never return a live counter to an OS.
use super::Deadline;
use crate::drivers::{Registers, Timer};

const PTV: usize = 0;
const ENABLE: u32 = 1 << 31;
const PERIODIC: u32 = 1 << 30;
const QUARTER_SECOND: u32 = 250_000;
const CFG: usize = 0;
const STATUS: usize = 4;
const COMMAND: usize = 8;
const TIMER5: u32 = 5;
const PERIOD_SHIFT: u32 = 4;
const PMC_RESET: u32 = 1 << 15;
const START: u32 = 1;
const EXPIRATIONS: u32 = 3 << 12;
const COUNTER: u32 = 0xff << 4;
const SECOND: u32 = 1_000_000;
const PERIOD_SECONDS: u32 = 3;
const POLL_LIMIT: u32 = 100_000_000;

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
pub fn expire(
    timer5: &mut impl Registers,
    wdt: &mut impl Registers,
    clock: &impl Timer,
    service: bool,
) -> Failure {
    if timer5.read(PTV) & ENABLE != 0
        || wdt.read(CFG) != 0
        || wdt.read(STATUS) & (EXPIRATIONS | COUNTER) != 0
    {
        return Failure::Busy;
    }
    let period = ENABLE | PERIODIC | QUARTER_SECOND;
    timer5.write(PTV, period);
    if timer5.read(PTV) != period {
        return Failure::Clock;
    }
    let config = PMC_RESET | (PERIOD_SECONDS << PERIOD_SHIFT) | TIMER5;
    wdt.write(CFG, config);
    if wdt.read(CFG) != config {
        return Failure::Configure;
    }
    wdt.write(COMMAND, START);
    let start = clock.now();
    let mut deadline = Deadline::new(start, 2 * SECOND).unwrap();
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
    use super::*;
    use core::cell::Cell;
    #[derive(Default)]
    struct Bank {
        value: Cell<u32>,
        starts: Cell<u32>,
        lost: bool,
        moving: bool,
        status: Cell<u32>,
    }
    impl Registers for Bank {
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
                self.starts.set(self.starts.get() + 1);
            } else if !self.lost {
                self.value.set(v);
            }
        }
    }
    struct Clock(Cell<u32>);
    impl Timer for Clock {
        fn now(&self) -> u32 {
            let time = self.0.get();
            self.0.set(time.wrapping_add(100_000));
            time
        }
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
}
