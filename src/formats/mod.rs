//! On-disk and handoff formats.
#[cfg(feature = "android")]
pub mod android;
pub mod k0br;
#[cfg(feature = "zip")]
pub mod zip;
