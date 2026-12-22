//! Mocha's staging window and reservations for the firmware entry.
use core::ops::Range;
#[cfg(any(test, all(feature = "ext4", feature = "android")))]
use k0::boot::placement::{self, Error, Placement};

// Keep the low 64 MiB free of staged payloads for kernel decompression.
const RAM: Range<u32> = 0x8000_0000..0xfd00_0000;
pub(super) const FRAMEBUFFER: Range<u32> = 0xad01_2000..0xad01_2000 + 25_296_896;
pub(crate) const MEMORY: k0::boot::MemoryMap = k0::boot::MemoryMap {
    ram_start: RAM.start,
    firmware_start: RAM.end,
    image_limit: RAM.start + 128 * 1024 * 1024,
    staging: RAM.start + 64 * 1024 * 1024..RAM.start + 128 * 1024 * 1024,
};
// Keep the profile value free of absolute pointers in the relocatable image.
pub(crate) const RESERVED: &[Range<u32>] = &[FRAMEBUFFER];
#[cfg(any(test, feature = "verify"))]
pub(super) const USB_INITRD: Range<u32> = 0x8200_0000..0x8340_0000;
#[cfg(feature = "stage")]
pub(super) const VERIFY_TIMEOUT_US: u32 = 120_000_000;
#[cfg(any(test, all(feature = "ext4", feature = "android")))]
pub(super) const ZIMAGE_WORKSPACE: u32 = 128 * 1024;

/// The incoming image covers k0, its stack and the embedded kernel.
/// All firmware inputs remain live until the external boot is ready.
#[cfg(any(test, all(feature = "ext4", feature = "android")))]
pub(super) fn live_ranges(
    image: Range<u32>,
    tree: Range<u32>,
    initrd: Range<u32>,
) -> Result<[Range<u32>; 4], Error> {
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
    Ok(live)
}

#[cfg(any(test, all(feature = "ext4", feature = "android")))]
pub(super) fn plan(
    image: Range<u32>,
    tree: Range<u32>,
    initrd: Range<u32>,
    sizes: [u32; 3],
) -> Result<Placement, Error> {
    let live = live_ranges(image, tree, initrd)?;
    // ARM zImage writes BSS, a 4 KiB stack and up to 64 KiB of heap
    // above its last file byte. See docs/mocha.md for the tested profile.
    placement::plan(
        MEMORY.staging,
        sizes,
        &live,
        ZIMAGE_WORKSPACE,
        placement::TREE_EDIT_BYTES,
    )
}
