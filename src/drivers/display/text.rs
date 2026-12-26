//! Fixed-width text on a prefilled surface, without `core::fmt`.
use super::{Frame, font};
use core::num::NonZeroU8;

/// One blank column and three blank rows separate the glyphs.
const CELL_WIDTH: usize = font::WIDTH + 1;
const CELL_HEIGHT: usize = font::HEIGHT + 3;
/// Blank cells at the left and top edges.
const MARGIN: usize = 1;

pub struct Page<'a> {
    pixels: &'a mut [u32],
    width: u16,
    height: u16,
    scale: usize,
    color: u32,
    columns: usize,
    rows: usize,
    column: usize,
    row: usize,
    complete: bool,
}

impl<'a> Page<'a> {
    /// `scale` is the side of one glyph dot in pixels.
    pub fn new(
        width: u16,
        height: u16,
        scale: NonZeroU8,
        color: u32,
        pixels: &'a mut [u32],
    ) -> Self {
        let scale = usize::from(scale.get());
        Self {
            pixels,
            width,
            height,
            scale,
            color,
            columns: usize::from(width) / (CELL_WIDTH * scale),
            rows: usize::from(height) / (CELL_HEIGHT * scale),
            column: MARGIN,
            row: MARGIN,
            complete: true,
        }
    }

    pub fn text(&mut self, text: &str) -> &mut Self {
        for byte in text.bytes() {
            self.put(byte);
        }
        self
    }

    pub fn decimal(&mut self, mut value: u32) -> &mut Self {
        const MAX_DIGITS: usize = u32::MAX.ilog10() as usize + 1;
        let mut digits = [0; MAX_DIGITS];
        let mut first = MAX_DIGITS;
        loop {
            first -= 1;
            digits[first] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        for &digit in &digits[first..] {
            self.put(digit);
        }
        self
    }

    /// All eight digits with the prefix `0x`.
    pub fn hex(&mut self, value: u32) -> &mut Self {
        self.text("0x");
        for shift in (0..u32::BITS).step_by(4).rev() {
            self.put(b"0123456789abcdef"[(value >> shift) as usize & 0xf]);
        }
        self
    }

    pub fn line(&mut self) -> &mut Self {
        self.column = MARGIN;
        self.row = self.row.saturating_add(1);
        self
    }

    /// Refuse a page with any character outside the surface.
    pub fn finish(self) -> Option<Frame<'a>> {
        if !self.complete {
            return None;
        }
        Frame::prepared(self.width, self.height, self.pixels)
    }

    fn put(&mut self, byte: u8) {
        // Inside these limits no coordinate below can overflow.
        if self.column >= self.columns || self.row >= self.rows {
            self.complete = false;
            return;
        }
        let stride = usize::from(self.width);
        let left = self.column * CELL_WIDTH * self.scale;
        let top = self.row * CELL_HEIGHT * self.scale;
        self.column += 1;
        for (y, dots) in font::glyph(byte).into_iter().enumerate() {
            for x in (0..font::WIDTH).filter(|x| dots >> (font::WIDTH - 1 - x) & 1 != 0) {
                let start = (top + y * self.scale) * stride + left + x * self.scale;
                for line in 0..self.scale {
                    let start = start + line * stride;
                    match self.pixels.get_mut(start..start + self.scale) {
                        Some(run) => run.fill(self.color),
                        None => self.complete = false,
                    }
                }
            }
        }
    }
}
