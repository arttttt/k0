//! TPS65913 model for the board test. Keep the wire values independent
//! of the driver, including the two different I²C pages (Linux mfd/palmas.h).
use super::{Event, Timeline};
use k0::drivers::{
    i2c::Bus,
    pmic::palmas::{Grant, Grants},
};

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
    pub gpio4_high: bool,
    pub events: Timeline,
    pub gpio4_stuck_high: bool,
}

impl Supplies {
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
            (PMIC_PAGE, LDO5_CTRL) => ON,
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
        use Write::*;
        // LDO2 writes preserve the sampled status bit. The model updates
        // the read-only status to match the new active bit after the write.
        let operation = match (device, register, value) {
            (PMIC_PAGE, LDO2_CTRL, ACTIVE) if !self.ldo2_on => EnableLdo2,
            (PMIC_PAGE, LDO2_CTRL, STATUS) if self.ldo2_on => DisableLdo2,
            (GPIO_PAGE, SET_OUT, GPIO4) => SetGpio4,
            (GPIO_PAGE, CLEAR_OUT, GPIO4) => ClearGpio4,
            _ => panic!("unexpected PMIC write {device:#x}/{register:#x} = {value:#x}"),
        };
        match operation {
            EnableLdo2 => self.ldo2_on = true,
            DisableLdo2 => self.ldo2_on = false,
            SetGpio4 => self.gpio4_high = true,
            ClearGpio4 => self.gpio4_high = self.gpio4_stuck_high,
        }
        self.writes.push(operation);
        self.events.push(Event::Supply(operation));
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AfterLoss {
    AcceptTransfers,
    RejectTransfers,
}

/// Apply one write and lose its ACK. Recovery is a property of the bus,
/// independent of the PMIC latch and the selected failure point.
pub struct FaultBus {
    pub chip: Supplies,
    pub lose_ack_on: Option<Write>,
    pub after_loss: AfterLoss,
}

impl FaultBus {
    pub fn new(operation: Write, after_loss: AfterLoss) -> Self {
        Self {
            chip: Supplies::default(),
            lose_ack_on: Some(operation),
            after_loss,
        }
    }

    fn ready(&self) -> Result<(), ()> {
        if self.lose_ack_on.is_none() && self.after_loss == AfterLoss::RejectTransfers {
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
        self.chip.write(device, register, value)?;
        if self.lose_ack_on.is_some() && self.lose_ack_on.as_ref() == self.chip.writes.last() {
            self.lose_ack_on = None;
            return Err(());
        }
        Ok(())
    }
}
