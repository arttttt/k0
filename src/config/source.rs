//! Validated location of a boot input. Selecting bytes grants no right
//! to execute them. The firmware transport and probe buffers live elsewhere.

/// The local working override is a sibling of the signed plan.
#[cfg(feature = "split")]
pub(crate) const WORKING_SUFFIX: &str = ".working";

#[derive(Debug, PartialEq, Eq)]
pub struct BootSource<'a> {
    partition: &'a str,
    path: &'a str,
    member: Option<&'a str>,
}

#[cfg(feature = "storage")]
pub(crate) fn valid_label(name: &[u8]) -> bool {
    (1..=crate::storage::gpt::LABEL_UNITS).contains(&name.len())
        && name
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
}

impl<'a> BootSource<'a> {
    pub fn partition(&self) -> &'a str {
        self.partition
    }

    pub fn path(&self) -> &'a str {
        self.path
    }

    pub fn member(&self) -> Option<&'a str> {
        self.member
    }

    #[cfg(feature = "ext4")]
    pub fn new(partition: &'a str, path: &'a str, member: Option<&'a str>) -> Option<Self> {
        if !valid_label(partition.as_bytes()) || !crate::fs::valid_path(path) {
            return None;
        }
        #[cfg(feature = "zip")]
        if member.is_some_and(|s| !crate::formats::zip::valid_name(s.as_bytes())) {
            return None;
        }
        #[cfg(not(feature = "zip"))]
        if member.is_some() {
            return None;
        }
        Some(Self {
            partition,
            path,
            member,
        })
    }
}
