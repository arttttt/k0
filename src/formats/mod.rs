//! On-disk and handoff formats.
#[cfg(feature = "android")]
pub mod android;
#[cfg(feature = "split")]
pub mod k0br;
#[cfg(feature = "zip")]
pub mod zip;
