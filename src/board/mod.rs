#![forbid(unsafe_code)]

#[cfg(feature = "logo")]
mod logo;

#[cfg(feature = "mocha")]
mod mocha;
#[cfg(feature = "mocha")]
pub(crate) use mocha::{Destination, start};

#[cfg(feature = "mocha")]
pub(crate) use mocha::memory::{MEMORY, RESERVED};
