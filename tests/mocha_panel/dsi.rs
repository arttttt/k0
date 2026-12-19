//! Independent register model for the Tegra124 calibration engine and DSI hosts.
//! Use byte offsets throughout. DSI register numbers in the TRM are word offsets.
use core::cell::{Cell, RefCell};
use k0::drivers::Registers;
use std::collections::BTreeMap;

#[derive(Default)]
struct RegisterFile(RefCell<BTreeMap<usize, u32>>);

impl RegisterFile {
    fn read(&self, offset: usize) -> u32 {
        assert!(offset.is_multiple_of(4));
        self.0.borrow().get(&offset).copied().unwrap_or_default()
    }

    fn set(&self, offset: usize, value: u32) {
        assert!(offset.is_multiple_of(4));
        self.0.borrow_mut().insert(offset, value);
    }
}

#[derive(Default)]
pub struct MipiCalibration {
    regs: RegisterFile,
    pub writes: Cell<usize>,
}

impl Registers for MipiCalibration {
    fn read(&self, offset: usize) -> u32 {
        self.regs.read(offset)
    }

    fn write(&self, offset: usize, value: u32) {
        const CONTROL: usize = 0;
        const STATUS: usize = 0x08;
        const START: u32 = 1;
        const DONE: u32 = 1 << 16;
        self.writes.set(self.writes.get() + 1);
        match offset {
            CONTROL if value & START != 0 => self.regs.set(STATUS, DONE),
            STATUS => self.regs.set(STATUS, self.read(STATUS) & !value),
            _ => self.regs.set(offset, value),
        }
    }
}

pub const WR_DATA: usize = 4 * 0x0a;
pub const POWER: usize = 4 * 0x0b;
pub const HOST_CONTROL: usize = 4 * 0x0f;
pub const CONTROL: usize = 4 * 0x10;
const TRIGGER: usize = 4 * 0x13;
const STATUS: usize = 4 * 0x15;
pub const PHY_TIMING_0: usize = 4 * 0x3c;
pub const PHY_TIMING_1: usize = 4 * 0x3d;
pub const PHY_TIMING_2: usize = 4 * 0x3e;
pub const BTA_TIMING: usize = 4 * 0x3f;
pub const TIMEOUT_0: usize = 4 * 0x44;
pub const TIMEOUT_1: usize = 4 * 0x45;
const PAD_CONTROL_0: usize = 4 * 0x4b;
const PAD_CONTROL_3: usize = 4 * 0x51;
const GANGED_START: usize = 4 * 0x54;
const HOST_ENABLE: u32 = 1;
const VIDEO_ENABLE: u32 = 1 << 1;
const IDLE: u32 = 1 << 10;
const HOST_TRIGGER: u32 = 1 << 1;
const LP_HOST_CONTROL: u32 = 0x10_2003; // CRC reset, host trigger, CS and ECC.
pub const RGB888_VIDEO: u32 = 0x3032; // Four lanes, RGB888, video enabled.

// Exact short packets on the wire, independent of the command encoder.
// Low byte is the packet type, followed by the opcode and optional parameter.
pub const EXIT_SLEEP: u32 = 0x1105;
const FULL_BRIGHTNESS: u32 = 0xff5115;
const CABC_UI: u32 = 0x015515;
const DISPLAY_CONTROL: u32 = 0x2c5315;
const DISPLAY_ON: u32 = 0x2905;
const DISPLAY_OFF: u32 = 0x2805;
const ENTER_SLEEP: u32 = 0x1005;
pub const PANEL_CYCLE: [u32; 7] = [
    EXIT_SLEEP,
    FULL_BRIGHTNESS,
    CABC_UI,
    DISPLAY_CONTROL,
    DISPLAY_ON,
    DISPLAY_OFF,
    ENTER_SLEEP,
];

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostFault {
    #[default]
    None,
    DropWrite(usize),
    Busy,
}

#[derive(Default)]
pub struct DsiHost {
    regs: RegisterFile,
    pub writes: Cell<usize>,
    pub packets: RefCell<Vec<u32>>,
    fault: HostFault,
}

impl DsiHost {
    pub fn reset() -> Self {
        let host = Self::default();
        // Tegra124 hardware reset values, distinct from a cleared bank.
        host.regs.set(HOST_CONTROL, 0x43);
        host.regs.set(PAD_CONTROL_0, 0x010f_010f);
        host.regs.set(PAD_CONTROL_3, 0x1000_0000);
        host
    }

    pub fn faulty(fault: HostFault) -> Self {
        Self {
            fault,
            ..Self::default()
        }
    }

    pub fn streaming() -> Self {
        let host = Self::default();
        host.regs.set(CONTROL, RGB888_VIDEO);
        host
    }

    pub fn first_column(&self) -> u32 {
        self.read(GANGED_START)
    }
}

impl Registers for DsiHost {
    fn read(&self, offset: usize) -> u32 {
        let value = self.regs.read(offset);
        if offset == TRIGGER && value != 0 {
            self.regs.set(TRIGGER, 0);
        }
        value
    }

    fn write(&self, offset: usize, value: u32) {
        self.writes.set(self.writes.get() + 1);
        if self.fault == HostFault::DropWrite(offset) {
            return;
        }
        match offset {
            CONTROL => {
                if value == HOST_ENABLE {
                    assert_eq!(self.read(POWER), 1);
                    assert_eq!(self.read(HOST_CONTROL), LP_HOST_CONTROL);
                }
                let idle = value & VIDEO_ENABLE == 0 && self.fault != HostFault::Busy;
                self.regs.set(STATUS, if idle { IDLE } else { 0 });
            }
            TRIGGER => {
                assert_eq!(value, HOST_TRIGGER);
                assert_eq!(self.read(CONTROL), HOST_ENABLE);
                self.packets.borrow_mut().push(self.read(WR_DATA));
            }
            _ => {}
        }
        self.regs.set(offset, value);
    }
}
