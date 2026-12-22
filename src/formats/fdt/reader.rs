//! Bounded traversal of a flattened device tree.
use super::wire::*;
use crate::boot::Error;

pub(crate) const MAX_TREE: usize = 2 * 1024 * 1024;

pub(crate) fn word(data: &[u8], offset: usize) -> Option<usize> {
    let bytes = data.get(offset..)?.first_chunk::<WORD>()?;
    Some(u32::from_be_bytes(*bytes) as usize)
}

pub fn tree_size(prefix: &[u8], available: u32) -> Result<usize, Error> {
    let size = word(prefix, TOTAL_SIZE).ok_or(Error::Tree)?;
    if word(prefix, MAGIC_OFFSET) != Some(MAGIC)
        || !(HEADER_BYTES..=MAX_TREE).contains(&size)
        || size > available as usize
    {
        return Err(Error::Tree);
    }
    Ok(size)
}

/// The firmware grant accepts only a zero terminator immediately after
/// the v17 header. The caller still validates the rest of the tree.
pub fn empty_reservations(blob: &[u8]) -> bool {
    word(blob, RESERVE_OFFSET) == Some(HEADER_BYTES)
        && blob.get(HEADER_BYTES..HEADER_BYTES + RESERVATION_BYTES) == Some(&[0; RESERVATION_BYTES])
}

/// Editors require a packed v17 tree. Firmware discovery can also read
/// trees with padding and therefore uses the more permissive walker.
pub struct Packed {
    pub(crate) size: usize,
    pub(crate) reserve: usize,
    pub(crate) structure: usize,
    pub(crate) strings: usize,
}

impl Packed {
    pub(crate) fn read(tree: &[u8]) -> Option<Self> {
        let size = tree_size(tree, u32::MAX).ok()?;
        let blob = tree.get(..size)?;
        let structure = word(blob, STRUCT_OFFSET)?;
        let strings = word(blob, STRINGS_OFFSET)?;
        let reserve = word(blob, RESERVE_OFFSET)?;
        if word(blob, VERSION_OFFSET)? != VERSION
            || word(blob, COMPATIBLE_OFFSET)? != LAST_COMPATIBLE
            || reserve < HEADER_BYTES
            || !reserve.is_multiple_of(size_of::<u64>())
            || reserve.checked_add(RESERVATION_BYTES)? > structure
            || !structure.is_multiple_of(WORD)
            || structure.checked_add(word(blob, STRUCT_SIZE)?)? != strings
            || strings.checked_add(word(blob, STRINGS_SIZE)?)? != size
        {
            return None;
        }
        Some(Self {
            size,
            reserve,
            structure,
            strings,
        })
    }
}

pub(crate) fn cstr(data: &[u8]) -> Option<&[u8]> {
    let len = data.iter().position(|&b| b == 0)?;
    Some(&data[..len])
}

/// A node's immediate properties, excluding all children. Depth zero is the root.
pub struct Node<'a> {
    pub depth: usize,
    pub name: &'a [u8],
    data: &'a [u8],
    strings: &'a [u8],
    offset: usize,
}

impl<'a> Node<'a> {
    pub(crate) fn each(
        &self,
        mut visit: impl FnMut(&[u8], usize, &'a [u8]) -> Option<()>,
    ) -> Option<()> {
        let mut pos = 0;
        while pos < self.data.len() {
            if word(self.data, pos)? == NOP {
                pos += WORD;
                continue;
            }
            let len = word(self.data, pos + PROP_LEN)?;
            let key = word(self.data, pos + PROP_NAME)?;
            let name = cstr(self.strings.get(key..)?)?;
            pos += PROP_HEADER;
            visit(name, self.offset + pos, self.data.get(pos..)?.get(..len)?)?;
            pos += len.next_multiple_of(WORD);
        }
        Some(())
    }

    #[cfg(feature = "display")]
    pub(crate) fn children_offset(&self) -> usize {
        self.offset + self.data.len()
    }

    /// Missing keys are distinct from empty booleans. Reject repeated keys.
    pub fn properties<const N: usize>(&self, keys: [&[u8]; N]) -> Option<[Option<&'a [u8]>; N]> {
        let mut values = [None; N];
        self.each(|name, _, value| {
            if let Some(i) = keys.iter().position(|&key| key == name)
                && values[i].replace(value).is_some()
            {
                return None;
            }
            Some(())
        })?;
        Some(values)
    }
}

/// Read the firmware tree without requiring a packed layout or an empty /chosen.
pub fn visit_nodes<'a>(
    blob: &'a [u8],
    mut visit: impl FnMut(Node<'a>) -> Option<()>,
) -> Option<()> {
    let blob = blob.get(..tree_size(blob, u32::MAX).ok()?)?;
    let start = word(blob, STRUCT_OFFSET)?;
    let names = word(blob, STRINGS_OFFSET)?;
    if word(blob, VERSION_OFFSET)? != VERSION || start < HEADER_BYTES || !start.is_multiple_of(WORD)
    {
        return None;
    }
    let strings = blob.get(names..)?.get(..word(blob, STRINGS_SIZE)?)?;
    let structure = blob.get(start..names)?.get(..word(blob, STRUCT_SIZE)?)?;
    let (mut depth, mut root) = (0usize, false);
    let mut pos = 0;
    loop {
        let token = word(structure, pos)?;
        pos += WORD;
        match token {
            BEGIN_NODE => {
                let name = cstr(&structure[pos..])?;
                if depth == 0 {
                    if root || !name.is_empty() {
                        return None;
                    }
                    root = true;
                }
                pos += (name.len() + 1).next_multiple_of(WORD);
                let first = pos;
                loop {
                    match word(structure, pos)? {
                        PROP => {
                            let len = word(structure, pos + PROP_LEN)?;
                            if len > structure.len() - pos {
                                return None;
                            }
                            pos += PROP_HEADER + len.next_multiple_of(WORD);
                        }
                        NOP => pos += WORD,
                        _ => break,
                    }
                }
                visit(Node {
                    depth,
                    name,
                    data: &structure[first..pos],
                    strings,
                    offset: start + first,
                })?;
                depth += 1;
            }
            END_NODE => depth = depth.checked_sub(1)?,
            NOP => {}
            END if root && depth == 0 => return Some(()),
            _ => return None,
        }
    }
}
