#[cfg(target_arch = "arm")]
mod arm32;

#[cfg(all(feature = "icache", feature = "app-profile"))]
pub(crate) use arm32::Usage;
#[cfg(feature = "logo")]
pub(crate) use arm32::fill_words;
#[cfg(feature = "ext4")]
pub(crate) use arm32::stack_used;
#[cfg(feature = "icache")]
pub(crate) use arm32::{CachedHash, Midr, QualifiedEntry};
#[cfg(feature = "app-profile")]
pub(crate) use arm32::{processor, system_control};
