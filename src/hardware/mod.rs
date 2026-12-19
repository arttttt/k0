//! Trusted ARM entry and physical access. Keep the public surface safe.
mod arch;
mod entry;
#[cfg(any(feature = "storage", feature = "display"))]
pub(crate) mod soc;

pub(crate) use entry::Firmware;
