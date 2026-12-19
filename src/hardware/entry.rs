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

/// A single, non-cloneable capability tied to one firmware entry.
#[cfg_attr(not(all(feature = "ext4", feature = "android")), allow(dead_code))]
pub struct EntryMemory<'a> {
    image: &'a Image,
    tree: Range<u32>,
    #[cfg(feature = "stage")]
    free: Option<Range<u32>>,
}

#[cfg(all(feature = "ext4", feature = "android"))]
impl EntryMemory<'_> {
    pub fn image(&self) -> Range<u32> {
        self.image.start..self.image.end
    }

    pub fn tree(&self) -> Range<u32> {
        self.tree.clone()
    }
}

#[cfg(feature = "stage")]
impl<'a> EntryMemory<'a> {
    /// The caller can request smaller slices but cannot enlarge the grant.
    pub fn reserve(
        self,
        plan: k0::boot::placement::Placement,
        sizes: [u32; 3],
    ) -> Option<k0::stage::Buffers<'a>> {
        let window = self.free?;
        let ranges = [plan.kernel, plan.ramdisk, plan.tree];
        let mut next = window.start;
        for (range, size) in ranges.iter().zip(sizes) {
            if size == 0
                || range.start < next
                || range.end > window.end
                || range.start.checked_add(size)? > range.end
            {
                return None;
            }
            next = range.end;
        }
        let starts = ranges.map(|range| range.start);
        let parts = core::array::from_fn(|i| {
            let ptr = starts[i] as *mut u8;
            let len = sizes[i] as usize;
            // SAFETY: this consumes the only grant. All three ranges are
            // ordered, disjoint, inside the exclusive entry window, and
            // initialized before they are exposed as mutable byte slices.
            unsafe {
                ptr.write_bytes(0, len);
                slice::from_raw_parts_mut(ptr, len)
            }
        });
        Some(k0::stage::Buffers { starts, parts })
    }
}

pub struct Firmware<'a> {
    image: &'a Image,
    kernel: u32,
    dtb: u32,
    #[cfg(feature = "stage")]
    window: Range<u32>,
}

impl<'a> Firmware<'a> {
    /// # Safety
    /// The caller enters once with a loaded image, a writable firmware tree
    /// covering its declared length and exclusive peripheral access until handoff.
    /// Outside the live inputs the supplied staging window must be
    /// exclusively owned, writable RAM, smaller than isize::MAX.
    pub(super) unsafe fn new(
        image: &'a Image,
        kernel: u32,
        dtb: u32,
        #[cfg(feature = "stage")] window: Range<u32>,
    ) -> Self {
        Self {
            image,
            kernel,
            dtb,
            #[cfg(feature = "stage")]
            window,
        }
    }

    pub fn prepare(
        self,
        memory: MemoryMap,
        inspect: impl FnOnce(Handoff<'_>, PeripheralAccess, EntryMemory<'_>),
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
        // This entry contract currently supports an empty FDT reservation
        // map only. A new firmware reservation must be reviewed by the port.
        #[cfg(feature = "stage")]
        let no_reservations =
            tree[16..20] == 40u32.to_be_bytes() && tree.get(40..56) == Some(&[0; 16]);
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
        let tree = self.dtb..self.dtb + len as u32;
        #[cfg(feature = "stage")]
        let free = inputs.initrd.clone().and_then(|rd| {
            let live = [self.image.start..self.image.end, tree.clone(), rd];
            (no_reservations
                && live
                    .iter()
                    .all(|r| r.end <= self.window.start || r.start >= self.window.end))
            .then_some(self.window)
        });
        let ram = EntryMemory {
            image: self.image,
            tree,
            #[cfg(feature = "stage")]
            free,
        };
        inspect(inputs, PeripheralAccess(()), ram);
        Ok(())
    }
}
