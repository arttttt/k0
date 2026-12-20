//! Board selection for the Cargo build script. Keep host tests board-free.
#[cfg(feature = "mocha")]
#[path = "mocha/link.rs"]
mod port;
pub use port::configure;
