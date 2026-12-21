//! Tegra K1 TRM 7.7–7.10. Only the trial model supplies these two banks.
//! The caller owns WDT0 and TMR5 exclusively, with a 1 MHz timer reference.
use crate::drivers::Registers;

const PTV: usize = 0;
const ENABLE: u32 = 1 << 31;
const PERIODIC: u32 = 1 << 30;
// Match the Linux reload field. The hardware counts reload + 1 microseconds.
const RELOAD: u32 = 250_000;
const CFG: usize = 0;
const PMC_TO_CAR: u32 = 1 << 15;
const PERIOD_SHIFT: u32 = 4;
const TIMER5: u32 = 5;
const STATUS: usize = 4;
const ENABLED: u32 = 1;
const COMMAND: usize = 8;
const START: u32 = 1;
const MS_PER_SECOND: u32 = 1000;

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// No START issued. Caller still owns the inactive pair.
    Inactive,
    /// Ownership or activation is uncertain. No OS handoff is permitted.
    Uncertain,
}

pub fn available(timer5: &impl Registers, wdt0: &impl Registers) -> bool {
    timer5.read(PTV) == 0 && wdt0.read(CFG) == 0 && wdt0.read(STATUS) & ENABLED == 0
}

/// Validate before committing a durable trial attempt.
pub fn supports_period(period_ms: u32) -> bool {
    period_ms.is_multiple_of(MS_PER_SECOND) && (1..=255).contains(&(period_ms / MS_PER_SECOND))
}

/// Four expirations, each after 'seconds' ticks of the quarter-second timer.
/// A successful return transfers a running counter, without an extra ping.
pub fn start(
    timer5: &mut impl Registers,
    wdt0: &mut impl Registers,
    period_ms: u32,
) -> Result<(), Failure> {
    if !available(timer5, wdt0) {
        return Err(Failure::Uncertain);
    }
    let seconds = period_ms / MS_PER_SECOND;
    if !supports_period(period_ms) {
        return Err(Failure::Inactive);
    }
    let tick = ENABLE | PERIODIC | RELOAD;
    let config = PMC_TO_CAR | (seconds << PERIOD_SHIFT) | TIMER5;
    timer5.write(PTV, tick);
    if timer5.read(PTV) == tick {
        wdt0.write(CFG, config);
        if wdt0.read(CFG) == config {
            wdt0.write(COMMAND, START);
            let status = wdt0.read(STATUS);
            return if status != u32::MAX && status & ENABLED != 0 {
                Ok(())
            } else {
                Err(Failure::Uncertain)
            };
        }
        wdt0.write(CFG, 0);
    }
    timer5.write(PTV, 0);
    Err(if available(timer5, wdt0) {
        Failure::Inactive
    } else {
        Failure::Uncertain
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[derive(Default)]
    struct Bank {
        config: Cell<u32>,
        status: Cell<u32>,
        commands: Cell<u32>,
        drop_config: bool,
    }

    impl Registers for Bank {
        fn read(&self, reg: usize) -> u32 {
            match reg {
                CFG => self.config.get(),
                STATUS => self.status.get(),
                _ => panic!(),
            }
        }

        fn write(&self, reg: usize, value: u32) {
            match reg {
                CFG if !self.drop_config => self.config.set(value),
                CFG => {}
                COMMAND if value == START => self.commands.set(self.commands.get() + 1),
                _ => panic!(),
            }
        }
    }

    #[test]
    fn ambiguous_start_never_allows_fallback() {
        let mut timer = Bank::default();
        let mut wdt = Bank::default();
        assert_eq!(start(&mut timer, &mut wdt, 30_000), Err(Failure::Uncertain));
        assert_eq!(wdt.commands.get(), 1);
        assert!(!available(&timer, &wdt));
    }

    #[test]
    fn invalid_period_or_failed_timer_never_starts() {
        let mut timer = Bank::default();
        let mut wdt = Bank::default();
        assert!(supports_period(1000) && supports_period(255_000));
        for ms in [0, 999, 1500, 12_500, 256_000, 300_000] {
            assert!(!supports_period(ms));
            assert_eq!(start(&mut timer, &mut wdt, ms), Err(Failure::Inactive));
        }
        timer.drop_config = true;
        assert_eq!(start(&mut timer, &mut wdt, 30_000), Err(Failure::Inactive));
        assert!(available(&timer, &wdt));
        assert_eq!(wdt.commands.get(), 0);
    }

    #[test]
    fn active_watchdog_is_never_reprogrammed() {
        let mut timer = Bank::default();
        let mut wdt = Bank::default();
        wdt.status.set(ENABLED);
        assert!(!available(&timer, &wdt));
        assert_eq!(start(&mut timer, &mut wdt, 30_000), Err(Failure::Uncertain));
        assert_eq!(timer.config.get(), 0);
        assert_eq!(wdt.commands.get(), 0);
    }
}
