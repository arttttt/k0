//! Publish a linear RGBA scanout and its matching no-map reservation.
//! Append both nodes in one preflighted edit of the selected Linux tree.
use super::{
    empty_reservations,
    fdt::{MAX_TREE, Packed},
    visit_nodes,
    writer::{self, Writer},
};

#[derive(Clone, Copy)]
pub struct Controller {
    /// Absolute path of the primary display engine in the signed tree.
    pub path: &'static str,
    pub compatible: &'static str,
}

/// One tightly packed little-endian RGBA surface already in scanout.
#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub controller: Controller,
    pub address: u32,
    pub width: u16,
    pub height: u16,
}

impl Controller {
    /// Only the root of the selected tree can request a handoff. Check the
    /// entire controller path, including the status of each ancestor.
    fn requested(self, tree: &[u8]) -> Option<u32> {
        let path = self.path.strip_prefix('/')?;
        let depth = path.split('/').count();
        let mut matched = 0;
        let mut requested = None;
        let mut found = false;
        visit_nodes(tree, |node| {
            if node.depth == 0 {
                let [value] = node.properties([b"k0,framebuffer-handoff-v1"])?;
                let id = u32::from_be_bytes(value?.try_into().ok()?);
                if matches!(id, 0 | u32::MAX) {
                    return None;
                }
                requested = Some(id);
            }
            let [handle, alias, status, compat] =
                node.properties([b"phandle", b"linux,phandle", b"status", b"compatible"])?;
            matched = matched.min(node.depth.saturating_sub(1));
            if matched < depth
                && node.depth == matched + 1
                && path.split('/').nth(matched)?.as_bytes() == node.name
            {
                if !matches!(status, None | Some(b"ok\0" | b"okay\0")) {
                    return None;
                }
                matched += 1;
            }
            let id = requested?.to_be_bytes();
            if matched == depth && node.depth == depth {
                if found
                    || handle != Some(&id)
                    || alias.is_some_and(|v| v != id)
                    || !compat?
                        .strip_suffix(&[0])?
                        .split(|b| *b == 0)
                        .any(|s| s == self.compatible.as_bytes())
                {
                    return None;
                }
                found = true;
            } else if handle == Some(&id) || alias == Some(&id) {
                return None;
            }
            Some(())
        })?;
        requested.filter(|_| found)
    }
}

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const TWO: &[u8] = &2u32.to_be_bytes();

fn begin(edits: &mut Writer<'_>, name: &[u8], reg: &[u8]) -> Option<()> {
    edits.word(BEGIN_NODE)?;
    edits.bytes(name, true)?;
    edits.property(c"reg", reg)
}

fn disjoint(reg: &[u8], frame: core::ops::Range<u64>) -> Option<()> {
    let (ranges, tail) = reg.as_chunks::<16>();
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

impl Framebuffer {
    /// Accept a validated packed v17 tree with an empty reservation map,
    /// two-cell fixed reservations and a prepared /chosen. Refusal leaves
    /// the entire buffer, including the unused tail, untouched.
    pub fn publish(&self, tree: &mut [u8]) -> Option<usize> {
        let display = self.controller.requested(tree)?;
        if self.address == 0 || self.width == 0 || self.height == 0 {
            return None;
        }
        let stride = u32::from(self.width) * 4;
        let length = stride.checked_mul(u32::from(self.height))?;
        let end = self.address.checked_add(length)?;
        let frame = u64::from(self.address)..u64::from(end);
        let mut name = *b"framebuffer@00000000";
        let prefix = b"framebuffer@".len();
        let mut address = self.address;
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
        let reg = ((u128::from(self.address) << 64) | u128::from(length)).to_be_bytes();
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
            if node.depth == 2
                && matches!(parent, b"reserved-memory" | b"chosen")
                && node.name == name
            {
                return None;
            }
            if node.depth == 2 && parent == b"reserved-memory" {
                disjoint(node.properties([b"reg"])?[0]?, frame.clone())?;
            }
            if node.properties([b"compatible"])?[0]
                .is_some_and(|v| v.split(|b| *b == 0).any(|s| s == b"simple-framebuffer"))
            {
                return None;
            }
            let (slot, expected) = match (node.depth, node.name) {
                (1, b"chosen") => (&mut chosen, [None; 3]),
                (1, b"reserved-memory") => (&mut reserved, [Some(TWO), Some(TWO), Some(&[][..])]),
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
        edits.property(c"#address-cells", TWO)?;
        edits.property(c"#size-cells", TWO)?;
        edits.property(c"ranges", &[])?;
        begin(&mut edits, name, &reg)?;
        edits.property(c"compatible", b"simple-framebuffer\0")?;
        edits.property(c"display", &display.to_be_bytes())?;
        edits.property(c"width", &u32::from(self.width).to_be_bytes())?;
        edits.property(c"height", &u32::from(self.height).to_be_bytes())?;
        edits.property(c"stride", &stride.to_be_bytes())?;
        edits.property(c"format", b"a8b8g8r8\0")?;
        edits.property(c"status", b"okay\0")?;
        edits.word(END_NODE)?;
        let split = edits.used;
        begin(&mut edits, name, &reg)?;
        edits.property(c"no-map", &[])?;
        edits.word(END_NODE)?;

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
}
