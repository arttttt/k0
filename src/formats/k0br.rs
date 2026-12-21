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
