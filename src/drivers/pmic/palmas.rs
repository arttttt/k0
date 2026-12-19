//! TPS65913 display supplies. The board confirms wiring, upstream power
//! and ownership for the duration of the borrow, including both DSI hosts
//! and any CSI users of LDO5. A boot-on hint alone grants no control.
use crate::drivers::{Timer, i2c::Bus};

// Linux include/linux/mfd/palmas.h and drivers/mfd/palmas.c.
// The two register pages use consecutive 7-bit I2C addresses.
const PMIC: u8 = 0x58;
const GPIO: u8 = 0x59;
const LDO2_CTRL: u8 = 0x52;
const LDO5_CTRL: u8 = 0x58;
const ACTIVE: u8 = 0x01;
const STATUS: u8 = 0x10;
const VSEL: u8 = 0x3f;
// RESOURCE_BASE + {NSLEEP,ENABLE1,ENABLE2}_LDO_ASSIGN1.
const ASSIGN: [u8; 3] = [0xdc, 0xe0, 0xe4];
const PAD2: u8 = 0xfb;
const GPIO4_SYSEN1: u8 = 0x01;
const DATA_DIR: u8 = 0x81;
const DATA_OUT: u8 = 0x82;
const CLEAR_OUT: u8 = 0x84;
const SET_OUT: u8 = 0x85;
const GPIO4: u8 = 1 << 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rail {
    Ldo2,
    Ldo5,
    Gpio4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grant {
    Unknown,
    /// The board has verified the polarity and reserved an idle supply.
    ExclusiveActiveHigh,
    /// A different owner keeps this supply active throughout the session.
    SharedActiveHigh,
}

pub struct Grants {
    pub ldo2: Grant,
    pub ldo5: Grant,
    pub gpio4: Grant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
    SharedHigh,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Bus(E),
    Grant,
    Configuration,
    Readback,
    Delay,
}

pub struct Palmas<'a, B, T> {
    bus: &'a mut B,
    timer: &'a T,
    grants: Grants,
    raised: [bool; 3],
    settling: bool,
}

impl<'a, B: Bus, T: Timer> Palmas<'a, B, T> {
    pub fn new(bus: &'a mut B, timer: &'a T, grants: Grants) -> Self {
        Self {
            bus,
            timer,
            grants,
            raised: [false; 3],
            settling: false,
        }
    }

    fn read(&mut self, device: u8, register: u8) -> Result<u8, Error<B::Error>> {
        self.bus.read(device, register).map_err(Error::Bus)
    }

    fn ldo(&mut self, ctrl: u8, selector: u8, bit: u8) -> Result<u8, Error<B::Error>> {
        if self.read(PMIC, ctrl + 1)? & VSEL != selector {
            return Err(Error::Configuration);
        }
        for register in ASSIGN {
            if self.read(PMIC, register)? & bit != 0 {
                return Err(Error::Configuration);
            }
        }
        let value = self.read(PMIC, ctrl)?;
        if (value & ACTIVE != 0) != (value & STATUS != 0) {
            return Err(Error::Readback);
        }
        Ok(value)
    }

    fn sample(&mut self, rail: Rail) -> Result<(Level, u8), Error<B::Error>> {
        let grant = match rail {
            Rail::Ldo2 => self.grants.ldo2,
            Rail::Ldo5 => self.grants.ldo5,
            Rail::Gpio4 => self.grants.gpio4,
        };
        if grant == Grant::Unknown {
            return Err(Error::Grant);
        }
        // Linux palmas-regulator.c specifies a 500 us LDO enable time.
        // Preserve the wait across an ambiguous write or a stopped timer.
        if self.settling {
            if !self.timer.delay(500) {
                return Err(Error::Delay);
            }
            self.settling = false;
        }
        // Mocha DT requires 1.8 V and 1.2 V. Selector 1 is 900 mV,
        // with 50 mV steps. Only inspect the configured voltage.
        let (value, mask) = match rail {
            Rail::Ldo2 => (self.ldo(LDO2_CTRL, 0x13, 1 << 1)?, ACTIVE),
            Rail::Ldo5 => (self.ldo(LDO5_CTRL, 0x07, 1 << 4)?, ACTIVE),
            Rail::Gpio4 => {
                if self.read(PMIC, PAD2)? & GPIO4_SYSEN1 != 0
                    || self.read(GPIO, DATA_DIR)? & GPIO4 == 0
                {
                    return Err(Error::Configuration);
                }
                // Linux gpio-palmas.c reads the latch for an output.
                // This cannot establish the voltage at the load.
                (self.read(GPIO, DATA_OUT)?, GPIO4)
            }
        };
        let owned = &mut self.raised[rail as usize];
        let level = match (grant, value & mask != 0) {
            (Grant::SharedActiveHigh, true) => Level::SharedHigh,
            (Grant::ExclusiveActiveHigh, true) if *owned => Level::High,
            (Grant::ExclusiveActiveHigh, false) => {
                *owned = false;
                Level::Low
            }
            _ => return Err(Error::Grant),
        };
        Ok((level, value))
    }

