//! Mocha's staging window and reservations for the firmware entry.
use core::ops::Range;
#[cfg(any(test, all(feature = "ext4", feature = "android")))]
use k0::boot::placement::{self, Error, Placement};

// Keep the low 64 MiB free of staged payloads for kernel decompression.
pub(crate) const STAGING: Range<u32> = 0x8400_0000..0x8800_0000;

/// The incoming image covers k0, its stack and the embedded kernel.
/// All firmware inputs remain live until the external boot is ready.
#[cfg(any(test, all(feature = "ext4", feature = "android")))]
pub(super) fn plan(
    image: Range<u32>,
    tree: Range<u32>,
    initrd: Range<u32>,
    sizes: [u32; 3],
) -> Result<Placement, Error> {
    const RAM: Range<u32> = 0x8000_0000..0xfd00_0000;
    const FRAMEBUFFER: Range<u32> = 0xad01_2000..0xad01_2000 + 25_296_896;
    // ARM zImage writes BSS, a 4 KiB stack and up to 64 KiB of heap
    // above its last file byte. See docs/mocha.md for the tested profile.
    const ZIMAGE_WORKSPACE: u32 = 128 * 1024;
    const TREE_EXTRA: u32 = 16 * 1024;
    let live = [image, tree, initrd, FRAMEBUFFER];
    for (i, range) in live.iter().enumerate() {
        if range.is_empty() || range.start < RAM.start || range.end > RAM.end {
            return Err(Error::InvalidRange);
        }
        for prior in &live[..i] {
            if range.start < prior.end && prior.start < range.end {
                return Err(Error::Overlap);
            }
        }
    }
    placement::plan(STAGING, sizes, &live, ZIMAGE_WORKSPACE, TREE_EXTRA)
}
