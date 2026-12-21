//! Populate a validated /chosen in a separate, writable copy of a release DTB.
use core::{ffi::CStr, ops::Range};

use crate::formats::fdt::{self, wire, writer};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Tree,
    Chosen,
    Initrd,
    String,
    Space,
}

fn word(data: &[u8], at: usize) -> Result<usize, Error> {
    fdt::word(data, at).ok_or(Error::Tree)
}

fn name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b",._+-".contains(&c)
}

pub enum Item<'a> {
    Node,
    Property(&'a [u8], &'a [u8]),
}

/// Visit a packed release tree before editing. The root path is empty.
pub fn inspect(tree: &[u8], visit: impl FnMut(&[&[u8]], Item<'_>) -> bool) -> Result<(), Error> {
    inspect_with_stdout(tree, None, visit)
}

/// Require exactly the selected output path, or an empty chosen node.
pub fn inspect_with_stdout(
    tree: &[u8],
    stdout: Option<&CStr>,
    visit: impl FnMut(&[&[u8]], Item<'_>) -> bool,
) -> Result<(), Error> {
    layout(tree, stdout, visit).map(|_| ())
}

fn layout(
    tree: &[u8],
    stdout: Option<&CStr>,
    visit: impl FnMut(&[&[u8]], Item<'_>) -> bool,
) -> Result<(usize, usize, usize, usize), Error> {
    let fdt::Packed {
        size,
        reserve,
        structure,
        strings,
    } = fdt::Packed::read(tree).ok_or(Error::Tree)?;
    let blob = &tree[..size];
    reservations(&blob[reserve..structure])?;
    let offset = structure + insertion(&blob[structure..strings], &blob[strings..], stdout, visit)?;
    Ok((size, structure, strings, offset))
}

// Walk the entire structure, including nodes after /chosen. Returning from
// any child means that its parent's property list has already ended.
fn insertion(
    data: &[u8],
    strings: &[u8],
    stdout: Option<&CStr>,
    mut visit: impl FnMut(&[&[u8]], Item<'_>) -> bool,
) -> Result<usize, Error> {
    let mut path: [&[u8]; 32] = [&[]; 32];
    // DTC can reuse suffixes of names. Validate the strings block once,
    // then allow offsets at any nonzero byte inside it.
    if !strings.is_empty()
        && (!strings.ends_with(&[0])
            || !strings
                .iter()
                .all(|&c| name_char(c) || matches!(c, 0 | b'#' | b'?')))
    {
        return Err(Error::Tree);
    }
    let (mut depth, mut root, mut children) = (0usize, false, false);
    let mut chosen = None;
    let mut pos = 0;
    loop {
        let token = word(data, pos)?;
        pos += wire::WORD;
        match token {
            wire::BEGIN_NODE => {
                let node = &data[pos..];
                let len = node.iter().position(|&b| b == 0).ok_or(Error::Tree)?;
                let node = &node[..len];
                if depth == 0 {
                    if root || !node.is_empty() {
                        return Err(Error::Tree);
                    }
                    root = true;
                } else if node.is_empty()
                    || node.starts_with(b"@")
                    || node.ends_with(b"@")
                    || !node.iter().all(|&c| c == b'@' || name_char(c))
                {
                    return Err(Error::Tree);
                }
                pos += (len + 1).next_multiple_of(wire::WORD);
                if depth == 1 && node.starts_with(b"chosen@") {
                    return Err(Error::Chosen);
                }
                if depth == 1 && node == b"chosen" {
                    let mut end = pos;
                    if let Some(path) = stdout {
                        let value = path.to_bytes_with_nul();
                        if word(data, pos)? != wire::PROP
                            || word(data, pos + wire::PROP_LEN)? != value.len()
                            || !strings
                                .get(word(data, pos + wire::PROP_NAME)?..)
                                .is_some_and(|s| s.starts_with(b"stdout-path\0"))
                            || !data[pos + wire::PROP_HEADER..].starts_with(value)
                        {
                            return Err(Error::Chosen);
                        }
                        end += wire::PROP_HEADER + value.len().next_multiple_of(wire::WORD);
                    }
                    if chosen.is_some() || word(data, end)? != wire::END_NODE {
                        return Err(Error::Chosen);
                    }
                    chosen = Some(pos);
                }
                *path.get_mut(depth).ok_or(Error::Tree)? = node;
                depth += 1;
                if !visit(&path[1..depth], Item::Node) {
                    return Err(Error::Tree);
                }
                children = false;
            }
            wire::END_NODE => {
                depth = depth.checked_sub(1).ok_or(Error::Tree)?;
                children = true;
            }
            wire::PROP if depth > 0 && !children => {
                let len = word(data, pos)?;
                let key = word(data, pos + wire::WORD)?;
                if strings.get(key).is_none_or(|&b| b == 0) {
                    return Err(Error::Tree);
                }
                pos += wire::PROP_HEADER - wire::WORD;
                if len > data.len() - pos {
                    return Err(Error::Tree);
                }
                let tail = &strings[key..];
                let end = tail
                    .iter()
                    .take(128)
                    .position(|&b| b == 0)
                    .ok_or(Error::Tree)?;
                if !visit(
                    &path[1..depth],
                    Item::Property(&tail[..end], &data[pos..pos + len]),
                ) {
                    return Err(Error::Tree);
                }
                pos += len.next_multiple_of(wire::WORD);
            }
            wire::NOP => {}
            wire::END if root && depth == 0 && pos == data.len() => {
                return chosen.ok_or(Error::Chosen);
            }
            _ => return Err(Error::Tree),
        }
    }
}

fn reservations(data: &[u8]) -> Result<(), Error> {
    for pair in data.as_chunks::<{ wire::RESERVATION_BYTES }>().0 {
        let start = u64::from_be_bytes(pair[..size_of::<u64>()].try_into().unwrap());
        let size = u64::from_be_bytes(pair[size_of::<u64>()..].try_into().unwrap());
        if start == 0 && size == 0 {
            return Ok(());
        }
        if size == 0 || start.checked_add(size).is_none() {
            return Err(Error::Tree);
        }
    }
    Err(Error::Tree)
}

/// Accept a packed version 17 tree followed by caller-provided capacity.
/// On error the entire buffer, including the spare capacity, is unchanged.
pub fn prepare(
    tree: &mut [u8],
    bootargs: &str,
    initrd: Range<u32>,
    extra: Option<(&CStr, &str)>,
) -> Result<usize, Error> {
    prepare_with(tree, bootargs, initrd, extra, None, None)
}

/// A binary property has no string terminator. Keep the approved stdout path intact.
pub fn prepare_with(
    tree: &mut [u8],
    bootargs: &str,
    initrd: Range<u32>,
    extra: Option<(&CStr, &str)>,
    stdout: Option<&CStr>,
    binary: Option<(&CStr, &[u8])>,
) -> Result<usize, Error> {
    if initrd.is_empty() || initrd.start == 0 {
        return Err(Error::Initrd);
    }
    if bootargs.contains('\0') {
        return Err(Error::String);
    }
    let (size, structure, strings, offset) = layout(tree, stdout, |_, _| true)?;
    let start = initrd.start.to_be_bytes();
    let end = initrd.end.to_be_bytes();
    let mut props: [(&[u8], &[u8], bool); 5] = [
        (b"bootargs\0", bootargs.as_bytes(), true),
        (b"linux,initrd-start\0", &start, false),
        (b"linux,initrd-end\0", &end, false),
        (&[], &[], false),
        (&[], &[], false),
    ];
    let mut count = 3;
    for (key, value, text) in [
        extra.map(|(key, value)| (key, value.as_bytes(), true)),
        binary.map(|(key, value)| (key, value, false)),
    ]
    .into_iter()
    .flatten()
    {
        let name = key.to_bytes();
        if name.is_empty()
            || name == b"stdout-path"
            || name.len() > 127
            || !name.iter().copied().all(name_char)
            || props[..count]
                .iter()
                .any(|p| p.0 == key.to_bytes_with_nul())
            || (text && value.contains(&0))
            || value.is_empty()
        {
            return Err(Error::String);
        }
        props[count] = (key.to_bytes_with_nul(), value, text);
        count += 1;
    }
    let props = &props[..count];
    let mut grow = 0;
    let mut names = 0;
    for &(key, value, text) in props {
        if value.len() > fdt::MAX_TREE {
            return Err(Error::Space);
        }
        grow += wire::PROP_HEADER + (value.len() + usize::from(text)).next_multiple_of(wire::WORD);
        names += key.len();
    }
    let total = size + grow + names;
    if total > tree.len() || total > fdt::MAX_TREE {
        return Err(Error::Space);
    }

    // Every slice below was bounded above. Moving the original strings
    // together preserves the offsets of all existing property names.
    tree.copy_within(offset..size, offset + grow);
    let (front, tail) = tree.split_at_mut(size + grow);
    let mut additions = writer::Writer::new(
        &mut front[offset..offset + grow],
        &mut tail[..names],
        size - strings,
    );
    for &(key, value, text) in props {
        // The size pass above includes the same property header and padding.
        additions
            .put(key, value, text)
            .expect("preflighted chosen capacity");
    }
    writer::header(tree, structure, strings + grow, total);
    Ok(total)
}
