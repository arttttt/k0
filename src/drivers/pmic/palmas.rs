//! TPS65913 supplies. The caller verifies upstream power, polarity and
//! ownership for the whole borrow. A boot-on hint alone grants no control.
use crate::drivers::{Timer, i2c::Bus};

// Linux include/linux/mfd/palmas.h and drivers/mfd/palmas.c.
// The two register pages use consecutive 7-bit I2C addresses.
const PMIC: u8 = 0x58;
const GPIO: u8 = 0x59;

/// TPS65913 SWCU132, tables 1-51/52. Only report an active, steady
/// low-range setpoint. This is a read of the regulator, not an ADC.
pub fn smps7_mv(bus: &mut impl Bus) -> Option<u16> {
    const CTRL: u8 = 0x30;
    const VOLTAGE: u8 = 0x33;
    const STATUS_MASK: u8 = 0x30;
    const AUTO: u8 = 0x10;
    const PWM: u8 = 0x30;
    const RANGE: u8 = 0x80;
    const FIRST_LINEAR: u8 = 6;
    const BASE_MV: u16 = 500;
    const STEP_MV: u16 = 10;
    let mut sample = || Some((bus.read(PMIC, CTRL).ok()?, bus.read(PMIC, VOLTAGE).ok()?));
    let (control, code) = sample()?;
    if !matches!(control & STATUS_MASK, AUTO | PWM)
        || code & RANGE != 0
        || code < FIRST_LINEAR
        || sample()? != (control, code)
    {
        return None;
    }
    Some(BASE_MV + u16::from(code - FIRST_LINEAR) * STEP_MV)
}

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

pub struct Ldo {
    pub grant: Grant,
    selector: u8,
}

impl Ldo {
    // Linux palmas-regulator.c and regulator_desc_list_voltage_linear:
    // linear_min_sel <= selector < n_voltages, i.e. 1..=49 for LDO2/5.
    pub const fn new(grant: Grant, millivolts: u16) -> Option<Self> {
        const MIN_MV: u16 = 900;
        const MAX_MV: u16 = 3300;
        const STEP_MV: u16 = 50;
        let mv = millivolts;
        if mv < MIN_MV || mv > MAX_MV || !(mv - MIN_MV).is_multiple_of(STEP_MV) {
            return None;
        }
        Some(Self {
            grant,
            selector: 1 + ((mv - MIN_MV) / STEP_MV) as u8,
        })
    }
}

pub struct Requirements {
    pub ldo2: Ldo,
    pub ldo5: Ldo,
    pub gpio4: Grant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
    SharedHigh,
}

impl Level {
    pub fn enabled(self) -> bool {
        matches!(self, Self::High | Self::SharedHigh)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Bus(E),
    Grant,
    SharedOff,
    Configuration,
    Readback,
    Delay,
}

#[derive(Default)]
struct Ownership {
    ldo2: bool,
    ldo5: bool,
    gpio4: bool,
}

impl Ownership {
    fn for_rail(&mut self, rail: Rail) -> &mut bool {
        match rail {
            Rail::Ldo2 => &mut self.ldo2,
            Rail::Ldo5 => &mut self.ldo5,
            Rail::Gpio4 => &mut self.gpio4,
        }
    }
}

pub struct Palmas<'a, B, T> {
    bus: &'a mut B,
    timer: &'a T,
    requirements: Requirements,
    raised: Ownership,
    settling: bool,
}

