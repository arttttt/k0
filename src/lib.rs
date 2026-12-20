//! Safe components for the firmware and host tests.
#![no_std]
#![forbid(unsafe_code)]

pub mod boot;
pub mod config;
#[cfg(any(feature = "storage", feature = "display"))]
pub mod drivers;
#[cfg(feature = "fastboot")]
pub mod fastboot;
#[cfg(any(feature = "android", feature = "zip"))]
pub mod formats;
#[cfg(feature = "ext4")]
pub mod fs;
pub mod linux;
#[cfg(feature = "stage")]
pub mod loader;
#[cfg(any(feature = "storage", feature = "display"))]
pub mod probe;
#[cfg(feature = "storage")]
pub mod storage;

#[cfg(test)]
extern crate std;
