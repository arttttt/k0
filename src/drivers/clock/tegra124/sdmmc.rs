//! Tegra124 CLK_SOURCE_SDMMC*_0, t12x/arclk_rst.h.
//! Only the validated SDMMC4 route can lend a programmable source.
use super::{PLLP_OUT0_HZ, PllP, SDMMC_PLLP_51MHZ, SDMMC4_SOURCE};
use crate::drivers::{Registers, Timer, clock::SdmmcClock};

// CLK_SOURCE_SDMMC4_0.SDMMC4_CLK_DIVISOR (7:0), selector zero = PLLP_OUT0.
// Store the U7.1 register value. The hardware divides by 1 + code / 2.
#[derive(Clone, Copy)]
pub(super) enum Point {
    Entry = 14, // /8
    Normal = 8, // /5
    Fast = 3,   // /2.5
}

impl Point {
    const TRANSFERS: [Self; 2] = [Self::Fast, Self::Normal];

    pub(super) const fn encoded(self) -> u32 {
        self as u32
    }
    pub(super) const fn hz(self) -> u32 {
        2 * PLLP_OUT0_HZ / (self.encoded() + 2)
    }
}

pub const NORMAL_HZ: u32 = Point::Normal.hz();
pub const FAST_HZ: u32 = Point::Fast.hz();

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
    fn transfer_hz(&self, ceiling: u32) -> Option<u32> {
        Point::TRANSFERS
            .into_iter()
            .map(Point::hz)
            .find(|&hz| hz <= ceiling)
    }
    fn enable_transfer(&self, hz: u32) -> bool {
        Point::TRANSFERS
            .into_iter()
            .find(|p| p.hz() == hz)
            .is_some_and(|point| self.program(point))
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
    const FAST_HZ: u32 = 163_200_000;
    const FAST_CODE: u32 = 3;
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
            (Point::Normal.encoded(), Point::Normal.hz()),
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
        assert_eq!(source.transfer_hz(TRANSFER_HZ - 1), None);
        assert_eq!(source.transfer_hz(TRANSFER_HZ), Some(TRANSFER_HZ));
        assert_eq!(source.transfer_hz(FAST_HZ - 1), Some(TRANSFER_HZ));
        assert_eq!(source.transfer_hz(FAST_HZ), Some(FAST_HZ));
        assert!(!source.enable_transfer(FAST_HZ + 1));
        assert!(source.ready());
        assert!(!source.enable_transfer(FAST_HZ));
        assert!(source.ready());
        assert!(source.enable_transfer(FAST_HZ));
        source.car.lost.set(true);
        assert!(!source.restore());
        assert_eq!(source.car.source.get(), FAST_CODE);
        assert!(source.restore());
        source.car.lost.set(true);
        assert!(!source.enable_transfer(TRANSFER_HZ));
        assert!(source.ready());
        assert!(source.enable_transfer(TRANSFER_HZ));
        source.car.lost.set(true);
        assert!(!source.restore());
        assert_eq!(source.car.source.get(), TRANSFER_CODE);
        assert!(source.restore());
        assert!(source.ready());
        source.car.lock.set(false);
        assert!(!source.enable_transfer(TRANSFER_HZ));
        assert_eq!(source.car.source.get(), TRANSFER_CODE);
        assert!(!source.restore());
        assert!(source.entry_selected());
        assert!(!source.ready());
        source.car.lock.set(true);
        assert!(source.restore());
    }
}
