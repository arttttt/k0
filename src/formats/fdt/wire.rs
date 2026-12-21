//! Byte offsets and structure tags shared by FDT v17 readers and writers.
pub const WORD: usize = size_of::<u32>();
pub const RESERVATION_BYTES: usize = 2 * size_of::<u64>();

pub const MAGIC: usize = 0xd00d_feed;
pub const VERSION: usize = 17;
pub const LAST_COMPATIBLE: usize = 16;

pub const MAGIC_OFFSET: usize = 0;
pub const TOTAL_SIZE: usize = 4;
pub const STRUCT_OFFSET: usize = 8;
pub const STRINGS_OFFSET: usize = 12;
pub const RESERVE_OFFSET: usize = 16;
pub const VERSION_OFFSET: usize = 20;
pub const COMPATIBLE_OFFSET: usize = 24;
pub const STRINGS_SIZE: usize = 32;
pub const STRUCT_SIZE: usize = 36;
pub const HEADER_BYTES: usize = 40;

pub const BEGIN_NODE: usize = 1;
pub const END_NODE: usize = 2;
pub const PROP: usize = 3;
pub const NOP: usize = 4;
pub const END: usize = 9;

// A property starts with the tag, value length and offset of its name.
pub const PROP_LEN: usize = WORD;
pub const PROP_NAME: usize = 2 * WORD;
pub const PROP_HEADER: usize = 3 * WORD;
