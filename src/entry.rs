//! Trusted RAM entry. Keep physical pointers out of the boot library.
use core::slice;
use k0::boot::{Error, Image, MemoryMap};
use k0::linux::{Probe, mark_handoff, tree_size, valid_zimage};

#[cfg(embedded_kernel)]
#[used]
#[expect(
    unsafe_code,
    reason = "the linker places the embedded kernel above the stack"
)]
#[unsafe(link_section = ".kernel")]
static ZIMAGE: [u8; include_bytes!(env!("K0_ZIMAGE")).len()] = *include_bytes!(env!("K0_ZIMAGE"));

/// Single-use proof of exclusive peripheral access from the firmware entry.
/// Only this module can construct one. It cannot be cloned or copied.
pub struct PeripheralAccess(());

pub struct Firmware<'a> {
    image: &'a Image,
    kernel: u32,
    dtb: u32,
}

impl<'a> Firmware<'a> {
    /// # Safety
    /// The caller enters once with a loaded image, a writable firmware tree
    /// covering its declared length and exclusive peripheral access until handoff.
    #[expect(
        unsafe_code,
        reason = "physical inputs and exclusive entry are firmware guarantees"
    )]
    pub unsafe fn new(image: &'a Image, kernel: u32, dtb: u32) -> Self {
        Self { image, kernel, dtb }
    }

    pub fn prepare(
        self,
        memory: MemoryMap,
        inspect: impl FnOnce(Probe<'_>, PeripheralAccess),
    ) -> Result<(), Error> {
        let (size, room) = memory.check(self.image, self.kernel, self.dtb)?;
        // SAFETY: the checked payload follows the live stack in the loaded image.
        #[expect(unsafe_code, reason = "borrow the checked embedded image")]
        let payload = unsafe { slice::from_raw_parts(self.kernel as *const u8, size) };
        if !valid_zimage(payload) {
            return Err(Error::Kernel);
        }
        // SAFETY: the map checks the prefix against RAM and the entire image.
        #[expect(unsafe_code, reason = "read the bounded DTB prefix")]
        let prefix = unsafe { slice::from_raw_parts(self.dtb as *const u8, 8) };
        let len = tree_size(prefix, room)?;
        // SAFETY: new guarantees exclusive access. The prefix borrow has ended.
        #[expect(unsafe_code, reason = "borrow the checked firmware tree exclusively")]
        let tree = unsafe { slice::from_raw_parts_mut(self.dtb as *mut u8, len) };
        inspect(mark_handoff(tree)?, PeripheralAccess(()));
        Ok(())
    }
}