impl<'a, B: Bus, T: Timer> Palmas<'a, B, T> {
    pub fn new(bus: &'a mut B, timer: &'a T, requirements: Requirements) -> Self {
        Self {
            bus,
            timer,
            requirements,
            raised: Ownership::default(),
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
            Rail::Ldo2 => self.requirements.ldo2.grant,
            Rail::Ldo5 => self.requirements.ldo5.grant,
            Rail::Gpio4 => self.requirements.gpio4,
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
        // Inspect VSEL without programming it.
        let (value, mask) = match rail {
            Rail::Ldo2 | Rail::Ldo5 => {
                const LDO2_ASSIGN: u8 = 1 << 1;
                const LDO5_ASSIGN: u8 = 1 << 4;
                let (ctrl, bit, ldo) = if rail == Rail::Ldo2 {
                    (LDO2_CTRL, LDO2_ASSIGN, &self.requirements.ldo2)
                } else {
                    (LDO5_CTRL, LDO5_ASSIGN, &self.requirements.ldo5)
                };
                let selector = ldo.selector;
                (self.ldo(ctrl, selector, bit)?, ACTIVE)
            }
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
        let owned = self.raised.for_rail(rail);
        let level = match (grant, value & mask != 0) {
            (Grant::SharedActiveHigh, true) => Level::SharedHigh,
            (Grant::SharedActiveHigh, false) => return Err(Error::SharedOff),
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
        *self.raised.for_rail(rail) = true;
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
    use super::{Bus, Error, Grant, Ldo, Level, Palmas, Rail, Requirements, Timer};
    use Grant::*;
    use Rail::*;
    use core::cell::Cell;
    use std::vec::Vec;

    // Independent wire values from Linux mfd/palmas.h and the TPS65913
    // register map. Exercise preservation of unrelated LDO and GPIO bits.
    const PMIC_PAGE: u8 = 0x58;
    #[test]
    fn smps7_requires_two_stable_active_low_range_samples() {
        const CTRL: u8 = 0x30;
        const VOLTAGE: u8 = 0x33;
        const AUTO: u8 = 0x11;
        const PWM: u8 = 0x33;
        const ECO: u8 = 0x22;
        const OFF: u8 = 0;
        const RANGE: u8 = 0x80;
        const BELOW_LINEAR: u8 = 5;
        const NOMINAL: u8 = 0x47;
        struct Samples<'a>(&'a [u8]);
        impl Bus for Samples<'_> {
            type Error = ();
            fn read(&mut self, device: u8, register: u8) -> Result<u8, ()> {
                let (&value, rest) = self.0.split_first().ok_or(())?;
                assert_eq!(device, PMIC_PAGE);
                assert_eq!(
                    register,
                    if self.0.len().is_multiple_of(2) {
                        CTRL
                    } else {
                        VOLTAGE
                    }
                );
                self.0 = rest;
                Ok(value)
            }
            fn write(&mut self, _: u8, _: u8, _: u8) -> Result<(), ()> {
                panic!("unexpected regulator write")
            }
        }
        let sample = |bytes| super::smps7_mv(&mut Samples(bytes));
        for (code, mv) in [(0x44, 1120), (0x45, 1130), (NOMINAL, 1150), (0x48, 1160)] {
            for mode in [AUTO, PWM] {
                assert_eq!(
                    super::smps7_mv(&mut Samples(&[mode, code, mode, code])),
                    Some(mv)
                );
            }
        }
        for (mode, code) in [
            (OFF, NOMINAL),
            (ECO, NOMINAL),
            (AUTO, RANGE | NOMINAL),
            (AUTO, BELOW_LINEAR),
        ] {
            assert_eq!(
                super::smps7_mv(&mut Samples(&[mode, code, mode, code])),
                None
            );
        }
        assert_eq!(sample(&[AUTO, NOMINAL, PWM, NOMINAL]), None);
        assert_eq!(sample(&[AUTO, NOMINAL, AUTO, NOMINAL - 1]), None);
        assert_eq!(sample(&[AUTO, NOMINAL]), None);
    }

    const GPIO_PAGE: u8 = 0x59;
    const LDO2_CTRL: u8 = 0x52;
    const LDO2_VOLTAGE: u8 = 0x53;
    const LDO5_CTRL: u8 = 0x58;
    const LDO5_VOLTAGE: u8 = 0x59;
    const VSEL_1V8: u8 = 0x13;
    const VSEL_1V2: u8 = 0x07;
    const ACTIVE: u8 = 1;
    const STATUS: u8 = 1 << 4;
    const LDO2_KEEP: u8 = (1 << 7) | (1 << 2); // Non-active bits set before the test.
    const NSLEEP_ASSIGN: u8 = 0xdc;
    const ENABLE1_ASSIGN: u8 = 0xe0;
    const ENABLE2_ASSIGN: u8 = 0xe4;
    const ASSIGN_LDO2: u8 = 1 << 1;
    const ASSIGN_LDO5: u8 = 1 << 4;
    const PAD2: u8 = 0xfb;
    const GPIO4_SYSEN1: u8 = 1;
    const DATA_DIR: u8 = 0x81;
    const DATA_OUT: u8 = 0x82;
    const SET_OUT: u8 = 0x85;
    const CLEAR_OUT: u8 = 0x84;
    const GPIO4: u8 = 1 << 4;
    const GPIO7: u8 = 1 << 7; // Another consumer already drives GPIO7 high.

    fn grants(grant: Grant) -> Requirements {
        Requirements {
            ldo2: Ldo::new(grant, 1800).unwrap(),
            ldo5: Ldo::new(grant, 1200).unwrap(),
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
            pmic[LDO2_CTRL as usize] = LDO2_KEEP;
            pmic[LDO2_VOLTAGE as usize] = VSEL_1V8;
            pmic[LDO5_VOLTAGE as usize] = VSEL_1V2;
            let mut gpio = [0; 256];
            gpio[DATA_DIR as usize] = GPIO7 | GPIO4;
            gpio[DATA_OUT as usize] = GPIO7;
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
                PMIC_PAGE => self.pmic[reg as usize],
                GPIO_PAGE => self.gpio[reg as usize],
                _ => panic!("wrong I2C address"),
            })
        }

        fn write(&mut self, device: u8, reg: u8, value: u8) -> Result<(), ()> {
            self.writes.push((device, reg, value));
            if self.lost_write {
                return Ok(());
            }
            match (device, reg) {
                (PMIC_PAGE, LDO2_CTRL | LDO5_CTRL) => {
                    self.pmic[reg as usize] =
                        (value & !STATUS) | if value & ACTIVE != 0 { STATUS } else { 0 };
                }
                (GPIO_PAGE, SET_OUT) => self.gpio[DATA_OUT as usize] |= value,
                (GPIO_PAGE, CLEAR_OUT) => self.gpio[DATA_OUT as usize] &= !value,
                _ => panic!("unexpected register write"),
            }
            if self.lost_ack { Err(()) } else { Ok(()) }
        }
    }

