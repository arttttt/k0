//! Image and archive readers over bounded byte sources.
#[cfg(feature = "android")]
pub mod android;
#[cfg(feature = "zip")]
pub mod zip;
