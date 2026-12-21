//! Description of a linear scanout. The display driver retains the DMA loan.
use core::ops::Range;

#[derive(Clone, Copy)]
pub enum PixelFormat {
    /// R, G, B, A in increasing byte addresses.
    Rgba8888,
}

impl PixelFormat {
    pub fn row_bytes(self, width: u16) -> u32 {
        match self {
            Self::Rgba8888 => u32::from(width) * 4,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub address: u32,
    pub width: u16,
    pub height: u16,
    pub stride: u32,
    pub format: PixelFormat,
}

impl Framebuffer {
    /// Include row padding in the DMA extent. Reject empty or wrapping ranges.
    pub fn range(self) -> Option<Range<u32>> {
        if self.address == 0
            || self.width == 0
            || self.height == 0
            || self.stride < self.format.row_bytes(self.width)
        {
            return None;
        }
        let bytes = self.stride.checked_mul(u32::from(self.height))?;
        Some(self.address..self.address.checked_add(bytes)?)
    }
}
