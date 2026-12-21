//! Bounded firmware tree traversal and Linux /chosen inputs.
use crate::boot::Error;
use core::ops::Range;

const HEADER_BYTES: usize = 40;
const RESERVE_OFFSET: usize = 16;
const RESERVATION_BYTES: usize = 2 * size_of::<u64>();
pub(super) const MAX_TREE: usize = 2 * 1024 * 1024;

pub(super) fn word(data: &[u8], offset: usize) -> Option<usize> {
    let bytes = data.get(offset..)?.first_chunk::<4>()?;
    Some(u32::from_be_bytes(*bytes) as usize)
}

pub fn tree_size(prefix: &[u8], available: u32) -> Result<usize, Error> {
    let size = word(prefix, 4).ok_or(Error::Tree)?;
    if word(prefix, 0) != Some(0xd00d_feed)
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
pub(super) struct Packed {
    pub size: usize,
    pub reserve: usize,
    pub structure: usize,
    pub strings: usize,
}

impl Packed {
    pub fn read(tree: &[u8]) -> Option<Self> {
        let size = tree_size(tree, u32::MAX).ok()?;
        let blob = tree.get(..size)?;
        let structure = word(blob, 8)?;
        let strings = word(blob, 12)?;
        let reserve = word(blob, RESERVE_OFFSET)?;
        if word(blob, 20)? != 17
            || word(blob, 24)? != 16
            || reserve < HEADER_BYTES
            || !reserve.is_multiple_of(8)
            || reserve.checked_add(RESERVATION_BYTES)? > structure
            || !structure.is_multiple_of(4)
            || structure.checked_add(word(blob, 36)?)? != strings
            || strings.checked_add(word(blob, 32)?)? != size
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

fn cstr(data: &[u8]) -> Option<&[u8]> {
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
    fn each(&self, mut visit: impl FnMut(&[u8], usize, &'a [u8]) -> Option<()>) -> Option<()> {
        let mut pos = 0;
        while pos < self.data.len() {
            if word(self.data, pos)? == 4 {
                pos += 4;
                continue;
            }
            let len = word(self.data, pos + 4)?;
            let key = word(self.data, pos + 8)?;
            let name = cstr(self.strings.get(key..)?)?;
            pos += 12;
            visit(name, self.offset + pos, self.data.get(pos..)?.get(..len)?)?;
            pos += len.next_multiple_of(4);
        }
        Some(())
    }

    pub(super) fn children_offset(&self) -> usize {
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
    let start = word(blob, 8)?;
    let names = word(blob, 12)?;
    if word(blob, 20)? != 17 || start < HEADER_BYTES || start & 3 != 0 {
        return None;
    }
    let strings = blob.get(names..)?.get(..word(blob, 32)?)?;
    let structure = blob.get(start..names)?.get(..word(blob, 36)?)?;
    let (mut depth, mut root) = (0usize, false);
    let mut pos = 0;
    loop {
        let token = word(structure, pos)?;
        pos += 4;
        match token {
            1 => {
                let name = cstr(&structure[pos..])?;
                if depth == 0 {
                    if root || !name.is_empty() {
                        return None;
                    }
                    root = true;
                }
                pos += (name.len() + 1).next_multiple_of(4);
                let first = pos;
                loop {
                    match word(structure, pos)? {
                        3 => {
                            let len = word(structure, pos + 4)?;
                            if len > structure.len() - pos {
                                return None;
                            }
                            pos += 12 + len.next_multiple_of(4);
                        }
                        4 => pos += 4,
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
            2 => depth = depth.checked_sub(1)?,
            4 => {}
            9 if root && depth == 0 => return Some(()),
            _ => return None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BootArgsStatus {
    #[default]
    Absent,
    Valid,
    Duplicate,
    NonzeroPadding,
    InvalidText,
}

#[derive(Default)]
pub struct BootArgsInfo {
    pub status: BootArgsStatus,
    pub property_bytes: u32,
    pub text_bytes: u32,
}

#[derive(Default)]
pub(crate) struct Chosen {
    pub args: Option<Range<usize>>,
    pub args_info: BootArgsInfo,
    initrd_start: Option<u32>,
    initrd_end: Option<u32>,
    invalid_initrd: bool,
}

impl Chosen {
    pub fn initrd(&self) -> Option<Range<u32>> {
        match (self.initrd_start, self.initrd_end) {
            (Some(start), Some(end)) if !self.invalid_initrd && start < end => Some(start..end),
            _ => None,
        }
    }
}

/// Pass non-Linux properties to the caller. Offsets refer to this blob only.
pub(crate) fn scan_chosen(
    blob: &[u8],
    mut property: impl FnMut(&[u8], usize, &[u8]) -> Option<()>,
) -> Option<Chosen> {
    let mut chosen = Chosen::default();
    let mut found = false;
    visit_nodes(blob, |node| {
        if node.depth != 1 {
            return Some(());
        }
        if !node.name.is_ascii() || node.name.starts_with(b"chosen@") {
            return None;
        }
        if node.name != b"chosen" {
            return Some(());
        }
        if found {
            return None;
        }
        found = true;
        node.each(|name, offset, data| {
            if !name.is_ascii() {
                return None;
            }
            match name {
                b"linux,initrd-start" | b"linux,initrd-end" => {
                    let field = if name == b"linux,initrd-start" {
                        &mut chosen.initrd_start
                    } else {
                        &mut chosen.initrd_end
                    };
                    let value = match data {
                        [_, _, _, _] => word(data, 0),
                        [0, 0, 0, 0, _, _, _, _] => word(data, 4),
                        _ => None,
                    };
                    chosen.invalid_initrd |= field.is_some() || value.is_none();
                    *field = value.map(|addr| addr as u32);
                }
                #[cfg(feature = "verify")]
                b"bootargs" => {
                    // The embedded kernel owns the original firmware arguments.
                    // A field we cannot import disables only the external path.
                    // Mocha EBT can omit the NUL. The property length bounds
                    // the text in either case, excluding FDT alignment bytes.
                    let text = cstr(data).unwrap_or(data);
                    let status = if chosen.args.is_some() {
                        BootArgsStatus::Duplicate
                    } else if data[text.len()..].iter().any(|&b| b != 0) {
                        BootArgsStatus::NonzeroPadding
                    } else if text.is_empty() || core::str::from_utf8(text).is_err() {
                        BootArgsStatus::InvalidText
                    } else {
                        BootArgsStatus::Valid
                    };
                    chosen.args_info = BootArgsInfo {
                        status,
                        property_bytes: data.len() as u32,
                        text_bytes: text.len() as u32,
                    };
                    chosen.args = Some(offset..offset + text.len());
                }
                _ => property(name, offset, data)?,
            }
            Some(())
        })
    })?;
    Some(chosen)
}
