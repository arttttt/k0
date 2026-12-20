//! Trusted ARM entry and physical access. Keep the public surface safe.
mod arch;
mod entry;
#[cfg(any(feature = "storage", feature = "display"))]
pub(crate) mod soc;

pub(crate) use entry::Firmware;

#[cfg(feature = "logo")]
pub(crate) use arch::physical_access;
#[cfg(feature = "ext4")]
pub(crate) use arch::stack_used;

#[cfg(any(feature = "storage", feature = "display"))]
pub(crate) use entry::EntryMemory;
