#![forbid(unsafe_code)]

#[cfg(feature = "mocha")]
mod mocha;
#[cfg(feature = "mocha")]
pub(crate) use mocha::{Destination, start};

#[cfg(all(feature = "mocha", any(feature = "stage", feature = "logo")))]
pub(crate) use mocha::memory::STAGING;
