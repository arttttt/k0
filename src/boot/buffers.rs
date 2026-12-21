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

/// Exactly one candidate may use the staging grant at a time. Dropping
/// a rejected candidate permits retry. Sealing consumes the grant forever.
pub struct Staging<T>(core::cell::RefCell<Option<T>>);

pub struct Lease<'a, T>(core::cell::RefMut<'a, Option<T>>);

impl<T> Staging<T> {
    pub fn new(grant: T) -> Self {
        Self(core::cell::RefCell::new(Some(grant)))
    }

    pub fn acquire(&self) -> Option<Lease<'_, T>> {
        let guard = self.0.try_borrow_mut().ok()?;
        guard.as_ref()?;
        Some(Lease(guard))
    }
}

impl<T> Lease<'_, T> {
    pub fn grant(&mut self) -> Option<&mut T> {
        self.0.as_mut()
    }

    pub fn seal(mut self) -> Option<T> {
        self.0.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_rejected_candidate_can_return_the_grant() {
        let staging = Staging::new(1);
        let mut candidate = staging.acquire().unwrap();
        *candidate.grant().unwrap() = 2;
        assert!(staging.acquire().is_none());
        drop(candidate);
        let working = staging.acquire().unwrap();
        assert_eq!(working.seal(), Some(2));
        assert!(staging.acquire().is_none());
    }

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
