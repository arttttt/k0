//! Hardware-independent boot checks. No allocator or runtime initialization.
#![no_std]
#![forbid(unsafe_code)]

pub mod boot;
pub mod linux;

#[cfg(test)]
extern crate std;
