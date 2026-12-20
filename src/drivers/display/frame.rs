//! A complete, tightly packed RGBA8 surface borrowed for scanout.
pub struct Frame<'a> {
    pixels: &'a [u8],
    pub(super) width: u16,
    pub(super) height: u16,
}

/// Full-width opaque rows positioned within a black surface.
#[cfg(feature = "logo")]
pub struct Band<'a> {
    pub top: u16,
    pub height: u16,
    pub runs: &'a [u8],
}

impl<'a> Frame<'a> {
    /// Decode top-to-bottom, without a temporary frame or overlapping rows.
    #[cfg(feature = "logo")]
    pub fn compose(
        width: u16,
        height: u16,
        bands: &[Band<'_>],
        output: &'a mut [u8],
    ) -> Option<Self> {
        let stride = usize::from(width) * 4;
        if output.is_empty() || stride.checked_mul(usize::from(height))? != output.len() {
            return None;
        }
        let mut next = 0;
        for band in bands {
            let end = band.top.checked_add(band.height)?;
            if band.top < next || end > height {
                return None;
            }
            let offset = usize::from(band.top) * stride;
            output[usize::from(next) * stride..offset]
                .as_chunks_mut::<4>()
                .0
                .fill([0, 0, 0, 255]);
            Frame::decode(
                width,
                band.height,
                band.runs,
                &mut output[offset..usize::from(end) * stride],
            )?;
            next = end;
        }
        output[usize::from(next) * stride..]
            .as_chunks_mut::<4>()
            .0
            .fill([0, 0, 0, 255]);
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
        output: &'a mut [u8],
        rgb: impl Fn(u16, u16) -> [u8; 3],
    ) -> Option<Self> {
        let stride = usize::from(width).checked_mul(4)?;
        if output.is_empty() || stride.checked_mul(usize::from(height))? != output.len() {
            return None;
        }
        for (y, row) in (0..height).zip(output.chunks_exact_mut(stride)) {
            for (x, pixel) in (0..width).zip(row.as_chunks_mut::<4>().0) {
                let [r, g, b] = rgb(x, y);
                *pixel = [r, g, b, 255];
            }
        }
        Some(Self {
            pixels: output,
            width,
            height,
        })
    }

    /// Each run is a nonzero little-endian u16 count followed by RGBA.
    pub fn decode(width: u16, height: u16, encoded: &[u8], output: &'a mut [u8]) -> Option<Self> {
        let bytes = usize::from(width)
            .checked_mul(usize::from(height))?
            .checked_mul(4)?;
        let (runs, tail) = encoded.as_chunks::<6>();
        if bytes == 0 || output.len() != bytes || !tail.is_empty() {
            return None;
        }
        let mut pixels = output.as_chunks_mut::<4>().0;
        for &[lo, hi, r, g, b, a] in runs {
            let count = usize::from(u16::from_le_bytes([lo, hi]));
            if count == 0 || a != 255 {
                return None;
            }
            let (run, rest) = pixels.split_at_mut_checked(count)?;
            run.fill([r, g, b, a]);
            pixels = rest;
        }
        if !pixels.is_empty() {
            return None;
        }
        Some(Self {
            pixels: output,
            width,
            height,
        })
    }

    pub(super) fn address(&self) -> Option<u32> {
        let base = u32::try_from(self.pixels.as_ptr() as usize).ok()?;
        base.checked_add(u32::try_from(self.pixels.len()).ok()?)?;
        (base != 0 && base.is_multiple_of(256)).then_some(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "logo")]
    #[test]
    fn compose_requires_disjoint_complete_bands_inside_the_frame() {
        let mut out = [0u8; 20];
        let row = |top| super::Band {
            top,
            height: 1,
            runs: &[1, 0, 32, 64, 96, 255],
        };
        assert!(Frame::compose(1, 5, &[row(1), row(3)], &mut out).is_some());
        let black = [0, 0, 0, 255];
        let lit = [32, 64, 96, 255];
        assert_eq!(out.as_chunks::<4>().0, &[black, lit, black, lit, black]);
        for top in [0, 1, 5, u16::MAX] {
            assert!(Frame::compose(1, 5, &[row(1), row(top)], &mut out).is_none());
        }
        assert!(Frame::compose(1, 4, &[row(1)], &mut out).is_none());
        assert!(Frame::compose(5, 1, &[row(0)], &mut out).is_none());
    }

    #[test]
    fn exact_runs_only() {
        let mut out = [0; 8];
        let two = [2, 0, 1, 2, 3, 255];
        assert!(Frame::decode(1, 2, &two, &mut out).is_some());
        assert_eq!(out, [1, 2, 3, 255, 1, 2, 3, 255]);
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
