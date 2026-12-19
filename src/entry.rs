//! Trusted RAM entry. Keep physical pointers out of the boot library.
use core::slice;
use k0::boot::{Error, Image, MemoryMap};
use k0::linux::{Probe, mark_handoff, tree_size, valid_zimage};

#[cfg(embedded_kernel)]
#[used]
#[unsafe(link_section = ".kernel")]
static ZIMAGE: [u8; include_bytes!(env!("K0_ZIMAGE")).len()] = *include_bytes!(env!("K0_ZIMAGE"));

pub struct Firmware<'a> {
    image: &'a Image,
    kernel: u32,
    dtb: u32,
}

impl<'a> Firmware<'a> {
    /// Caller guarantees a loaded image and exclusive ownership of the
    /// writable firmware tree, including its declared length, until handoff.
    pub unsafe fn new(image: &'a Image, kernel: u32, dtb: u32) -> Self {
        Self { image, kernel, dtb }
    }

    pub fn prepare(self, memory: MemoryMap, inspect: impl FnOnce(Probe<'_>)) -> Result<(), Error> {
        let (size, room) = memory.check(self.image, self.kernel, self.dtb)?;
        // SAFETY: the checked payload follows the live stack in the loaded image.
        let payload = unsafe { slice::from_raw_parts(self.kernel as *const u8, size) };
        if !valid_zimage(payload) {
            return Err(Error::Kernel);
        }
        // SAFETY: the map checks the prefix against RAM and the entire image.
        let prefix = unsafe { slice::from_raw_parts(self.dtb as *const u8, 8) };
        let len = tree_size(prefix, room)?;
        // SAFETY: new guarantees exclusive access. The prefix borrow has ended.
        let tree = unsafe { slice::from_raw_parts_mut(self.dtb as *mut u8, len) };
        inspect(mark_handoff(tree)?);
        Ok(())
    }
}
