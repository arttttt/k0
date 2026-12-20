//! Exclusive destinations for the kernel, ramdisk and device tree.
pub struct Buffers<'a> {
    pub starts: [u32; 3],
    pub parts: [&'a mut [u8]; 3],
}

impl Buffers<'_> {
    /// Linux takes the exclusive end of the exact payload, without page padding.
    pub fn ramdisk(&self) -> Option<core::ops::Range<u32>> {
        let start = self.starts[1];
        let size = u32::try_from(self.parts[1].len()).ok()?;
        let end = start.checked_add(size)?;
        (start < end && end <= self.starts[2]).then_some(start..end)
    }

    pub fn clear(&mut self) {
        for part in &mut self.parts {
            part.fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramdisk_ends_before_alignment_padding_and_cannot_wrap() {
        let mut buffers = Buffers {
            starts: [0x1000, 0x2000, 0x3000],
            parts: [&mut [], &mut [0; 17], &mut []],
        };
        assert_eq!(buffers.ramdisk(), Some(0x2000..0x2011));
        buffers.starts[2] = 0x2010;
        assert_eq!(buffers.ramdisk(), None);
        buffers.starts[1] = u32::MAX - 16;
        buffers.starts[2] = u32::MAX;
        assert_eq!(buffers.ramdisk(), None);
        buffers.parts[1] = &mut [];
        assert_eq!(buffers.ramdisk(), None);
    }
}
