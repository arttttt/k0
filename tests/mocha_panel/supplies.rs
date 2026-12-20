//! TPS65913 model for the board test. Keep the wire values independent
//! of the driver, including the two different I²C pages (Linux mfd/palmas.h).
use super::{Event, Timeline, panel::Grants};
use k0::drivers::{i2c::Bus, pmic::palmas::Grant};

const PMIC_PAGE: u8 = 0x58;
const GPIO_PAGE: u8 = 0x59;
const LDO2_CTRL: u8 = 0x52;
const LDO2_VOLTAGE: u8 = 0x53;
const LDO5_CTRL: u8 = 0x58;
const LDO5_VOLTAGE: u8 = 0x59;
const NSLEEP_ASSIGN: u8 = 0xdc;
const ENABLE1_ASSIGN: u8 = 0xe0;
const ENABLE2_ASSIGN: u8 = 0xe4;
const PAD2: u8 = 0xfb;
const DATA_DIR: u8 = 0x81;
const DATA_OUT: u8 = 0x82;
const CLEAR_OUT: u8 = 0x84;
const SET_OUT: u8 = 0x85;
const GPIO4: u8 = 1 << 4;
const ACTIVE: u8 = 1;
const STATUS: u8 = 1 << 4;
const ON: u8 = ACTIVE | STATUS;
// Mocha's expected LDO settings. Selector 1 is 900 mV, in 50 mV increments.
const LDO_1V8: u8 = 0x13;
const LDO_1V2: u8 = 0x07;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    EnableLdo2,
    DisableLdo2,
    SetGpio4,
    ClearGpio4,
}

#[derive(Default)]
pub struct Supplies {
    pub writes: Vec<Write>,
    pub ldo2_on: bool,
    pub ldo5_off: bool,
    pub gpio4_high: bool,
    pub events: Timeline,
    pub gpio4_stuck_high: bool,
}

impl Supplies {
    fn decode(&self, device: u8, register: u8, value: u8) -> Write {
        use Write::*;
        // LDO2 writes preserve the sampled status bit. The model updates
        // the read-only status to match the new active bit after the write.
        match (device, register, value) {
            (PMIC_PAGE, LDO2_CTRL, ACTIVE) if !self.ldo2_on => EnableLdo2,
            (PMIC_PAGE, LDO2_CTRL, STATUS) if self.ldo2_on => DisableLdo2,
            (GPIO_PAGE, SET_OUT, GPIO4) => SetGpio4,
            (GPIO_PAGE, CLEAR_OUT, GPIO4) => ClearGpio4,
            _ => panic!("unexpected PMIC write {device:#x}/{register:#x} = {value:#x}"),
        }
    }

    fn apply(&mut self, operation: Write) {
        use Write::*;
        match operation {
            EnableLdo2 => self.ldo2_on = true,
            DisableLdo2 => self.ldo2_on = false,
            SetGpio4 => self.gpio4_high = true,
            ClearGpio4 => self.gpio4_high = self.gpio4_stuck_high,
        }
        self.writes.push(operation);
        self.events.push(Event::Supply(operation));
    }

    // This fixture explicitly grants shared ownership for pre-powered rails.
    // The real board cannot infer ownership from a high output latch.
    pub fn grants(&self) -> Grants {
        let ownership = |active| {
            if active {
                Grant::SharedActiveHigh
            } else {
                Grant::ExclusiveActiveHigh
            }
        };
        Grants {
            ldo2: ownership(self.ldo2_on),
            ldo5: Grant::SharedActiveHigh,
            gpio4: ownership(self.gpio4_high),
        }
    }
}

impl Bus for Supplies {
    type Error = ();

    fn read(&mut self, device: u8, register: u8) -> Result<u8, ()> {
        Ok(match (device, register) {
            (PMIC_PAGE, LDO2_CTRL) => {
                if self.ldo2_on {
                    ON
                } else {
                    0
                }
            }
            (PMIC_PAGE, LDO2_VOLTAGE) => LDO_1V8,
            (PMIC_PAGE, LDO5_CTRL) => {
                if self.ldo5_off {
                    0
                } else {
                    ON
                }
            }
            (PMIC_PAGE, LDO5_VOLTAGE) => LDO_1V2,
            (PMIC_PAGE, NSLEEP_ASSIGN | ENABLE1_ASSIGN | ENABLE2_ASSIGN | PAD2) => 0,
            (GPIO_PAGE, DATA_DIR) => GPIO4,
            (GPIO_PAGE, DATA_OUT) => {
                if self.gpio4_high {
                    GPIO4
                } else {
                    0
                }
            }
            _ => panic!("unexpected PMIC read {device:#x}/{register:#x}"),
        })
    }

    fn write(&mut self, device: u8, register: u8, value: u8) -> Result<(), ()> {
        self.apply(self.decode(device, register, value));
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    RejectWrite,
    LoseAck,
    LoseAckAndStop,
}

/// The I²C controller may report an error before or after changing the PMIC.
/// Keep attempted writes separate from the operations observed on the chip.
pub struct FaultBus {
    pub chip: Supplies,
    pub attempts: Vec<Write>,
    pub pending: Option<Write>,
    failure: Failure,
}

impl FaultBus {
    pub fn new(operation: Write, failure: Failure) -> Self {
        Self {
            chip: Supplies::default(),
            attempts: Vec::new(),
            pending: Some(operation),
            failure,
        }
    }

    fn ready(&self) -> Result<(), ()> {
        if self.pending.is_none() && self.failure == Failure::LoseAckAndStop {
            return Err(());
        }
        Ok(())
    }
}

impl Bus for FaultBus {
    type Error = ();

    fn read(&mut self, device: u8, register: u8) -> Result<u8, ()> {
        self.ready()?;
        self.chip.read(device, register)
    }

    fn write(&mut self, device: u8, register: u8, value: u8) -> Result<(), ()> {
        self.ready()?;
        let operation = self.chip.decode(device, register, value);
        self.attempts.push(operation);
        if self.pending == Some(operation) {
            self.pending = None;
            if self.failure != Failure::RejectWrite {
                self.chip.apply(operation);
            }
            return Err(());
        }
        self.chip.apply(operation);
        Ok(())
    }
}
