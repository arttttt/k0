#[cfg(target_arch = "arm")]
mod arm32;

#[cfg(feature = "logo")]
pub(crate) use arm32::fill_words;
#[cfg(feature = "ext4")]
pub(crate) use arm32::stack_used;
#[cfg(feature = "app-profile")]
pub(crate) use arm32::system_control;
