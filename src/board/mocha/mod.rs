mod probe;

use core::slice;
use k0::boot::{Error, Image};
use k0::linux::{mark_handoff, tree_size, valid_zimage};

const DRAM: u32 = 0x8000_0000;
const LOWMEM_END: u32 = DRAM + 128 * 1024 * 1024;
const FIRMWARE: u32 = 0xfd00_0000;

/// The entry stub must provide a loaded image and a trusted writable
/// firmware tree, with no other core or device accessing either buffer.
pub unsafe fn prepare(image: &Image, kernel: u32, dtb: u32) -> Result<(), Error> {
    let room = image.tree_room(dtb, FIRMWARE)?;
    if image.start < DRAM || image.end > LOWMEM_END {
        return Err(Error::Image);
    }
    if dtb < DRAM {
        return Err(Error::Address);
    }
    let size = image.kernel_size(kernel)?;
    // SAFETY: the payload follows the live stack in the loaded image.
    let payload = unsafe { slice::from_raw_parts(kernel as *const u8, size) };
    if !valid_zimage(payload) {
        return Err(Error::Kernel);
    }
    // SAFETY: tree_room checked the prefix against RAM and the entire image.
    let prefix = unsafe { slice::from_raw_parts(dtb as *const u8, 8) };
    let len = tree_size(prefix, room)?;
    // SAFETY: firmware owns this tree until handoff. Its declared length fits
    // the available space, and the shared prefix borrow is finished.
    let tree = unsafe { slice::from_raw_parts_mut(dtb as *mut u8, len) };
    let fields = mark_handoff(tree)?;
    // SAFETY: the firmware granted exclusive access until the kernel starts.
    unsafe { probe::run(fields) };
    Ok(())
}
