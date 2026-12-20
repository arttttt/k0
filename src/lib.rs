//! Safe components for the firmware and host tests.
#![no_std]
#![forbid(unsafe_code)]

pub mod boot;
#[cfg(any(feature = "storage", feature = "display"))]
pub mod drivers;
#[cfg(any(feature = "android", feature = "zip"))]
pub mod formats;
#[cfg(feature = "ext4")]
pub mod fs;
pub mod linux;
#[cfg(feature = "verify")]
pub mod manifest;
#[cfg(any(feature = "storage", feature = "display"))]
pub mod probe;
#[cfg(feature = "verify")]
pub mod release;
pub mod source;
#[cfg(feature = "stage")]
pub mod stage;
#[cfg(feature = "storage")]
pub mod storage;

#[cfg(test)]
extern crate std;
