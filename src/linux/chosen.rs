//! Populate a validated /chosen in a separate, writable copy of a release DTB.
use core::{ffi::CStr, ops::Range};

use crate::formats::fdt::{self, Item, writer};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Tree,
    Chosen,
    Initrd,
    String,
    Space,
}

/// Require exactly one /chosen, empty except for the selected stdout path.
pub struct Policy<'a> {
    stdout: Option<&'a CStr>,
    insertion: Option<usize>,
    invalid: bool,
}

impl<'a> Policy<'a> {
    pub fn new(stdout: Option<&'a CStr>) -> Self {
        Self {
            stdout,
            insertion: None,
            invalid: false,
        }
    }

    pub fn observe(&mut self, path: &[&[u8]], item: Item<'_>) {
        match (path, item) {
            ([name], Item::Node { .. }) if name.starts_with(b"chosen@") => self.invalid = true,
            ([b"chosen"], Item::Node { contents }) => {
                self.invalid |= self.insertion.replace(contents).is_some();
            }
            ([b"chosen"], Item::Property(b"stdout-path", value)) => {
                self.invalid |= self.stdout.take().map(CStr::to_bytes_with_nul) != Some(value);
            }
            ([b"chosen", ..], _) => self.invalid = true,
            _ => {}
        }
    }

    pub fn finish(self) -> Result<usize, Error> {
        self.insertion
            .filter(|_| !self.invalid && self.stdout.is_none())
            .ok_or(Error::Chosen)
    }
}

fn layout(tree: &[u8], stdout: Option<&CStr>) -> Result<(fdt::Packed, usize), Error> {
    let mut policy = Policy::new(stdout);
    let packed = fdt::visit_packed(tree, |path, item| {
        policy.observe(path, item);
        true
    })
    .ok_or(Error::Tree)?;
    Ok((packed, policy.finish()?))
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
    let (
        fdt::Packed {
            size,
            structure,
            strings,
            ..
        },
        offset,
    ) = layout(tree, stdout)?;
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
            || name.len() > fdt::MAX_NAME
            || !name.iter().copied().all(fdt::name_char)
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
        grow += writer::property_size(value.len(), text);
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
