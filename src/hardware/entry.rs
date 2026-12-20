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
    #[cfg(any(feature = "stage", feature = "logo"))]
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

#[cfg(feature = "logo")]
impl EntryMemory<'_> {
    /// Lend initialized, word-aligned storage without first clearing it to zero.
    pub fn scratch_words(&mut self, count: u32, fill: u32) -> Option<&mut [u32]> {
        use core::mem::MaybeUninit;
        let window = self.free.as_ref()?;
        let bytes = count.checked_mul(size_of::<u32>() as u32)?;
        if count == 0 || bytes > window.end - window.start || !window.start.is_multiple_of(4) {
            return None;
        }
        // SAFETY: prepare excluded every live input. The range is aligned,
        // wholly inside the grant and exclusively borrowed until release.
        let words = unsafe {
            slice::from_raw_parts_mut(window.start as *mut MaybeUninit<u32>, count as usize)
        };
        let (blocks, tail) = words.as_chunks_mut::<8>();
        blocks.fill([MaybeUninit::new(fill); 8]);
        tail.fill(MaybeUninit::new(fill));
        // SAFETY: the blocks and the remaining tail cover every word.
        Some(unsafe { words.assume_init_mut() })
    }
}

#[cfg(feature = "stage")]
impl<'a> EntryMemory<'a> {
    /// Split the grant before opening an archive. The upper half is
    /// permanently removed from the remaining section allocator.
    #[cfg(feature = "verify")]
    pub fn archive(&mut self, size: u32) -> Option<&'a mut [u8]> {
        let window = self.free.as_mut()?;
        let start = window.start.midpoint(window.end);
        if size == 0 || size > window.end - start {
            return None;
        }
        window.end = start;
        // SAFETY: this subrange was removed from the exclusive grant.
        Some(unsafe { initialized(start, size) })
    }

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
            // SAFETY: the single grant is consumed. The three nonempty
            // ranges are ordered, disjoint and inside its remaining window.
            unsafe { initialized(starts[i], sizes[i]) }
        });
        Some(k0::stage::Buffers { starts, parts })
    }
}

/// # Safety
/// Caller owns the complete writable RAM range for the returned lifetime.
#[cfg(feature = "stage")]
unsafe fn initialized<'a>(start: u32, size: u32) -> &'a mut [u8] {
    let ptr = start as *mut u8;
    let len = size as usize;
    // SAFETY: the caller grants exclusive access. Initialize the range
    // before lending it to safe code.
    unsafe {
        ptr.write_bytes(0, len);
        slice::from_raw_parts_mut(ptr, len)
    }
}

pub struct Firmware<'a> {
    image: &'a Image,
    kernel: u32,
    dtb: u32,
    #[cfg(any(feature = "stage", feature = "logo"))]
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
        #[cfg(any(feature = "stage", feature = "logo"))] window: Range<u32>,
    ) -> Self {
        Self {
            image,
            kernel,
            dtb,
            #[cfg(any(feature = "stage", feature = "logo"))]
            window,
        }
    }

    pub fn prepare<D>(
        self,
        memory: MemoryMap,
        describe: impl FnOnce(&[u8]) -> D,
        inspect: impl FnOnce(Handoff<'_>, PeripheralAccess, EntryMemory<'_>, D),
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
        #[cfg(any(feature = "stage", feature = "logo"))]
        let no_reservations =
            tree[16..20] == 40u32.to_be_bytes() && tree.get(40..56) == Some(&[0; 16]);
        // Finish all immutable device discovery before borrowing /chosen mutably.
        let devices = describe(tree);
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
        #[cfg(any(feature = "stage", feature = "logo"))]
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
            #[cfg(any(feature = "stage", feature = "logo"))]
            free,
        };
        inspect(inputs, PeripheralAccess(()), ram, devices);
        Ok(())
    }
}
