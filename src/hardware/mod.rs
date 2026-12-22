//! Trusted ARM entry and physical access. Keep the public surface safe.
mod arch;
mod entry;
#[cfg(any(feature = "storage", feature = "display"))]
pub(crate) mod soc;

pub(crate) use entry::Firmware;

#[cfg(feature = "ext4")]
pub(crate) use arch::stack_used;
#[cfg(feature = "app-profile")]
pub(crate) use arch::system_control;

#[cfg(any(feature = "storage", feature = "display"))]
pub(crate) use entry::EntryMemory;
