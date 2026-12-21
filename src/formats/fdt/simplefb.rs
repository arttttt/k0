//! Publish a linear RGBA scanout and its matching no-map reservation.
//! Append both nodes in one preflighted edit of the device tree.
use super::{
    MAX_TREE, Packed, empty_reservations, visit_nodes,
    wire::{BEGIN_NODE, END_NODE},
    writer::{self, Writer},
};
use crate::boot::framebuffer::{Framebuffer, PixelFormat};

const REG_BYTES: usize = 2 * size_of::<u64>();
const TWO_CELLS: &[u8] = &2u32.to_be_bytes();

fn begin(edits: &mut Writer<'_>, name: &[u8], reg: &[u8]) -> Option<()> {
    edits.word(BEGIN_NODE as u32)?;
    edits.bytes(name, true)?;
    edits.property(c"reg", reg)
}

fn disjoint(reg: &[u8], frame: core::ops::Range<u64>) -> Option<()> {
    let (ranges, tail) = reg.as_chunks::<REG_BYTES>();
    if ranges.is_empty() || !tail.is_empty() {
        return None;
    }
    for range in ranges {
        let start = u64::from_be_bytes(*range.first_chunk()?);
        let size = u64::from_be_bytes(*range.last_chunk()?);
        let end = start.checked_add(size)?;
        if size == 0 || (start < frame.end && end > frame.start) {
            return None;
        }
    }
    Some(())
}

/// Publish a linear framebuffer for a resolved controller phandle.
/// Size both nodes before changing the destination, including its unused tail.
pub(crate) fn publish(tree: &mut [u8], display: u32, frame: Framebuffer) -> Option<usize> {
    let range = frame.range()?;
    let length = range.end - range.start;
    let extent = u64::from(range.start)..u64::from(range.end);
    let format = match frame.format {
        PixelFormat::Rgba8888 => b"a8b8g8r8\0",
    };
    let mut name = *b"framebuffer@00000000";
    let prefix = b"framebuffer@".len();
    let mut address = frame.address;
    let mut pos = name.len();
    loop {
        pos -= 1;
        name[pos] = b"0123456789abcdef"[(address & 15) as usize];
        address >>= 4;
        if address == 0 {
            break;
        }
    }
    let used = prefix + name.len() - pos;
    name.copy_within(pos.., prefix);
    let name = &name[..used];
    let reg = ((u128::from(frame.address) << 64) | u128::from(length)).to_be_bytes();
    let Packed {
        size,
        structure,
        strings,
        ..
    } = Packed::read(tree)?;
    if !empty_reservations(tree) {
        return None;
    }
    let names = size - strings;

    let (mut chosen, mut reserved) = (None, None);
    let mut parent = &[][..];
    visit_nodes(tree, |node| {
        if node.depth == 1 {
            parent = node.name;
        }
        if node.depth == 2 && matches!(parent, b"reserved-memory" | b"chosen") && node.name == name
        {
            return None;
        }
        if node.depth == 2 && parent == b"reserved-memory" {
            disjoint(node.properties([b"reg"])?[0]?, extent.clone())?;
        }
        if node.properties([b"compatible"])?[0]
            .is_some_and(|v| v.split(|b| *b == 0).any(|s| s == b"simple-framebuffer"))
        {
            return None;
        }
        let (slot, expected) = match (node.depth, node.name) {
            (1, b"chosen") => (&mut chosen, [None; 3]),
            (1, b"reserved-memory") => (
                &mut reserved,
                [Some(TWO_CELLS), Some(TWO_CELLS), Some(&[][..])],
            ),
            _ => return Some(()),
        };
        if slot.replace(node.children_offset()).is_some()
            || node.properties([b"#address-cells", b"#size-cells", b"ranges"])? != expected
        {
            return None;
        }
        Some(())
    })?;
    let (chosen, reserved) = (chosen?, reserved?);
    // Keep both insertions in scratch until all bounds are known.
    // Upper bounds for both nodes and their property names. Writer
    // rejects an oversized edit before touching the destination.
    const TOKEN_CAPACITY: usize = 512;
    const NAME_CAPACITY: usize = 192;
    let mut tokens = [0; TOKEN_CAPACITY];
    let mut keys = [0; NAME_CAPACITY];
    let mut edits = Writer::new(&mut tokens, &mut keys, names);
    edits.property(c"#address-cells", TWO_CELLS)?;
    edits.property(c"#size-cells", TWO_CELLS)?;
    edits.property(c"ranges", &[])?;
    begin(&mut edits, name, &reg)?;
    edits.property(c"compatible", b"simple-framebuffer\0")?;
    edits.property(c"display", &display.to_be_bytes())?;
    edits.property(c"width", &u32::from(frame.width).to_be_bytes())?;
    edits.property(c"height", &u32::from(frame.height).to_be_bytes())?;
    edits.property(c"stride", &frame.stride.to_be_bytes())?;
    edits.property(c"format", format)?;
    edits.property(c"status", b"okay\0")?;
    edits.word(END_NODE as u32)?;
    let split = edits.used;
    begin(&mut edits, name, &reg)?;
    edits.property(c"no-map", &[])?;
    edits.word(END_NODE as u32)?;

    let total = size + edits.used + edits.named;
    if total > MAX_TREE || total > tree.len() {
        return None;
    }
    let (chosen_data, reserved_data) = edits.tokens[..edits.used].split_at(split);
    let mut inserts = [(chosen, chosen_data), (reserved, reserved_data)];
    if chosen > reserved {
        inserts.swap(0, 1);
    }
    let [(first, a), (second, b)] = inserts;
    tree.copy_within(second..size, second + edits.used);
    tree.copy_within(first..second, first + a.len());
    tree[first..first + a.len()].copy_from_slice(a);
    tree[second + a.len()..second + edits.used].copy_from_slice(b);
    tree[size + edits.used..total].copy_from_slice(&edits.names[..edits.named]);
    writer::header(tree, structure, strings + edits.used, total);
    Some(total)
}
