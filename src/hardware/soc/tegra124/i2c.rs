//! Exclusive power-bus access on the Tegra124 firmware entry path.
use super::{Clocks, Counter, Mmio, Registers, Timer, gates};
use k0::drivers::clock::tegra124::dfll::quiet;
use k0::drivers::i2c::tegra::{Controller, PacketProfile};

type I2c5 = Mmio<0x7000_d000, 0x100>;
type Dfll = Mmio<0x7011_0000, 0x400>;
const CONTROLLER_ID: u8 = 4;
const I2C5: u32 = 1 << (47 - 32);
const CL_DVFS: u32 = 1 << (155 - 128);
// K1 TRM §5.7.54, §5.7.95–96, §5.7.101–102 and §5.7.111–113.
const RESET_W: usize = 0x35c;
const RESET_SET_H: usize = 0x308;
const RESET_CLEAR_H: usize = 0x30c;
const SET_H: usize = 0x328;
const CLEAR_H: usize = 0x32c;
const SOURCE: usize = 0x128;
const PLLP_DIV9: u32 = 8;
const STANDARD_DIVISOR: u16 = 59;
const GATE_SETTLE_US: u32 = 5;

pub enum PowerBusFault {
    Active,
    Restore,
}

impl Clocks {
    /// None declines the lease or a sample. A fault bars Linux handoff.
    pub fn with_i2c5<O>(
        &mut self,
        timer: &Counter,
        read: impl FnOnce(&mut Controller<'_, I2c5, Counter>) -> Option<O>,
    ) -> Result<Option<O>, PowerBusFault> {
        const DVCO_RESET: usize = 0x2f4;
        const RESET_ASSERTED: u32 = 1;
        if (self.car.read(gates::GATES_H) | self.car.read(gates::RESET_H)) & I2C5 != 0
            || self.car.read(SOURCE) != PLLP_DIV9
            || !gates::PllP::read(&self.car).fixed_rate()
            || !gates::live(&self.car, gates::GATES_W, RESET_W, CL_DVFS)
            || self.car.read(DVCO_RESET) != RESET_ASSERTED
        {
            return Ok(None);
        }
        // SAFETY: the CL_DVFS register clock is live. Only the oscillator
        // is held in reset. No monitor data or destructive registers are read.
        let dfll = unsafe { Dfll::take() };
        if !quiet(&dfll, timer) {
            return Ok(None);
        }
        self.car.write(SET_H, I2C5);
        let result = self.read_power(timer, &dfll, read);
        // A failed post-reset check may leave another master active.
        // Never gate a clock it still needs.
        if matches!(result, Err(PowerBusFault::Active)) || (result.is_err() && !quiet(&dfll, timer))
        {
            return result;
        }
        self.car.write(CLEAR_H, I2C5);
        if self.car.read(gates::GATES_H) & I2C5 != 0 {
            return Err(PowerBusFault::Restore);
        }
        result
    }

    fn read_power<O>(
        &self,
        timer: &Counter,
        dfll: &Dfll,
        read: impl FnOnce(&mut Controller<'_, I2c5, Counter>) -> Option<O>,
    ) -> Result<Option<O>, PowerBusFault> {
        if !timer.delay(GATE_SETTLE_US)
            || !gates::live(&self.car, gates::GATES_H, gates::RESET_H, I2C5)
        {
            return Ok(None);
        }
        if !quiet(dfll, timer) {
            return Err(PowerBusFault::Active);
        }
        // SAFETY: I2C5 is clocked and out of reset. The exclusive
        // borrow cannot outlive this scope or overlap another lease.
        let mut io = unsafe { I2c5::take() };
        let profile = PacketProfile::capture(&io, timer, STANDARD_DIVISOR)
            .map_err(|_| PowerBusFault::Active)?;
        if !quiet(dfll, timer) {
            return Err(PowerBusFault::Active);
        }
        let Some(profile) = profile else {
            return Ok(None);
        };
        self.reset_i2c5(timer)?;
        let mut bus = profile
            .restore(&mut io, timer, CONTROLLER_ID)
            .map_err(|_| PowerBusFault::Restore)?;
        if !quiet(dfll, timer) {
            return Err(PowerBusFault::Active);
        }
        let sample = read(&mut bus);
        if let Err(failure) = bus.finish() {
            // NACK precedes STOP. Wait over two SCL periods at this timing
            // before isolating the master (TRM §33.4.4).
            const STOP_US: u32 = 50;
            if !timer.delay(STOP_US) || !quiet(dfll, timer) {
                return Err(PowerBusFault::Active);
            }
            self.reset_i2c5(timer)?;
            profile
                .restore(&mut io, timer, CONTROLLER_ID)
                .map_err(|_| PowerBusFault::Restore)?;
            // A confirmed NACK ends with STOP. A timeout leaves the
            // external slave in an unknown state even after local reset.
            if !quiet(dfll, timer) {
                return Err(PowerBusFault::Active);
            }
            if !failure.is_nack() {
                return Err(PowerBusFault::Restore);
            }
            return Ok(None);
        }
        if !quiet(dfll, timer) {
            return Err(PowerBusFault::Active);
        }
        Ok(sample)
    }

    fn reset_i2c5(&self, timer: &Counter) -> Result<(), PowerBusFault> {
        self.car.write(RESET_SET_H, I2C5);
        if !gates::enabled(&self.car, gates::RESET_H, I2C5) || !timer.delay(GATE_SETTLE_US) {
            return Err(PowerBusFault::Restore);
        }
        self.car.write(RESET_CLEAR_H, I2C5);
        if !timer.delay(GATE_SETTLE_US)
            || !gates::live(&self.car, gates::GATES_H, gates::RESET_H, I2C5)
        {
            return Err(PowerBusFault::Restore);
        }
        Ok(())
    }
}
