//! On-disk and handoff formats.
#[cfg(feature = "android")]
pub mod android;
pub mod fdt;
pub mod k0br;
pub mod zimage;
#[cfg(feature = "zip")]
pub mod zip;

/// gzip identification bytes followed by the DEFLATE method.
#[cfg(feature = "android")]
pub const GZIP_DEFLATE: &[u8] = &[0x1f, 0x8b, 8];
