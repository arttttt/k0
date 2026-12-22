//! Trusted ARM entry and physical access. Keep the public surface safe.
mod arch;
mod entry;
#[cfg(any(feature = "storage", feature = "display"))]
pub(crate) mod soc;
#[cfg(any(feature = "logo", feature = "dcache"))]
mod window;

pub(crate) use entry::Firmware;

#[cfg(all(feature = "icache", feature = "app-profile"))]
pub(crate) use arch::Usage;
#[cfg(feature = "ext4")]
pub(crate) use arch::stack_used;
#[cfg(feature = "icache")]
pub(crate) use arch::{CachedHash, Midr, QualifiedEntry};
#[cfg(feature = "app-profile")]
pub(crate) use arch::{processor, system_control};

#[cfg(any(feature = "storage", feature = "display"))]
pub(crate) use entry::EntryMemory;
