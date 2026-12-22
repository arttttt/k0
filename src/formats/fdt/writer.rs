//! Append structure tokens and property names to a packed v17 tree.
use super::wire::*;

pub(crate) fn property_size(bytes: usize, text: bool) -> usize {
    PROP_HEADER + (bytes + usize::from(text)).next_multiple_of(WORD)
}

pub(crate) struct Writer<'a> {
    pub tokens: &'a mut [u8],
    pub names: &'a mut [u8],
    pub used: usize,
    pub named: usize,
    first_name: usize,
}

impl<'a> Writer<'a> {
    pub fn new(tokens: &'a mut [u8], names: &'a mut [u8], first_name: usize) -> Self {
        Self {
            tokens,
            names,
            used: 0,
            named: 0,
            first_name,
        }
    }

    pub fn bytes(&mut self, data: &[u8], text: bool) -> Option<()> {
        let end = self.used + data.len();
        self.tokens.get_mut(self.used..end)?.copy_from_slice(data);
        self.used = (end + usize::from(text)).next_multiple_of(WORD);
        self.tokens.get_mut(end..self.used)?.fill(0);
        Some(())
    }

    pub fn word(&mut self, value: u32) -> Option<()> {
        self.bytes(&value.to_be_bytes(), false)
    }

    #[cfg(feature = "display")]
    pub fn property(&mut self, name: &core::ffi::CStr, value: &[u8]) -> Option<()> {
        self.put(name.to_bytes_with_nul(), value, false)
    }

    pub fn put(&mut self, key: &[u8], value: &[u8], text: bool) -> Option<()> {
        self.word(PROP as u32)?;
        self.word((value.len() + usize::from(text)) as u32)?;
        self.word((self.first_name + self.named) as u32)?;
        self.bytes(value, text)?;
        self.names
            .get_mut(self.named..self.named + key.len())?
            .copy_from_slice(key);
        self.named += key.len();
        Some(())
    }
}

pub(crate) fn header(tree: &mut [u8], structure: usize, strings: usize, total: usize) {
    for (at, value) in [
        (TOTAL_SIZE, total),
        (STRINGS_OFFSET, strings),
        (STRINGS_SIZE, total - strings),
        (STRUCT_SIZE, strings - structure),
    ] {
        tree[at..at + WORD].copy_from_slice(&(value as u32).to_be_bytes());
    }
}
