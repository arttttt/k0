//! Checked address ranges.

/// A nonempty address range. It may end at the top of the address space.
#[derive(Clone, Copy)]
pub struct Span {
    first: u32,
    last: u32,
}

impl Span {
    pub fn new(start: u32, bytes: u32) -> Option<Self> {
        let last = start.checked_add(bytes.checked_sub(1)?)?;
        Some(Self { first: start, last })
    }

    pub fn contains(self, address: u32) -> bool {
        self.first <= address && address <= self.last
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.first <= other.last && other.first <= self.last
    }

    /// The part inside one block. `block` is a power of 2.
    pub fn within(self, start: u32, block: u32) -> Self {
        Self {
            first: self.first.max(start),
            last: self.last.min(start + (block - 1)),
        }
    }

    /// Start addresses of all blocks that overlap the range. `block` is a
    /// power of 2.
    pub fn blocks(self, block: u32) -> impl Iterator<Item = u32> {
        let first = self.first & !(block - 1);
        (0..=(self.last - first) / block).map(move |index| first + index * block)
    }

    /// Whether the range starts and ends at block boundaries.
    pub fn fills(self, block: u32) -> bool {
        self.first.is_multiple_of(block) && self.last % block == block - 1
    }
}

#[cfg(any(feature = "dcache", test))]
impl Span {
    pub fn covers(self, other: Self) -> bool {
        self.contains(other.first) && self.contains(other.last)
    }

    /// All blocks that the range touches. `block` is a power of 2.
    pub fn widened(self, block: u32) -> Self {
        Self {
            first: self.first & !(block - 1),
            last: self.last | (block - 1),
        }
    }
}
