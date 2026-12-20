//! Tegra124 DSI word indices and fields from t12x/ardsi.h.
//! RD_DATA is intentionally absent. Reading it consumes FIFO contents.
pub const POWER: usize = 0x0b;
pub const CONTROL: usize = 0x10;
pub const STATUS: usize = 0x15;
pub const GANGED: usize = 0x53;
pub const START: usize = 0x54;
pub const SIZE: usize = 0x55;

pub const POWER_ENABLE: u32 = 1;
pub const GANGED_ENABLE: u32 = 1;
pub const HOST_ENABLE: u32 = 1;
const VIDEO_ENABLE: u32 = 1 << 1;
const DC_SOURCE: u32 = 1 << 2;
const VIDEO_DCS: u32 = 1 << 3;
const LANES: u32 = 3 << 4;
const TX_TRIGGER: u32 = 3 << 8;
const DATA_FORMAT: u32 = 3 << 12;
const VIRTUAL_CHANNEL: u32 = 3 << 16;
pub const VIDEO_FIELDS: u32 = HOST_ENABLE
    | VIDEO_ENABLE
    | DC_SOURCE
    | VIDEO_DCS
    | LANES
    | TX_TRIGGER
    | DATA_FORMAT
    | VIRTUAL_CHANNEL;
pub const RGB888_FOUR_LANES: u32 = (3 << 12) | ((4 - 1) << 4);
pub const VIDEO: u32 = RGB888_FOUR_LANES | VIDEO_ENABLE;

pub const FIFO_FAULT: u32 = (1 << 9) | (1 << 8);

pub fn half_widths(columns: u32) -> u32 {
    (columns << 16) | columns
}

#[cfg(feature = "panel")]
pub mod host {
    // Word indices, as in the read-only register group.
    pub const HOST: usize = 0x0f;
    pub const TRIGGER: usize = 0x13;
    pub const PAD_CONTROL: [usize; 5] = [0x4b, 0x4f, 0x50, 0x51, 0x52];
    pub const TALLY: usize = 0x46;
    pub const HOST_SETTLE_US: u32 = 5_000;
    pub const RESET_HOLD_US: u32 = 300;
    pub const TRIGGER_HOST_TRANSFER: u32 = 1 << 1;
    pub const CRC_RESET: u32 = 1 << 20;
    pub const LP_WRITE: u32 = (2 << 12) | (1 << 1) | 1; // Host trigger, CS and ECC.
    pub const IDLE: u32 = 1 << 10;
    pub const RX_COUNT: u32 = 0x1f;
    // HTX, LRX and TA counter bytes. Bit 24 is a separate reset status.
    pub const TIMEOUT_COUNTERS: u32 = 0x00ff_ffff;
}
