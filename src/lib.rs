//! Safe components for the firmware and host tests.
#![no_std]
#![forbid(unsafe_code)]

pub mod boot;
pub mod linux;
#[cfg(any(feature = "storage", feature = "display"))]
pub mod drivers;
#[cfg(any(feature = "storage", feature = "display"))]
pub mod probe;
#[cfg(feature = "storage")]
pub mod storage;

#[cfg(test)]
extern crate std;
