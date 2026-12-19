//! Hardware-independent boot checks. No allocator or runtime initialization.
#![no_std]
#![forbid(unsafe_code)]

pub mod boot;
pub mod linux;
#[path = "drivers/mmc/emmc.rs"]
pub mod mmc;
pub mod storage;

#[cfg(test)]
extern crate std;
