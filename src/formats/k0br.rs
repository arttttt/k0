//! K0BR v2 wire layout and source identifiers.
pub const PROPERTY: &core::ffi::CStr = c"k0,boot-result";
pub const HEADER: &[u8; 5] = b"K0BR\x02";
pub const SIZE: usize = 176;
pub const DISK: u8 = 1;
pub const EMBEDDED: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Medium {
    Emmc = 1,
    Sd = 2,
}

pub mod field {
    use core::ops::Range;
    pub const HEADER: Range<usize> = 0..super::HEADER.len();
    pub const SOURCE: usize = 5;
    pub const ROLE: usize = 6;
    pub const REASON: usize = 7;
    pub const GENERATION: Range<usize> = 8..16;
    pub const ACTUAL: Range<usize> = 16..48;
    pub const PLAN: Range<usize> = 48..80;
    pub const ATTEMPT: usize = 80;
    pub const LIMIT: usize = 81;
    pub const PROFILE: usize = 82;
    pub const REQUESTED: usize = 83;
    pub const WATCHDOG_MS: Range<usize> = 84..88;
    pub const REQUESTED_HASH: Range<usize> = 88..120;
    // The eight reserved bytes after REQUESTED_HASH must remain zero.
    pub const MEDIUM: usize = 128;
    pub const LABEL_SIZE: usize = MEDIUM + 1;
    pub const LABEL: usize = LABEL_SIZE + 1;
}
