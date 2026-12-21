//! Flattened device tree reader and bounded edits of packed v17 trees.
mod device;
mod reader;
#[cfg(feature = "display")]
pub(crate) mod simplefb;
pub(crate) mod wire;
pub(crate) mod writer;

pub use device::{Device, resolve};
#[cfg(feature = "verify")]
pub(crate) use reader::cstr;
pub(crate) use reader::{MAX_TREE, Packed, word};
pub use reader::{Node, empty_reservations, tree_size, visit_nodes};
