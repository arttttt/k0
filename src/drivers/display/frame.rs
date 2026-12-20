//! A complete, tightly packed RGBA8 surface borrowed for scanout.
pub struct Frame<'a> {
    pixels: &'a [u32],
    pub(super) width: u16,
    pub(super) height: u16,
}

/// Full-width opaque rows positioned within a prepared surface.
#[cfg(feature = "logo")]
pub struct Band<'a> {
    pub top: u16,
    pub height: u16,
    pub runs: &'a [u8],
}

impl<'a> Frame<'a> {
    /// Overlay disjoint bands on a surface prefilled with `background`.
    /// Validate every run, including those that need no additional stores.
    #[cfg(feature = "logo")]
    pub fn compose(
        width: u16,
        height: u16,
        bands: &[Band<'_>],
        background: u32,
        output: &'a mut [u32],
    ) -> Option<Self> {
        let stride = usize::from(width);
        if output.is_empty() || stride.checked_mul(usize::from(height))? != output.len() {
            return None;
        }
        let mut next = 0;
        for band in bands {
            let end = band.top.checked_add(band.height)?;
            if band.height == 0 || band.top < next || end > height {
                return None;
            }
            let offset = usize::from(band.top) * stride;
            Self::paint(
                band.runs,
                Some(background),
                &mut output[offset..usize::from(end) * stride],
            )?;
            next = end;
        }
        Some(Self {
            pixels: output,
            width,
            height,
        })
    }

    /// Render a complete opaque frame directly into the caller's storage.
    #[cfg(feature = "panel")]
    pub(super) fn render(
        width: u16,
        height: u16,
        output: &'a mut [u32],
        rgb: impl Fn(u16, u16) -> [u8; 3],
    ) -> Option<Self> {
        let stride = usize::from(width);
        if output.is_empty() || stride.checked_mul(usize::from(height))? != output.len() {
            return None;
        }
        for (y, row) in (0..height).zip(output.chunks_exact_mut(stride)) {
            for (x, pixel) in (0..width).zip(row) {
                let [r, g, b] = rgb(x, y);
                *pixel = u32::from_ne_bytes([r, g, b, 255]);
            }
        }
        Some(Self {
            pixels: output,
            width,
            height,
        })
    }

    /// Each run is a nonzero little-endian u16 count followed by RGBA.
    pub fn decode(width: u16, height: u16, encoded: &[u8], output: &'a mut [u32]) -> Option<Self> {
        let words = usize::from(width).checked_mul(usize::from(height))?;
        if words == 0 || output.len() != words {
            return None;
        }
        Self::paint(encoded, None, output)?;
        Some(Self {
            pixels: output,
            width,
            height,
        })
    }

    fn paint(encoded: &[u8], background: Option<u32>, mut pixels: &mut [u32]) -> Option<()> {
        let (runs, tail) = encoded.as_chunks::<6>();
        if !tail.is_empty() {
            return None;
        }
        for &[lo, hi, r, g, b, a] in runs {
            let count = usize::from(u16::from_le_bytes([lo, hi]));
            if count == 0 || a != 255 {
                return None;
            }
            let (run, rest) = pixels.split_at_mut_checked(count)?;
            let color = u32::from_ne_bytes([r, g, b, a]);
            if Some(color) != background {
                run.fill(color);
            }
            pixels = rest;
        }
        pixels.is_empty().then_some(())
    }

    pub(super) fn address(&self) -> Option<u32> {
        let base = u32::try_from(self.pixels.as_ptr() as usize).ok()?;
        base.checked_add(u32::try_from(size_of_val(self.pixels)).ok()?)?;
        (base != 0 && base.is_multiple_of(256)).then_some(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "logo")]
    #[test]
    fn compose_requires_disjoint_complete_bands_inside_the_frame() {
        let background = u32::from_ne_bytes([8, 8, 8, 255]);
        let mut out = [background; 5];
        let row = |top| super::Band {
            top,
            height: 1,
            runs: &[1, 0, 32, 64, 96, 255],
        };
        assert!(Frame::compose(1, 5, &[row(1), row(3)], background, &mut out).is_some());
        let lit = u32::from_ne_bytes([32, 64, 96, 255]);
        assert_eq!(out, [background, lit, background, lit, background]);
        for top in [0, 1, 5, u16::MAX] {
            assert!(Frame::compose(1, 5, &[row(1), row(top)], background, &mut out).is_none());
        }
        let empty = Band {
            height: 0,
            runs: &[],
            ..row(0)
        };
        assert!(Frame::compose(1, 5, &[empty], background, &mut out).is_none());
        assert!(Frame::compose(1, 4, &[row(1)], background, &mut out).is_none());
        assert!(Frame::compose(5, 1, &[row(0)], background, &mut out).is_none());
    }

    #[test]
    fn background_runs_advance_and_validate_without_writing() {
        let black = u32::from_ne_bytes([0, 0, 0, 255]);
        let mut out = [17; 2];
        let encoded = [1, 0, 0, 0, 0, 255, 1, 0, 1, 2, 3, 255];
        Frame::paint(&encoded, Some(black), &mut out).unwrap();
        assert_eq!(out, [17, u32::from_ne_bytes([1, 2, 3, 255])]);
        assert!(Frame::paint(&[3, 0, 0, 0, 0, 255], Some(black), &mut out).is_none());
        assert!(Frame::paint(&[2, 0, 0, 0, 0, 0], Some(black), &mut out).is_none());
    }

    #[test]
    fn exact_runs_only() {
        let mut out = [0; 2];
        let two = [2, 0, 1, 2, 3, 255];
        assert!(Frame::decode(1, 2, &two, &mut out).is_some());
        assert_eq!(out, [u32::from_ne_bytes([1, 2, 3, 255]); 2]);
        for bad in [
            &two[..5],
            &[],
            &[1, 0, 1, 2, 3, 255],
            &[3, 0, 1, 2, 3, 255],
            &[2, 0, 1, 2, 3, 0],
            &[0, 0, 1, 2, 3, 255, 2, 0, 1, 2, 3, 255],
        ] {
            assert!(Frame::decode(1, 2, bad, &mut out).is_none());
        }
        assert!(Frame::decode(2, 2, &two, &mut out).is_none());
    }
}
