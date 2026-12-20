//! Tegra124 power I²C. Keep the port lease across reset and fresh read.
//! No bus clear, pad takeover, regulator changes or transaction replay.
use super::tegra::Error;
use crate::drivers::{Registers, Timer, clock::tegra124 as car};

// CAR ID 47 in bank H, pin group offsets from APB_MISC + 0x3000.
const I2C5: u32 = 1 << (47 - 32);
const SOURCE: usize = 0x128;
const SCL: usize = 0x2b4;
const SDA: usize = 0x2b8;
const FUNCTION: u32 = 3;
const TRISTATE: u32 = 1 << 4;
const INPUT: u32 = 1 << 5;
const OPEN_DRAIN: u32 = 1 << 6;
const DIVISOR: usize = 0x6c;
const TIMING: usize = 0x94;
const SETUP_HOLD: usize = 0x98;
const CONFIG: usize = 0;
const DEBOUNCE: u32 = 7 << 12;
const RESET_US: u32 = 2;

/// Supplied only by an owner that can exclude other masters, observe
/// both wires and rule out DMA. GPIO latch values are insufficient.
pub trait Ownership {
    fn exclusive(&self) -> bool;
    fn wires_high(&self) -> bool;
}

pub struct PmuBus<'a, C, M, L> {
    car: &'a mut C,
    mux: &'a mut M,
    owner: &'a mut L,
    pads: [u32; 2],
    source: u32,
    timing: [u32; 3],
    debounce: u32,
}
impl<'a, C: Registers, M: Registers, L: Ownership> PmuBus<'a, C, M, L> {
    /// Capture the known working profile before the first transaction.
    pub fn capture(
        car: &'a mut C,
        mux: &'a mut M,
        owner: &'a mut L,
        io: &impl Registers,
    ) -> Result<Self, Error> {
        if !owner.exclusive()
            || !owner.wires_high()
            || !car::live(car, car::GATES_H, car::RESET_H, I2C5)
        {
            return Err(Error::NotReady);
        }
        let pads = [mux.read(SCL), mux.read(SDA)];
        let timing = [io.read(DIVISOR), io.read(TIMING), io.read(SETUP_HOLD)];
        let source = car.read(SOURCE);
        let config = io.read(CONFIG);
        if pads
            .iter()
            .any(|pad| pad & (FUNCTION | TRISTATE | INPUT | OPEN_DRAIN) != INPUT | OPEN_DRAIN)
            || source == u32::MAX
            || config == u32::MAX
            || timing.contains(&u32::MAX)
            || timing[0] >> 16 == 0
        {
            return Err(Error::NotReady);
        }
        Ok(Self {
            car,
            mux,
            owner,
            pads,
            source,
            timing,
            debounce: config & DEBOUNCE,
        })
    }

    /// Pass this operation to Controller::with_recovery. The controller
    /// re-enters packet mode and performs CONFIG_LOAD after restoration.
    pub fn restore(&mut self, io: &mut impl Registers, timer: &impl Timer) -> Result<(), Error> {
        let ready = || {
            self.owner.exclusive()
                && self.owner.wires_high()
                && car::enabled(self.car, car::GATES_H, I2C5)
                && self.car.read(SOURCE) == self.source
        };
        if !ready() || [self.mux.read(SCL), self.mux.read(SDA)] != self.pads {
            return Err(Error::NotReady);
        }
        self.car.write(car::ASSERT_H, I2C5);
        if !timer.wait(|| {
            let value = self.car.read(car::RESET_H);
            value != u32::MAX && value & I2C5 != 0
        }) || !timer.delay(RESET_US)
        {
            return Err(Error::Timeout);
        }
        if !ready() {
            return Err(Error::NotReady);
        }
        for (reg, value) in [SCL, SDA].into_iter().zip(self.pads) {
            if self.mux.read(reg) != value {
                self.mux.write(reg, value);
                if self.mux.read(reg) != value {
                    return Err(Error::NotReady);
                }
            }
        }
        self.car.write(car::RELEASE_H, I2C5);
        if !timer.wait(|| self.car.read(car::RESET_H) & I2C5 == 0) {
            return Err(Error::Timeout);
        }
        if !ready() {
            return Err(Error::NotReady);
        }
        for (reg, value) in [DIVISOR, TIMING, SETUP_HOLD]
            .into_iter()
            .zip(self.timing)
            .chain([(CONFIG, self.debounce)])
        {
            io.write(reg, value);
            if io.read(reg) != value {
                return Err(Error::NotReady);
            }
        }
        if !ready() || [self.mux.read(SCL), self.mux.read(SDA)] != self.pads {
            return Err(Error::NotReady);
        }
        Ok(())
    }
}
