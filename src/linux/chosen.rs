//! Populate a validated /chosen in a separate, writable copy of a release DTB.
use core::{ffi::CStr, ops::Range};

const MAX_TREE: usize = 2 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Tree,
    Chosen,
    Initrd,
    String,
    Space,
}

fn word(data: &[u8], at: usize) -> Result<usize, Error> {
    let bytes = data
        .get(at..)
        .and_then(|b| b.first_chunk())
        .ok_or(Error::Tree)?;
    Ok(u32::from_be_bytes(*bytes) as usize)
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
    let size = super::tree_size(tree, u32::MAX).map_err(|_| Error::Tree)?;
    let blob = tree.get(..size).ok_or(Error::Tree)?;
    let structure = word(blob, 8)?;
    let strings = word(blob, 12)?;
    let reserve = word(blob, 16)?;
    if word(blob, 20)? != 17
        || word(blob, 24)? != 16
        || reserve < 40
        || !reserve.is_multiple_of(8)
        || !structure.is_multiple_of(4)
        || structure.checked_add(word(blob, 36)?) != Some(strings)
        || strings.checked_add(word(blob, 32)?) != Some(size)
    {
        return Err(Error::Tree);
    }
    reservations(blob.get(reserve..structure).ok_or(Error::Tree)?)?;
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
        pos += 4;
        match token {
            1 => {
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
                pos += (len + 1).next_multiple_of(4);
                if depth == 1 && node.starts_with(b"chosen@") {
                    return Err(Error::Chosen);
                }
                if depth == 1 && node == b"chosen" {
                    let mut end = pos;
                    if let Some(path) = stdout {
                        let value = path.to_bytes_with_nul();
                        if word(data, pos)? != 3
                            || word(data, pos + 4)? != value.len()
                            || !strings
                                .get(word(data, pos + 8)?..)
                                .is_some_and(|s| s.starts_with(b"stdout-path\0"))
                            || !data[pos + 12..].starts_with(value)
                        {
                            return Err(Error::Chosen);
                        }
                        end += 12 + value.len().next_multiple_of(4);
                    }
                    if chosen.is_some() || word(data, end)? != 2 {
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
            2 => {
                depth = depth.checked_sub(1).ok_or(Error::Tree)?;
                children = true;
            }
            3 if depth > 0 && !children => {
                let len = word(data, pos)?;
                let key = word(data, pos + 4)?;
                if strings.get(key).is_none_or(|&b| b == 0) {
                    return Err(Error::Tree);
                }
                pos += 8;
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
                pos += len.next_multiple_of(4);
            }
            4 => {}
            9 if root && depth == 0 && pos == data.len() => return chosen.ok_or(Error::Chosen),
            _ => return Err(Error::Tree),
        }
    }
}

fn reservations(data: &[u8]) -> Result<(), Error> {
    for pair in data.as_chunks::<16>().0 {
        let start = u64::from_be_bytes(pair[..8].try_into().unwrap());
        let size = u64::from_be_bytes(pair[8..].try_into().unwrap());
        if start == 0 && size == 0 {
            return Ok(());
        }
        if size == 0 || start.checked_add(size).is_none() {
            return Err(Error::Tree);
        }
    }
    Err(Error::Tree)
}

fn put(tree: &mut [u8], offset: usize, value: usize) {
    tree[offset..offset + 4].copy_from_slice(&(value as u32).to_be_bytes());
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

/// A binary report has no string terminator. Keep the approved stdout path intact.
pub fn prepare_with(
    tree: &mut [u8],
    bootargs: &str,
    initrd: Range<u32>,
    extra: Option<(&CStr, &str)>,
    stdout: Option<&CStr>,
    report: Option<&[u8]>,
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
    if let Some((key, value)) = extra {
        let name = key.to_bytes();
        if name.is_empty()
            || matches!(name, b"stdout-path" | b"k0,boot-result")
            || name.len() > 127
            || !name.iter().copied().all(name_char)
            || props[..3].iter().any(|p| p.0 == key.to_bytes_with_nul())
            || value.contains('\0')
            || value.is_empty()
        {
            return Err(Error::String);
        }
        props[3] = (key.to_bytes_with_nul(), value.as_bytes(), true);
        count += 1;
    }
    if let Some(bytes) = report {
        if !crate::formats::k0br::supported_size(bytes.len()) {
            return Err(Error::Space);
        }
        props[count] = (b"k0,boot-result\0", bytes, false);
        count += 1;
    }
    let props = &props[..count];
    let mut grow = 0;
    let mut names = 0;
    for &(key, value, text) in props {
        if value.len() > MAX_TREE {
            return Err(Error::Space);
        }
        grow += 12 + (value.len() + usize::from(text)).next_multiple_of(4);
        names += key.len();
    }
    let total = size + grow + names;
    if total > tree.len() || total > MAX_TREE {
        return Err(Error::Space);
    }

    // Every slice below was bounded above. Moving the original strings
    // together preserves the offsets of all existing property names.
    tree.copy_within(offset..size, offset + grow);
    tree[offset..offset + grow].fill(0);
    let mut pos = offset;
    let mut key_pos = size + grow;
    for &(key, value, text) in props {
        let len = value.len() + usize::from(text);
        put(tree, pos, 3);
        put(tree, pos + 4, len);
        put(tree, pos + 8, key_pos - (strings + grow));
        tree[pos + 12..pos + 12 + value.len()].copy_from_slice(value);
        pos += 12 + len.next_multiple_of(4);
        tree[key_pos..key_pos + key.len()].copy_from_slice(key);
        key_pos += key.len();
    }
    put(tree, 4, total);
    put(tree, 12, strings + grow);
    put(tree, 32, size - strings + names);
    put(tree, 36, strings - structure + grow);
    Ok(total)
}
