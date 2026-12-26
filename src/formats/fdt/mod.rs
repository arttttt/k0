//! Flattened device tree reader and bounded edits of packed v17 trees.
mod device;
mod packed;
mod reader;
#[cfg(feature = "display")]
pub(crate) mod simplefb;
pub(crate) mod wire;
pub(crate) mod writer;

pub use device::{Device, resolve};
pub use packed::{Item, visit_packed};
pub(crate) use packed::{MAX_NAME, name_char};
#[cfg(any(feature = "verify", feature = "ram-info"))]
pub(crate) use reader::cstr;
pub(crate) use reader::{MAX_TREE, word};
pub use reader::{Node, Packed, empty_reservations, tree_size, visit_nodes};
