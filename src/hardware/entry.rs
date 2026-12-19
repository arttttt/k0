//! Trusted RAM entry. Keep physical pointers out of the boot library.
use core::{ops::Range, slice};
use k0::boot::{Error, Image, MemoryMap};
use k0::linux::{Handoff, mark_handoff, tree_size, valid_zimage};

#[cfg(embedded_kernel)]
#[used]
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
    pub(super) unsafe fn new(image: &'a Image, kernel: u32, dtb: u32) -> Self {
        Self { image, kernel, dtb }
    }

    pub fn prepare(
        self,
        memory: MemoryMap,
        inspect: impl FnOnce(Handoff<'_>, PeripheralAccess, Range<u32>, Range<u32>),
    ) -> Result<(), Error> {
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
        let mut inputs = mark_handoff(tree)?;
        if let Some(record) = inputs.probe.entry_map.take() {
            let words = [
                self.image.start,
                self.kernel,
                self.image.end,
                self.dtb,
                len as u32,
            ];
            for (dst, word) in record.as_chunks_mut::<4>().0.iter_mut().zip(words) {
                dst.copy_from_slice(&word.to_be_bytes());
            }
        }
        inspect(
            inputs,
            PeripheralAccess(()),
            self.image.start..self.image.end,
            self.dtb..self.dtb + len as u32,
        );
        Ok(())
    }
}
