//! Boot configuration independent of the transport that supplies it.
pub mod firmware;
#[cfg(feature = "ram-info")]
pub mod memory;
pub mod request;
pub mod source;
