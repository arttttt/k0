//! Strict traversal for packed trees that will be edited in place.
use super::{Packed, reader::word, wire};

const MAX_DEPTH: usize = 32;
pub(crate) const MAX_NAME: usize = 127;

pub(crate) fn name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b",._+-".contains(&c)
}

#[derive(Clone, Copy)]
pub enum Item<'a> {
    Node { contents: usize },
    Nop,
    Property(&'a [u8], &'a [u8]),
}

/// Validate all blocks, including siblings after a node of interest.
/// Paths omit the root. Node offsets are absolute within the blob.
pub fn visit_packed(
    tree: &[u8],
    mut visit: impl FnMut(&[&[u8]], Item<'_>) -> bool,
) -> Option<Packed> {
    let layout = Packed::read(tree)?;
    let blob = &tree[..layout.size];
    reservations(&blob[layout.reserve..layout.structure])?;
    let data = &blob[layout.structure..layout.strings];
    let strings = &blob[layout.strings..];
    let mut path: [&[u8]; MAX_DEPTH] = [&[]; MAX_DEPTH];
    // DTC can reuse suffixes of names. Validate the strings block once,
    // then allow offsets at any nonzero byte inside it.
    if !strings.is_empty()
        && (!strings.ends_with(&[0])
            || !strings
                .iter()
                .all(|&c| name_char(c) || matches!(c, 0 | b'#' | b'?')))
    {
        return None;
    }
    let (mut depth, mut root, mut children) = (0usize, false, false);
    let mut pos = 0;
    loop {
        let token = word(data, pos)?;
        pos += wire::WORD;
        match token {
            wire::BEGIN_NODE => {
                let node = &data[pos..];
                let len = node.iter().position(|&b| b == 0)?;
                let node = &node[..len];
                if depth == 0 {
                    if root || !node.is_empty() {
                        return None;
                    }
                    root = true;
                } else if node.is_empty()
                    || node.starts_with(b"@")
                    || node.ends_with(b"@")
                    || !node.iter().all(|&c| c == b'@' || name_char(c))
                {
                    return None;
                }
                pos += (len + 1).next_multiple_of(wire::WORD);
                *path.get_mut(depth)? = node;
                depth += 1;
                if !visit(
                    &path[1..depth],
                    Item::Node {
                        contents: layout.structure + pos,
                    },
                ) {
                    return None;
                }
                children = false;
            }
            wire::END_NODE => {
                depth = depth.checked_sub(1)?;
                children = true;
            }
            wire::PROP if depth > 0 && !children => {
                let len = word(data, pos)?;
                let key = word(data, pos + wire::WORD)?;
                if strings.get(key).is_none_or(|&b| b == 0) {
                    return None;
                }
                pos += wire::PROP_HEADER - wire::WORD;
                if len > data.len() - pos {
                    return None;
                }
                let tail = &strings[key..];
                let end = tail.iter().take(MAX_NAME + 1).position(|&b| b == 0)?;
                if !visit(
                    &path[1..depth],
                    Item::Property(&tail[..end], &data[pos..pos + len]),
                ) {
                    return None;
                }
                pos += len.next_multiple_of(wire::WORD);
            }
            wire::NOP => {
                if depth > 0 && !visit(&path[1..depth], Item::Nop) {
                    return None;
                }
            }
            wire::END if root && depth == 0 && pos == data.len() => {
                return Some(layout);
            }
            _ => return None,
        }
    }
}

fn reservations(data: &[u8]) -> Option<()> {
    for pair in data.as_chunks::<{ wire::RESERVATION_BYTES }>().0 {
        let start = u64::from_be_bytes(pair[..size_of::<u64>()].try_into().unwrap());
        let size = u64::from_be_bytes(pair[size_of::<u64>()..].try_into().unwrap());
        if start == 0 && size == 0 {
            return Some(());
        }
        if size == 0 || start.checked_add(size).is_none() {
            return None;
        }
    }
    None
}
