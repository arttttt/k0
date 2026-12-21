//! Prepare the selected kernel's arguments and optional display handoff.
pub mod chosen;
#[cfg(feature = "display")]
pub mod handoff;
