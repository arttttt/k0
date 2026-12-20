#[cfg(target_arch = "arm")]
mod arm32;

#[cfg(feature = "ext4")]
pub(crate) use arm32::stack_used;
#[cfg(feature = "logo")]
pub(crate) use arm32::{fill_words, physical_access};
