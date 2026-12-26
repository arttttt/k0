//! Decode the incoming firmware convention. Forward k0 properties to the request parser.
use crate::formats::fdt::{visit_nodes, word};
use core::ops::Range;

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
                #[cfg(any(feature = "verify", feature = "ram-info"))]
                b"bootargs" => {
                    // The embedded kernel owns the original firmware arguments.
                    // A field we cannot import disables only the external path.
                    // Mocha EBT can omit the NUL. The property length bounds
                    // the text in either case, excluding FDT alignment bytes.
                    let text = crate::formats::fdt::cstr(data).unwrap_or(data);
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
