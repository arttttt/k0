//! Source codes of K0BR v1. The strings describe wire semantics only.
/// This source identifies the embedded payload already in RAM.
pub const EMBEDDED_LNX: u8 = 2;

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum KitSource {
    EmmcApp = 1,
}

impl KitSource {
    /// A v1 report cannot represent an arbitrary GPT label.
    pub fn matches(self, partition: &str) -> bool {
        match self {
            Self::EmmcApp => partition == "APP",
        }
    }
}
