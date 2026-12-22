//! Compute physical destinations without accessing memory.
use core::ops::Range;

/// Space reserved for handoff properties and framebuffer publication.
pub const TREE_EDIT_BYTES: u32 = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidRange,
    EmptySection,
    Overflow,
    NoSpace,
    Overlap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub kernel: Range<u32>,
    pub ramdisk: Range<u32>,
    /// Includes the caller's extra capacity for edits to the device tree.
    pub tree: Range<u32>,
}

impl Placement {
    /// The complete destination, including padding between sections.
    pub fn span(&self) -> Range<u32> {
        self.kernel.start..self.tree.end
    }
}

/// Place each section at a 4 KiB boundary. Leave the kernel workspace
/// outside the kernel payload so copies and hashes use its exact length.
/// The port chooses the window. A conflict rejects that choice without
/// silently moving the image. All ranges have exclusive ends.
pub fn plan(
    window: Range<u32>,
    sizes: [u32; 3],
    reserved: &[Range<u32>],
    kernel_workspace: u32,
    tree_extra: u32,
) -> Result<Placement, Error> {
    if window.is_empty() || reserved.iter().any(Range::is_empty) {
        return Err(Error::InvalidRange);
    }
    if sizes.contains(&0) {
        return Err(Error::EmptySection);
    }
    let mut next = window.start;
    let mut place = |size, workspace| {
        let start = next.checked_next_multiple_of(4096).ok_or(Error::Overflow)?;
        let end = start.checked_add(size).ok_or(Error::Overflow)?;
        next = end.checked_add(workspace).ok_or(Error::Overflow)?;
        if next > window.end {
            return Err(Error::NoSpace);
        }
        Ok(start..end)
    };
    let placement = Placement {
        kernel: place(sizes[0], kernel_workspace)?,
        ramdisk: place(sizes[1], 0)?,
        tree: place(sizes[2].checked_add(tree_extra).ok_or(Error::Overflow)?, 0)?,
    };
    let span = placement.span();
    for region in reserved {
        if region.start < span.end && span.start < region.end {
            return Err(Error::Overlap);
        }
    }
    Ok(placement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::slice;

    #[test]
    fn aligns_starts_and_preserves_exact_lengths() {
        let sizes = [4096, 4097, 64];
        let reserved = [0x1000..0x2000, 0x5080..0x6000];
        let p = plan(0x1001..0x5080, sizes, &reserved, 0, 64).unwrap();
        assert_eq!(p.kernel, 0x2000..0x3000);
        assert_eq!(p.ramdisk, 0x3000..0x4001);
        assert_eq!(p.tree, 0x5000..0x5080);
        assert_eq!(p.span(), 0x2000..0x5080);
        assert_eq!(plan(0x1001..0x507f, sizes, &[], 0, 64), Err(Error::NoSpace));
    }

    #[test]
    fn kernel_workspace_is_reserved_even_for_small_payloads() {
        let p = plan(0x1000..0x5000, [1; 3], &[], 4096, 0).unwrap();
        assert_eq!(p.kernel, 0x1000..0x1001);
        assert_eq!(p.ramdisk, 0x3000..0x3001);
        let gap = 0x1800..0x1900;
        assert_eq!(
            plan(0x1000..0x5000, [1; 3], slice::from_ref(&gap), 4096, 0),
            Err(Error::Overlap)
        );
        assert_eq!(
            plan(0..u32::MAX, [1; 3], &[], u32::MAX, 0),
            Err(Error::Overflow)
        );
    }

    #[test]
    fn rejects_conflicts_in_sections_padding_and_tree_growth() {
        for region in [
            0x0fff..0x1001,
            0x1100..0x1200,
            0x2000..0x2001,
            0x3001..0x3002,
            0x0800..0x4000,
        ] {
            let result = plan(0x1000..0x9000, [1; 3], slice::from_ref(&region), 0, 1);
            assert_eq!(result, Err(Error::Overlap));
        }
    }

    #[test]
    fn rejects_invalid_inputs_before_placement() {
        for start in [1, 2] {
            let region = start..1;
            let reserved = slice::from_ref(&region);
            assert_eq!(
                plan(0..0x4000, [1; 3], reserved, 0, 0),
                Err(Error::InvalidRange)
            );
            assert_eq!(plan(region, [1; 3], &[], 0, 0), Err(Error::InvalidRange));
        }
        for sizes in [[0, 1, 1], [1, 0, 1], [1, 1, 0]] {
            assert_eq!(plan(0..0x4000, sizes, &[], 0, 1), Err(Error::EmptySection));
        }
    }

    #[test]
    fn rejects_alignment_end_and_capacity_overflow() {
        let high = 0xffff_f000..u32::MAX;
        assert_eq!(plan(high.clone(), [1; 3], &[], 0, 0), Err(Error::Overflow));
        assert_eq!(plan(high, [4096, 1, 1], &[], 0, 0), Err(Error::Overflow));
        assert_eq!(
            plan(0..u32::MAX, [1; 3], &[], 0, u32::MAX),
            Err(Error::Overflow)
        );
    }
}