    #[test]
    fn another_consumer_checks_its_own_voltages_without_reprogramming() {
        let clock = Clock::default();
        for grant in [ExclusiveActiveHigh, SharedActiveHigh] {
            let mut bus = Model::idle();
            let mut request = grants(grant);
            request.ldo2 = Ldo::new(grant, 900).unwrap();
            request.ldo5 = Ldo::new(grant, 3300).unwrap();
            let mut pmic = Palmas::new(&mut bus, &clock, request);
            assert_eq!(pmic.state(Ldo2), Err(Error::Configuration));
            assert_eq!(pmic.state(Ldo5), Err(Error::Configuration));
            pmic.bus.pmic[LDO2_VOLTAGE as usize] = 1;
            pmic.bus.pmic[LDO5_VOLTAGE as usize] = 49;
            let expected = if grant == SharedActiveHigh {
                for ctrl in [LDO2_CTRL, LDO5_CTRL] {
                    pmic.bus.pmic[ctrl as usize] |= ACTIVE | STATUS;
                }
                Level::SharedHigh
            } else {
                Level::Low
            };
            for rail in [Ldo2, Ldo5] {
                assert_eq!(pmic.state(rail), Ok(expected));
            }
            assert!(bus.writes.is_empty());
        }
        for mv in [0, 899, 925, 3301, 3350, u16::MAX] {
            assert!(Ldo::new(ExclusiveActiveHigh, mv).is_none());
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
                (PMIC_PAGE, LDO2_CTRL, LDO2_KEEP | ACTIVE),
                (PMIC_PAGE, LDO2_CTRL, LDO2_KEEP | STATUS),
                (PMIC_PAGE, LDO5_CTRL, ACTIVE),
                (PMIC_PAGE, LDO5_CTRL, STATUS),
                (GPIO_PAGE, SET_OUT, GPIO4),
                (GPIO_PAGE, CLEAR_OUT, GPIO4),
            ]
        );
    }

    #[test]
    fn never_adopt_or_switch_inherited_supplies() {
        let mut bus = Model::idle();
        let clock = Clock::default();
        for active in [false, true] {
            if active {
                bus.pmic[LDO2_CTRL as usize] |= ACTIVE | STATUS;
                bus.pmic[LDO5_CTRL as usize] |= ACTIVE | STATUS;
                bus.gpio[DATA_OUT as usize] |= GPIO4;
            }
            for grant in [Unknown, SharedActiveHigh, ExclusiveActiveHigh] {
                let mut pmic = Palmas::new(&mut bus, &clock, grants(grant));
                for rail in [Ldo2, Ldo5, Gpio4] {
                    if grant == ExclusiveActiveHigh && !active {
                        assert_eq!(pmic.drive(rail, false), Err(Error::Grant));
                        continue;
                    }
                    let denied = if grant == SharedActiveHigh && !active {
                        Error::SharedOff
                    } else {
                        Error::Grant
                    };
                    if grant == SharedActiveHigh && active {
                        assert_eq!(pmic.state(rail), Ok(Level::SharedHigh));
                    } else {
                        assert_eq!(pmic.state(rail).unwrap_err(), denied);
                    }
                    for high in [true, false] {
                        assert_eq!(pmic.drive(rail, high).unwrap_err(), denied);
                    }
                }
            }
        }
        assert!(bus.writes.is_empty());
    }

    #[test]
    fn refuse_wrong_voltage_external_control_and_mux() {
        let clock = Clock::default();
        const WRONG_SELECTOR_BIT: u8 = 1;
        for (rail, page, register, fault) in [
            (Ldo2, PMIC_PAGE, LDO2_VOLTAGE, WRONG_SELECTOR_BIT),
            (Ldo5, PMIC_PAGE, LDO5_VOLTAGE, WRONG_SELECTOR_BIT),
            (Ldo2, PMIC_PAGE, NSLEEP_ASSIGN, ASSIGN_LDO2),
            (Ldo5, PMIC_PAGE, ENABLE1_ASSIGN, ASSIGN_LDO5),
            (Ldo2, PMIC_PAGE, ENABLE2_ASSIGN, ASSIGN_LDO2),
            (Gpio4, PMIC_PAGE, PAD2, GPIO4_SYSEN1),
            (Gpio4, GPIO_PAGE, DATA_DIR, GPIO4),
        ] {
            let mut bus = Model::idle();
            let bank = match page {
                PMIC_PAGE => &mut bus.pmic,
                GPIO_PAGE => &mut bus.gpio,
                _ => unreachable!(),
            };
            bank[register as usize] ^= fault;
            let mut pmic = Palmas::new(&mut bus, &clock, grants(ExclusiveActiveHigh));
            assert_eq!(pmic.drive(rail, true), Err(Error::Configuration));
            assert!(bus.writes.is_empty());
        }
    }

    #[test]
    fn contradictory_ldo_status_precedes_the_ownership_check() {
        let clock = Clock::default();
        for grant in [ExclusiveActiveHigh, SharedActiveHigh] {
            for (rail, register) in [(Ldo2, LDO2_CTRL), (Ldo5, LDO5_CTRL)] {
                for mismatch in [ACTIVE, STATUS] {
                    let mut bus = Model::idle();
                    bus.pmic[register as usize] |= mismatch;
                    let mut pmic = Palmas::new(&mut bus, &clock, grants(grant));
                    assert_eq!(pmic.state(rail), Err(Error::Readback));
                    assert_eq!(pmic.drive(rail, true), Err(Error::Readback));
                    assert!(bus.writes.is_empty());
                }
            }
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
        pmic.bus.pmic[LDO2_VOLTAGE as usize] = VSEL_1V2;
        assert_eq!(pmic.drive(Ldo2, false), Err(Error::Configuration));
        assert_eq!(bus.writes.len(), 1);
    }
}
