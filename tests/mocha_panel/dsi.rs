//! Independent register model for the Tegra124 calibration engine and DSI hosts.
//! Use byte offsets throughout. DSI register numbers in the TRM are word offsets.
use super::{Event, Timeline};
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
    pub starts: Cell<usize>,
    regs: RegisterFile,
    pub writes: Cell<usize>,
}

fn check_calibration_offset(offset: usize) {
    // MIPI_CAL control/status, CSI and DSI data, bias, then clock pads.
    const DATA_PADS: [usize; 7] = [0x14, 0x18, 0x1c, 0x20, 0x24, 0x38, 0x3c];
    const BIAS: [usize; 3] = [0x58, 0x5c, 0x60];
    const CLOCK_PADS: [usize; 5] = [0x64, 0x68, 0x6c, 0x70, 0x74];
    assert!(
        matches!(offset, CAL_CONTROL | CAL_STATUS)
            || DATA_PADS.contains(&offset)
            || BIAS.contains(&offset)
            || CLOCK_PADS.contains(&offset),
        "unexpected MIPI_CAL register {offset:#x}"
    );
}

const CAL_CONTROL: usize = 0;
const CAL_STATUS: usize = 0x08;

impl Registers for MipiCalibration {
    fn read(&self, offset: usize) -> u32 {
        check_calibration_offset(offset);
        self.regs.read(offset)
    }

    fn write(&self, offset: usize, value: u32) {
        check_calibration_offset(offset);
        const START: u32 = 1;
        const DONE: u32 = 1 << 16;
        self.writes.set(self.writes.get() + 1);
        match offset {
            CAL_CONTROL if value & START != 0 => {
                assert_eq!(self.read(CAL_STATUS), 0, "stale calibration result");
                self.starts.set(self.starts.get() + 1);
                self.regs.set(CAL_STATUS, DONE);
            }
            CAL_STATUS => self.regs.set(CAL_STATUS, self.read(CAL_STATUS) & !value),
            _ => self.regs.set(offset, value),
        }
    }
}

const SOL_DELAY: usize = 4 * 0x11;
const THRESHOLD: usize = 4 * 0x12;
const PACKET_SEQUENCE: std::ops::Range<usize> = (4 * 0x23)..(4 * 0x2f);
const PACKET_LENGTH: std::ops::Range<usize> = (4 * 0x34)..(4 * 0x38);
const TIMEOUT_TALLY: usize = 4 * 0x46;
const PAD_CONTROL_1: usize = 4 * 0x4f;
const PAD_CONTROL_4: usize = 4 * 0x52;
const GANGED_CONTROL: usize = 4 * 0x53;
const GANGED_SIZE: usize = 4 * 0x55;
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
const TRIGGER_HOST_TRANSFER: u32 = 1 << 1; // TRIGGER register, host FIFO.
const LP_HOST_CONTROL: u32 = 0x10_2003; // CRC reset, host trigger, CS and ECC.
pub const RGB888_VIDEO: u32 = 0x3032; // Four lanes, RGB888, video enabled.

// Exact short packets on the wire, independent of the command encoder.
// Low byte is the packet type, followed by the opcode and optional parameter.
pub const EXIT_SLEEP: u32 = 0x1105;
pub const FULL_BRIGHTNESS: u32 = 0xff5115;
pub const CABC_STILL: u32 = 0x025515;
pub const CABC_UI: u32 = 0x015515;
pub const DISPLAY_CONTROL: u32 = 0x2c5315;
pub const DISPLAY_ON: u32 = 0x2905;
pub const DISPLAY_OFF: u32 = 0x2805;
pub const ENTER_SLEEP: u32 = 0x1005;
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
    packets: RefCell<Vec<u32>>,
    staged: Cell<Option<u32>>,
    pub events: Timeline,
    video_access: Cell<bool>,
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

    fn check_offset(&self, offset: usize) {
        let common = matches!(offset, WR_DATA | POWER | HOST_CONTROL | CONTROL | TRIGGER
            | STATUS | PHY_TIMING_0..=BTA_TIMING | TIMEOUT_0..=TIMEOUT_TALLY | PAD_CONTROL_0
            | PAD_CONTROL_1..=PAD_CONTROL_4 | GANGED_CONTROL);
        let video = matches!(offset, SOL_DELAY | THRESHOLD | GANGED_START | GANGED_SIZE)
            || PACKET_SEQUENCE.contains(&offset)
            || PACKET_LENGTH.contains(&offset);
        assert!(
            common || (video && self.video_access.get()),
            "unexpected DSI register {offset:#x}"
        );
    }

    pub fn allow_video(&self) {
        self.video_access.set(true);
    }

    pub fn expect_packets(&self, expected: &[u32]) {
        assert_eq!(*self.packets.borrow(), expected);
        assert_eq!(self.staged.get(), None, "payload without a trigger");
    }

    pub fn first_column(&self) -> u32 {
        self.read(GANGED_START)
    }
}

impl Registers for DsiHost {
    fn read(&self, offset: usize) -> u32 {
        self.check_offset(offset);
        let value = self.regs.read(offset);
        if offset == TRIGGER && value != 0 {
            self.regs.set(TRIGGER, 0);
        }
        value
    }

    fn write(&self, offset: usize, value: u32) {
        self.writes.set(self.writes.get() + 1);
        self.check_offset(offset);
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
            WR_DATA => {
                assert_eq!(
                    self.staged.replace(Some(value)),
                    None,
                    "overwritten payload"
                );
            }
            TRIGGER => {
                assert_eq!(value, TRIGGER_HOST_TRANSFER);
                assert_eq!(self.read(CONTROL), HOST_ENABLE);
                let payload = self.staged.take().expect("trigger without a payload");
                self.packets.borrow_mut().push(payload);
                self.events.push(Event::Packet(payload));
            }
            _ => {}
        }
        self.regs.set(offset, value);
    }
}

#[test]
fn trigger_is_observable_once_and_calibration_done_is_sticky() {
    // Exercise byte addresses independently of the model's word table.
    const HOST_CONTROL_BYTE: usize = 0x3c;
    const CONTROL_BYTE: usize = 0x40;
    const POWER_BYTE: usize = 0x2c;
    const TRIGGER_BYTE: usize = 0x4c;
    const DATA_BYTE: usize = 0x28;
    let host = DsiHost::reset();
    host.write(POWER_BYTE, 1);
    host.write(HOST_CONTROL_BYTE, LP_HOST_CONTROL);
    host.write(CONTROL_BYTE, HOST_ENABLE);
    host.write(DATA_BYTE, EXIT_SLEEP);
    host.write(TRIGGER_BYTE, TRIGGER_HOST_TRANSFER);
    assert_eq!(host.read(TRIGGER_BYTE), TRIGGER_HOST_TRANSFER);
    assert_eq!(host.read(TRIGGER_BYTE), 0);
    host.expect_packets(&[EXIT_SLEEP]);

    let calibration = MipiCalibration::default();
    const START: u32 = 1;
    const DONE: u32 = 1 << 16;
    calibration.write(CAL_CONTROL, START);
    assert_eq!(calibration.read(CAL_CONTROL) & START, 0);
    assert_eq!(calibration.read(CAL_STATUS), DONE);
    calibration.write(CAL_STATUS, 0);
    assert_eq!(calibration.read(CAL_STATUS), DONE);
    calibration.write(CAL_STATUS, DONE);
    assert_eq!(calibration.read(CAL_STATUS), 0);
}
