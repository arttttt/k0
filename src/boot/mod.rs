//! Physical ranges use an exclusive upper bound.
use core::ops::Range;

/// Maximum bytes in an archive, streamed member or complete split kit.
/// The device tree's extra edit space is outside this input budget.
pub const MAX_PAYLOAD: u32 = 20 * 1024 * 1024;

pub mod banks;
#[cfg(feature = "stage")]
pub mod buffers;
#[cfg(feature = "display")]
pub mod framebuffer;
pub mod placement;

#[derive(Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Error {
    Image = 1,
    Address,
    Overlap,
    Kernel,
    Tree,
    Scanout,
    Recovery,
    Watchdog,
    PowerBus,
    /// A CPU control register differs from its value at entry.
    Processor,
    /// A standalone diagnostic has finished. It never enters Linux.
    #[cfg(feature = "ram-info")]
    Diagnostic = 11,
}

/// Passed by the architecture entry code.
#[repr(C)]
pub struct Image {
    pub start: u32,
    pub end: u32,
}

/// Physical bounds supplied by the port after DRAM is usable.
pub struct MemoryMap {
    pub ram_start: u32,
    pub image_limit: u32,
    pub firmware_start: u32,
    pub staging: Range<u32>,
}

impl MemoryMap {
    /// Returns the kernel length and the maximum non-overlapping DTB length.
    pub fn check(
        &self,
        image: &Image,
        kernel: u32,
        dtb: u32,
        reservations: &[Range<u32>],
    ) -> Result<(usize, u32), Error> {
        let window = &self.staging;

        if self.ram_start >= self.image_limit
            || window.start < self.ram_start
            || window.is_empty()
            || window.end > self.image_limit
            || (window.start | window.end) & 7 != 0
            || window.end - window.start > i32::MAX as u32
            || reservations.iter().any(|reserved| {
                reserved.is_empty()
                    || reserved.start < self.ram_start
                    || reserved.end > self.firmware_start
                    || (window.start < reserved.end && reserved.start < window.end)
            })
            || image.start < self.ram_start
            || image.end > self.image_limit
            || self.image_limit > self.firmware_start
        {
            return Err(Error::Image);
        }
        if dtb < self.ram_start {
            return Err(Error::Address);
        }
        let room = image.tree_room(dtb, self.firmware_start)?;
        Ok((image.kernel_size(kernel)?, room))
    }
}

impl Image {
    /// Maximum contiguous space for the incoming tree up to a reserved area.
    fn tree_room(&self, addr: u32, limit: u32) -> Result<u32, Error> {
        if self.start >= self.end {
            return Err(Error::Image);
        }
        let end = addr.checked_add(8).ok_or(Error::Address)?;
        if addr == 0 || addr & 7 != 0 || end > limit {
            return Err(Error::Address);
        }
        if addr < self.end && self.start < end {
            return Err(Error::Overlap);
        }
        Ok(if end <= self.start {
            self.start.min(limit) - addr
        } else {
            limit - addr
        })
    }

    fn kernel_size(&self, entry: u32) -> Result<usize, Error> {
        if entry <= self.start || entry >= self.end || entry & 3 != 0 {
            return Err(Error::Kernel);
        }
        Ok((self.end - entry) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_reservations_bound_both_inputs() {
        let map = MemoryMap {
            ram_start: 0x1000,
            image_limit: 0x4000,
            firmware_start: 0x8000,
            staging: 0x3000..0x4000,
        };
        let image = Image {
            start: 0x2000,
            end: 0x4000,
        };
        let check = |dt| map.check(&image, 0x3000, dt, &[]);
        assert_eq!(check(0x1000), Ok((4096, 4096)));
        assert_eq!(check(0x4000), Ok((4096, 16384)));
        assert_eq!(check(0xff8), Err(Error::Address));
        assert_eq!(check(0x8000), Err(Error::Address));
        assert_eq!(check(0x3000), Err(Error::Overlap));
        let outside = Image {
            start: 0x2000,
            end: 0x4001,
        };
        assert_eq!(map.check(&outside, 0x3000, 0x1000, &[]), Err(Error::Image));
    }

    #[test]
    fn exclusive_boundaries_and_wraparound() {
        let image = Image {
            start: 0x1000,
            end: 0x2000,
        };
        let room = |p| image.tree_room(p, 0x4000);
        assert_eq!(room(0xff8), Ok(8));
        assert_eq!(room(0x2000), Ok(0x2000));
        assert_eq!(room(0x1000), Err(Error::Overlap));
        for p in [0, 0x2001, 0x4000, u32::MAX - 7] {
            assert_eq!(room(p), Err(Error::Address));
        }
        assert_eq!(image.kernel_size(0x1800), Ok(0x800));
        assert_eq!(image.kernel_size(0x2000), Err(Error::Kernel));
        let empty = Image { start: 1, end: 1 };
        assert_eq!(empty.tree_room(8, 32), Err(Error::Image));
    }
}
