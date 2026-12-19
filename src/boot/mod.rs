//! Physical ranges use an exclusive upper bound.

#[derive(Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Error {
    Image = 1,
    Address,
    Overlap,
    Kernel,
    Tree,
}

/// Passed by the architecture entry code.
#[repr(C)]
pub struct Image {
    pub start: u32,
    pub end: u32,
}

impl Image {
    /// Maximum contiguous space for the incoming tree up to a reserved area.
    pub fn tree_room(&self, addr: u32, limit: u32) -> Result<u32, Error> {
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

    pub fn kernel_size(&self, entry: u32) -> Result<usize, Error> {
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
