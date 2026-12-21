//! A verified Linux tree may request the active display by controller phandle.
use crate::{
    boot::framebuffer::Framebuffer,
    formats::fdt::{self, Device, simplefb},
};

/// Call only for the selected signed plan. A refusal leaves the prepared tree intact.
pub fn publish<D: Device>(tree: &mut [u8], frame: Framebuffer) -> Option<usize> {
    let display = fdt::resolve::<D>(tree, b"k0,framebuffer-handoff-v1")?;
    simplefb::publish(tree, display, frame)
}
