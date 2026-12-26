#![forbid(unsafe_code)]

#[cfg(feature = "logo")]
mod logo;

#[cfg(feature = "mocha")]
mod mocha;
#[cfg(feature = "mocha")]
pub(crate) use mocha::Destination;
#[cfg(all(feature = "mocha", feature = "ram-info"))]
pub(crate) use mocha::ram_info::start;
#[cfg(all(feature = "mocha", not(feature = "ram-info")))]
pub(crate) use mocha::start;

#[cfg(feature = "mocha")]
pub(crate) use mocha::memory::{MEMORY, RESERVED};
