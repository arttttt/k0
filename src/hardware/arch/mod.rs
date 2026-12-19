#[cfg(target_arch = "arm")]
mod arm32;

#[cfg(feature = "logo")]
pub(crate) use arm32::physical_access;
#[cfg(feature = "ext4")]
pub(crate) use arm32::stack_used;