    pub fn state(&mut self, rail: Rail) -> Result<Level, Error<B::Error>> {
        self.sample(rail).map(|(level, _)| level)
    }

    /// Only release a supply that this session requested from a known low
    /// state. After any failed write sample again before deciding to unwind.
    pub fn drive(&mut self, rail: Rail, high: bool) -> Result<(), Error<B::Error>> {
        let (level, ctrl) = self.sample(rail)?;
        if !matches!((level, high), (Level::Low, true) | (Level::High, false)) {
            return Err(Error::Grant);
        }
        let (device, register, value) = match rail {
            Rail::Ldo2 | Rail::Ldo5 => {
                self.settling = high;
                let reg = if rail == Rail::Ldo2 {
                    LDO2_CTRL
                } else {
                    LDO5_CTRL
                };
                let value = if high { ctrl | ACTIVE } else { ctrl & !ACTIVE };
                (PMIC, reg, value)
            }
            Rail::Gpio4 => (GPIO, if high { SET_OUT } else { CLEAR_OUT }, GPIO4),
        };
        // A lost ACK can still leave the output high. Retain ownership
        // until a fresh sample confirms it is low.
        self.raised[rail as usize] = true;
        self.bus
            .write(device, register, value)
            .map_err(Error::Bus)?;
        let expected = if high { Level::High } else { Level::Low };
        if self.state(rail)? != expected {
            return Err(Error::Readback);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Grant::*;
    use Rail::*;
    use core::cell::Cell;
    use std::vec::Vec;

    fn grants(grant: Grant) -> Grants {
        Grants {
            ldo2: grant,
            ldo5: grant,
            gpio4: grant,
        }
    }

    #[derive(Default)]
    struct Clock {
        waits: Cell<u32>,
        stopped: Cell<bool>,
    }

    impl Timer for Clock {
        fn now(&self) -> u32 {
            unreachable!()
        }

        fn delay(&self, us: u32) -> bool {
            assert_eq!(us, 500);
            self.waits.set(self.waits.get() + 1);
            !self.stopped.get()
        }
    }

    struct Model {
        pmic: [u8; 256],
        gpio: [u8; 256],
        writes: Vec<(u8, u8, u8)>,
        fail_read: bool,
        lost_ack: bool,
        lost_write: bool,
    }

    impl Model {
        fn idle() -> Self {
            let mut pmic = [0; 256];
            pmic[0x52] = 0x84;
            pmic[0x53] = 0x13;
            pmic[0x59] = 0x07;
            let mut gpio = [0; 256];
            gpio[0x81] = 0x90;
            gpio[0x82] = 0x80;
            Self {
                pmic,
                gpio,
                writes: Vec::new(),
                fail_read: false,
                lost_ack: false,
                lost_write: false,
            }
        }
    }

    impl Bus for Model {
        type Error = ();

        fn read(&mut self, device: u8, reg: u8) -> Result<u8, ()> {
            if self.fail_read {
                return Err(());
            }
            Ok(match device {
                0x58 => self.pmic[reg as usize],
                0x59 => self.gpio[reg as usize],
                _ => panic!("wrong I2C address"),
            })
        }

        fn write(&mut self, device: u8, reg: u8, value: u8) -> Result<(), ()> {
            self.writes.push((device, reg, value));
            if self.lost_write {
                return Ok(());
            }
            match (device, reg) {
                (0x58, 0x52 | 0x58) => {
                    self.pmic[reg as usize] = (value & !0x10) | ((value & 1) << 4);
                }
                (0x59, 0x85) => self.gpio[0x82] |= value,
                (0x59, 0x84) => self.gpio[0x82] &= !value,
                _ => panic!("unexpected register write"),
            }
            if self.lost_ack { Err(()) } else { Ok(()) }
        }
    }

    #[test]
    fn preserve_voltage_sleep_and_other_gpio_bits() {
        let mut bus = Model::idle();
        let clock = Clock::default();
        let mut pmic = Palmas::new(&mut bus, &clock, grants(ExclusiveActiveHigh));
        for rail in [Ldo2, Ldo5, Gpio4] {
            assert_eq!(pmic.state(rail), Ok(Level::Low));
            pmic.drive(rail, true).unwrap();
            assert_eq!(pmic.state(rail), Ok(Level::High));
            pmic.drive(rail, false).unwrap();
            assert_eq!(pmic.state(rail), Ok(Level::Low));
        }
        assert_eq!(clock.waits.get(), 2);
        assert_eq!(bus.pmic, Model::idle().pmic);
        assert_eq!(bus.gpio, Model::idle().gpio);
        assert_eq!(
            bus.writes,
            [
                (0x58, 0x52, 0x85),
                (0x58, 0x52, 0x94),
                (0x58, 0x58, 0x01),
                (0x58, 0x58, 0x10),
                (0x59, 0x85, 0x10),
                (0x59, 0x84, 0x10),
            ]
        );
    }

    #[test]
    fn never_adopt_or_switch_inherited_supplies() {
        let mut bus = Model::idle();
        let clock = Clock::default();
        for active in [false, true] {
            if active {
                bus.pmic[0x52] |= 0x11;
                bus.pmic[0x58] |= 0x11;
                bus.gpio[0x82] |= 0x10;
            }
            for grant in [Unknown, SharedActiveHigh, ExclusiveActiveHigh] {
                let mut pmic = Palmas::new(&mut bus, &clock, grants(grant));
                for rail in [Ldo2, Ldo5, Gpio4] {
                    if grant == ExclusiveActiveHigh && !active {
                        assert_eq!(pmic.drive(rail, false), Err(Error::Grant));
                        continue;
                    }
                    let expected = if grant == SharedActiveHigh && active {
                        Ok(Level::SharedHigh)
                    } else {
                        Err(Error::Grant)
                    };
                    assert_eq!(pmic.state(rail), expected);
                    assert_eq!(pmic.drive(rail, true), Err(Error::Grant));
                    assert_eq!(pmic.drive(rail, false), Err(Error::Grant));
                }
            }
        }
        assert!(bus.writes.is_empty());
    }

    #[test]
    fn refuse_wrong_voltage_external_control_status_and_mux() {
        let clock = Clock::default();
        for (rail, reg, bit) in [
            (Ldo2, 0x53, 1),
            (Ldo5, 0x59, 1),
            (Ldo2, 0xdc, 2),
            (Ldo5, 0xe0, 0x10),
            (Ldo2, 0xe4, 2),
            (Ldo5, 0x58, 1),
            (Ldo2, 0x52, 0x10),
            (Gpio4, 0xfb, 1),
            (Gpio4, 0x81, 0x10),
        ] {
            let mut bus = Model::idle();
            if reg == 0x81 {
                bus.gpio[reg] ^= bit;
            } else {
                bus.pmic[reg] ^= bit;
            }
            let mut pmic = Palmas::new(&mut bus, &clock, grants(ExclusiveActiveHigh));
            assert!(pmic.drive(rail, true).is_err());
            assert!(bus.writes.is_empty());
        }
    }

    #[test]
    fn require_fresh_reads_and_preserve_rollback_after_lost_ack() {
        let clock = Clock::default();
        for rail in [Ldo2, Ldo5, Gpio4] {
            let mut bus = Model::idle();
            let mut pmic = Palmas::new(&mut bus, &clock, grants(ExclusiveActiveHigh));
            pmic.bus.fail_read = true;
            assert_eq!(pmic.drive(rail, true), Err(Error::Bus(())));
            assert!(pmic.bus.writes.is_empty());
            pmic.bus.fail_read = false;
            pmic.bus.lost_write = true;
            assert_eq!(pmic.drive(rail, true), Err(Error::Readback));
            assert_eq!(pmic.drive(rail, false), Err(Error::Grant));
            pmic.bus.lost_write = false;
            pmic.bus.lost_ack = true;
            assert_eq!(pmic.drive(rail, true), Err(Error::Bus(())));
            pmic.bus.lost_ack = false;
            assert_eq!(pmic.state(rail), Ok(Level::High));
            pmic.drive(rail, false).unwrap();
        }
    }

    #[test]
    fn retry_settling_before_any_further_transition() {
        let mut bus = Model::idle();
        let clock = Clock::default();
        let mut pmic = Palmas::new(&mut bus, &clock, grants(ExclusiveActiveHigh));
        clock.stopped.set(true);
        assert_eq!(pmic.drive(Ldo2, true), Err(Error::Delay));
        assert_eq!(pmic.drive(Gpio4, true), Err(Error::Delay));
        assert_eq!(pmic.bus.writes.len(), 1);
        clock.stopped.set(false);
        assert_eq!(pmic.state(Ldo2), Ok(Level::High));
        assert_eq!(clock.waits.get(), 3);
        pmic.bus.pmic[0x53] = 0x07;
        assert_eq!(pmic.drive(Ldo2, false), Err(Error::Configuration));
        assert_eq!(bus.writes.len(), 1);
    }
}
