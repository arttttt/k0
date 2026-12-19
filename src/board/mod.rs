#![forbid(unsafe_code)]

#[cfg(feature = "mocha")]
mod mocha;
#[cfg(feature = "mocha")]
pub(crate) use mocha::start;

#[cfg(all(feature = "mocha", feature = "stage"))]
pub(crate) use mocha::memory::STAGING;
