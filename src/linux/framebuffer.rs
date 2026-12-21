//! Publish a linear RGBA scanout and its matching no-map reservation.
//! The caller supplies a prepared, packed Linux tree and a separate output.
use super::{tree_size, visit_nodes};

#[derive(Clone, Copy)]
pub struct Rgba {
    pub address: u32,
    pub width: u16,
    pub height: u16,
}

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const TWO: &[u8] = &2u32.to_be_bytes();
const MAX_TREE: usize = 2 * 1024 * 1024;

struct Additions<'a> {
    tokens: &'a mut [u8],
    names: &'a mut [u8],
    used: usize,
    named: usize,
    first_name: usize,
}

impl Additions<'_> {
    fn bytes(&mut self, data: &[u8]) -> Option<()> {
        let end = self.used + data.len();
        self.tokens.get_mut(self.used..end)?.copy_from_slice(data);
        self.used = end.next_multiple_of(4);
        self.tokens.get_mut(end..self.used)?.fill(0);
        Some(())
    }

    fn word(&mut self, value: u32) -> Option<()> {
        self.bytes(&value.to_be_bytes())
    }

    fn property(&mut self, name: &core::ffi::CStr, value: &[u8]) -> Option<()> {
        let key = name.to_bytes_with_nul();
        self.word(PROP)?;
        self.word(value.len() as u32)?;
        self.word((self.first_name + self.named) as u32)?;
        self.bytes(value)?;
        self.names
            .get_mut(self.named..self.named + key.len())?
            .copy_from_slice(key);
        self.named += key.len();
        Some(())
    }

    fn begin(&mut self, address: u32, reg: &[u8]) -> Option<()> {
        self.word(BEGIN_NODE)?;
        let mut name = *b"framebuffer@00000000\0";
        let mut n = address;
        let mut pos = name.len() - 1;
        loop {
            pos -= 1;
            name[pos] = b"0123456789abcdef"[(n & 15) as usize];
            n >>= 4;
            if n == 0 {
                break;
            }
        }
        let prefix = b"framebuffer@".len();
        let used = prefix + name.len() - pos;
        name.copy_within(pos.., prefix);
        self.bytes(&name[..used])?;
        self.property(c"reg", reg)
    }
}

fn word(blob: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(*blob.get(at..)?.first_chunk()?) as usize)
}

impl Rgba {
    /// Output is usable only on success. Never modify the ordinary boot tree.
    pub fn publish(&self, tree: &[u8], display: u32, out: &mut [u8]) -> Option<usize> {
        if matches!(display, 0 | u32::MAX) || self.width == 0 || self.height == 0 {
            return None;
        }
        let stride = u32::from(self.width) * 4;
        let length = stride.checked_mul(u32::from(self.height))?;
        self.address.checked_add(length)?;
        let reg = ((u128::from(self.address) << 64) | u128::from(length)).to_be_bytes();
        let size = tree_size(tree, u32::MAX).ok()?;
        let tree = tree.get(..size)?;
        let structure = word(tree, 8)?;
        let strings = word(tree, 12)?;
        let names = word(tree, 32)?;
        if structure.checked_add(word(tree, 36)?)? != strings || strings.checked_add(names)? != size
        {
            return None;
        }

        let (mut chosen, mut reserved) = (None, None);
        visit_nodes(tree, |node| {
            match (node.depth, node.name) {
                (1, b"chosen") => {
                    if node.properties([b"#address-cells", b"#size-cells", b"ranges"])? != [None; 3]
                        || chosen.replace(node.children_offset()).is_some()
                    {
                        return None;
                    }
                }
                (1, b"reserved-memory") => {
                    if node.properties([b"#address-cells", b"#size-cells", b"ranges"])?
                        != [Some(TWO), Some(TWO), Some(&[])]
                        || reserved.replace(node.children_offset()).is_some()
                    {
                        return None;
                    }
                }
                _ => {}
            }
            Some(())
        })?;
        let (chosen, reserved) = (chosen?, reserved?);
        // Keep both insertions in scratch until all bounds are known.
        let mut edits = Additions {
            tokens: &mut [0; 512],
            names: &mut [0; 192],
            used: 0,
            named: 0,
            first_name: names,
        };
        edits.property(c"#address-cells", TWO)?;
        edits.property(c"#size-cells", TWO)?;
        edits.property(c"ranges", &[])?;
        edits.begin(self.address, &reg)?;
        edits.property(c"compatible", b"simple-framebuffer\0")?;
        edits.property(c"display", &display.to_be_bytes())?;
        edits.property(c"width", &u32::from(self.width).to_be_bytes())?;
        edits.property(c"height", &u32::from(self.height).to_be_bytes())?;
        edits.property(c"stride", &stride.to_be_bytes())?;
        edits.property(c"format", b"a8b8g8r8\0")?;
        edits.property(c"status", b"okay\0")?;
        edits.word(END_NODE)?;
        let split = edits.used;
        edits.begin(self.address, &reg)?;
        edits.property(c"no-map", &[])?;
        edits.word(END_NODE)?;

        let total = size + edits.used + edits.named;
        if total > MAX_TREE || total > out.len() {
            return None;
        }
        let (chosen_data, reserved_data) = edits.tokens[..edits.used].split_at(split);
        let mut inserts = [(chosen, chosen_data), (reserved, reserved_data)];
        if chosen > reserved {
            inserts.swap(0, 1);
        }
        let mut prev = 0;
        let mut pos = 0;
        for (at, data) in inserts {
            let count = at - prev;
            out[pos..pos + count].copy_from_slice(&tree[prev..at]);
            pos += count;
            out[pos..pos + data.len()].copy_from_slice(data);
            pos += data.len();
            prev = at;
        }
        out[pos..size + edits.used].copy_from_slice(&tree[prev..]);
        out[size + edits.used..total].copy_from_slice(&edits.names[..edits.named]);
        for (at, value) in [
            (4, total),
            (12, strings + edits.used),
            (32, names + edits.named),
            (36, strings - structure + edits.used),
        ] {
            out[at..at + 4].copy_from_slice(&(value as u32).to_be_bytes());
        }
        Some(total)
    }
}
