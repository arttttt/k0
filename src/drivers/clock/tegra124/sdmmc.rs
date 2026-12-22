//! Tegra124 CLK_SOURCE_SDMMC*_0, t12x/arclk_rst.h.
//! Only the validated SDMMC4 route can lend a programmable source.
use super::{PLLP_OUT0_HZ, PllP, SDMMC_PLLP_51MHZ, SDMMC4_SOURCE};
use crate::drivers::{Registers, Timer, clock::SdmmcClock};

// CLK_SOURCE_SDMMC4_0.SDMMC4_CLK_DIVISOR (7:0), selector zero = PLLP_OUT0.
// Only integral ratios are used. Keep the two qualified points closed.
#[derive(Clone, Copy)]
pub(super) enum Point {
    Entry = 8,
    Transfer = 5,
}

impl Point {
    pub(super) const fn encoded(self) -> u32 {
        2 * (self as u32 - 1)
    }
    pub(super) const fn hz(self) -> u32 {
        PLLP_OUT0_HZ / self as u32
    }
}

pub struct Source<'a, R, T> {
    car: &'a mut R,
    timer: &'a T,
}

impl<'a, R: Registers, T: Timer> Source<'a, R, T> {
    pub fn sdmmc4(car: &'a mut R, timer: &'a T) -> Self {
        Self { car, timer }
    }

    pub fn entry_selected(&self) -> bool {
        self.car.read(SDMMC4_SOURCE) == SDMMC_PLLP_51MHZ
    }

    fn program(&self, point: Point) -> bool {
        const SOURCE_SETTLE_US: u32 = 2;
        self.car.write(SDMMC4_SOURCE, point.encoded());
        self.car.read(SDMMC4_SOURCE) == point.encoded()
            && self.timer.delay(SOURCE_SETTLE_US)
            && PllP::read(self.car).fixed_rate()
    }
}

impl<R: Registers, T: Timer> SdmmcClock for Source<'_, R, T> {
    fn ready(&self) -> bool {
        self.entry_selected() && PllP::read(self.car).fixed_rate()
    }
    fn transfer_hz(&self) -> u32 {
        // PLLP /5 stays in the entry DVFS column without a new voltage vote.
        Point::Transfer.hz()
    }
    fn enable_transfer(&self) -> bool {
        self.program(Point::Transfer)
    }
    fn restore(&self) -> bool {
        // The only permitted entry value was checked before the first write.
        self.program(Point::Entry)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ENABLE, LOCK, LOCK_ENABLE, PLLP_BASE, PLLP_MISC};
    use super::*;
    use core::cell::Cell;

    const ENTRY_CODE: u32 = 14;
    const TRANSFER_CODE: u32 = 8;
    const ENTRY_HZ: u32 = 51_000_000;
    const TRANSFER_HZ: u32 = 81_600_000;

    #[test]
    fn qualified_pllp_points() {
        assert_eq!(
            (Point::Entry.encoded(), Point::Entry.hz()),
            (ENTRY_CODE, ENTRY_HZ)
        );
        assert_eq!(
            (Point::Transfer.encoded(), Point::Transfer.hz()),
            (TRANSFER_CODE, TRANSFER_HZ)
        );
    }

    struct Car {
        source: Cell<u32>,
        lost: Cell<bool>,
        lock: Cell<bool>,
    }
    impl Registers for Car {
        fn read(&self, reg: usize) -> u32 {
            match reg {
                PLLP_BASE => ENABLE | if self.lock.get() { LOCK } else { 0 },
                PLLP_MISC => LOCK_ENABLE,
                SDMMC4_SOURCE => self.source.get(),
                _ => panic!("unrelated CAR read"),
            }
        }
        fn write(&self, reg: usize, value: u32) {
            assert_eq!(reg, SDMMC4_SOURCE);
            if !self.lost.replace(false) {
                self.source.set(value);
            }
        }
    }

    struct Counter(Cell<u32>);
    impl Timer for Counter {
        fn now(&self) -> u32 {
            let t = self.0.get();
            self.0.set(t + 1);
            t
        }
    }

    #[test]
    fn source_checks_readback_and_lock_on_entry_and_recovery() {
        let mut car = Car {
            source: Cell::new(ENTRY_CODE),
            lost: Cell::new(true),
            lock: Cell::new(true),
        };
        let counter = Counter(Cell::new(0));
        let source = Source::sdmmc4(&mut car, &counter);
        assert!(source.ready());
        assert!(!source.enable_transfer());
        assert!(source.ready());
        assert!(source.enable_transfer());
        source.car.lost.set(true);
        assert!(!source.restore());
        assert_eq!(source.car.source.get(), TRANSFER_CODE);
        assert!(source.restore());
        assert!(source.ready());
        source.car.lock.set(false);
        assert!(!source.enable_transfer());
        assert_eq!(source.car.source.get(), TRANSFER_CODE);
        assert!(!source.restore());
        assert!(source.entry_selected());
        assert!(!source.ready());
        source.car.lock.set(true);
        assert!(source.restore());
    }
}
