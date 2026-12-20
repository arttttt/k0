#![cfg(feature = "panel")]
#![forbid(unsafe_code)]
use core::cell::Cell;
use k0::drivers::{
    Registers, Timer,
    i2c::{
        recovery::{Ownership, PmuBus},
        tegra::Error,
    },
};
struct Lease {
    valid: bool,
    high: Cell<bool>,
}
impl Ownership for Lease {
    fn exclusive(&self) -> bool {
        self.valid
    }
    fn wires_high(&self) -> bool {
        self.high.get()
    }
}
struct Clock;
impl Timer for Clock {
    fn now(&self) -> u32 {
        0
    }
    fn delay(&self, us: u32) -> bool {
        us >= 2
    }
    fn wait(&self, mut ready: impl FnMut() -> bool) -> bool {
        ready()
    }
}
struct Bank {
    words: [Cell<u32>; 256],
    lost: Option<usize>,
    writes: Cell<u32>,
}
impl Bank {
    fn new() -> Self {
        Self {
            words: core::array::from_fn(|_| Cell::new(0)),
            lost: None,
            writes: Cell::new(0),
        }
    }
    fn set(&self, reg: usize, value: u32) {
        self.words[reg / 4].set(value)
    }
}
impl Registers for Bank {
    fn read(&self, reg: usize) -> u32 {
        self.words[reg / 4].get()
    }
    fn write(&self, reg: usize, value: u32) {
        self.writes.set(self.writes.get() + 1);
        if Some(reg) == self.lost {
            return;
        }
        match reg {
            0x308 => self.set(8, self.read(8) | value),
            0x30c => self.set(8, self.read(8) & !value),
            _ => self.set(reg, value),
        }
    }
}
#[test]
fn reset_preserves_peers_and_restores_the_original_bus_timing() {
    const TIMING: [(usize, u32); 4] = [
        (0x6c, 0x190001),
        (0x94, 0x204),
        (0x98, 0x04070404),
        (0, 0x2000),
    ];
    for lost in [None, Some(0x308), Some(0x30c), Some(0x94)] {
        let mut car = Bank::new();
        let mut pads = Bank::new();
        let mut bus = Bank::new();
        let mut owner = Lease {
            valid: false,
            high: Cell::new(true),
        };
        car.set(0x14, 1 << 15);
        car.set(8, 1 << 16);
        car.lost = lost;
        bus.lost = lost;
        for reg in [0x2b4, 0x2b8] {
            pads.set(reg, 0x60);
        }
        for (reg, word) in TIMING {
            bus.set(reg, word);
        }
        assert!(PmuBus::capture(&mut car, &mut pads, &mut owner, &bus).is_err());
        owner.valid = true;
        owner.high.set(false);
        assert!(PmuBus::capture(&mut car, &mut pads, &mut owner, &bus).is_err());
        owner.high.set(true);
        assert_eq!(car.writes.get(), 0);
        let mut lease = PmuBus::capture(&mut car, &mut pads, &mut owner, &bus).unwrap();
        for (reg, _) in TIMING {
            bus.set(reg, 0);
        }
        let result = lease.restore(&mut bus, &Clock);
        match lost {
            None => {
                result.unwrap();
                for (reg, word) in TIMING {
                    assert_eq!(bus.read(reg), word);
                }
                assert_eq!(car.read(8), 1 << 16);
            }
            Some(0x94) => assert_eq!(result, Err(Error::NotReady)),
            _ => assert_eq!(result, Err(Error::Timeout)),
        }
        assert_eq!(car.read(8) & !(1 << 15), 1 << 16);
    }
}
