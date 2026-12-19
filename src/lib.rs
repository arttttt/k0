//! Hardware-independent boot checks. No allocator or runtime initialization.
#![no_std]
#![forbid(unsafe_code)]

pub mod boot;
pub mod linux;
#[path = "drivers/mmc/emmc.rs"]
pub mod mmc;

#[cfg(test)]
extern crate std;
