//! Boot report wire sizes and source identifiers. Both layouts keep the
//! original offsets for the signed identities and the pending ticket.
pub const PROPERTY: &core::ffi::CStr = c"k0,boot-result";
pub const V1_SIZE: usize = 128;
pub const V2_SIZE: usize = 176;
pub const DISK: u8 = 1;
pub const EMBEDDED: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Medium {
    Emmc = 1,
    Sd = 2,
}

pub fn supported_size(size: usize) -> bool {
    matches!(size, V1_SIZE | V2_SIZE)
}

/// V1 has no space for a medium or a GPT name. Source 1 means eMMC APP.
pub fn legacy_source(medium: Medium, partition: &str) -> bool {
    medium == Medium::Emmc && partition == "APP"
}

pub mod field {
    use core::ops::Range;
    pub const HEADER: Range<usize> = 0..5;
    pub const VERSION: usize = 4;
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
    pub const MEDIUM: usize = super::V1_SIZE;
    pub const LABEL_SIZE: usize = MEDIUM + 1;
    pub const LABEL: usize = LABEL_SIZE + 1;
}
