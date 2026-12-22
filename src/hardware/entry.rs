//! Trusted RAM entry. Keep physical pointers out of the boot library.
use core::{ops::Range, slice};
use k0::boot::{Error, Image, MemoryMap};
use k0::config::request::{self, Handoff};
use k0::formats::{fdt, zimage};

#[cfg(any(feature = "logo", feature = "dcache"))]
use super::window::highest_words;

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
    #[cfg(feature = "split")]
    pub(crate) embedded: &'a [u8],
    tree: Range<u32>,
    #[cfg(any(feature = "stage", feature = "logo"))]
    free: Option<Range<u32>>,
    #[cfg(feature = "verify")]
    archive_start: u32,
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

/// Checked words at the end of staging, not taken yet. This value borrows the
/// grant, so the check stays valid. Dropping it leaves the grant unchanged.
#[cfg(any(feature = "logo", feature = "dcache"))]
pub struct Tail<'g, 'a> {
    window: &'g mut Range<u32>,
    start: u32,
    count: usize,
    grant: core::marker::PhantomData<&'a mut [u32]>,
}

#[cfg(any(feature = "logo", feature = "dcache"))]
impl<'a> Tail<'_, 'a> {
    /// Shorten the grant. Every subsequent loan follows it, including archive
    /// and fallback reads. Up to Linux the space is not returned.
    fn take(self) -> &'a mut [core::mem::MaybeUninit<u32>] {
        self.window.end = self.start;
        // SAFETY: prepare excluded every live input. `highest_words` keeps
        // the range inside the grant and aligned to words. The range has been
        // removed from the grant before creating its only slice.
        unsafe { slice::from_raw_parts_mut(self.start as *mut _, self.count) }
    }

    /// What the grant keeps after the words are taken. It can be empty.
    #[cfg(feature = "dcache")]
    pub fn remaining(&self) -> Range<u32> {
        self.window.start..self.start
    }

    #[cfg(feature = "dcache")]
    pub fn take_zeroed(self) -> &'a mut [u32] {
        let words = self.take();
        words.fill(core::mem::MaybeUninit::new(0));
        // SAFETY: every word was just written.
        unsafe { words.assume_init_mut() }
    }
}

#[cfg(any(feature = "logo", feature = "dcache"))]
impl<'a> EntryMemory<'a> {
    /// Find the highest aligned words of staging without taking them.
    pub fn tail(&mut self, count: usize, alignment: u32) -> Option<Tail<'_, 'a>> {
        let window = self.free.as_mut()?;
        let start = highest_words(window, count, alignment)?;
        Some(Tail {
            window,
            start,
            count,
            grant: core::marker::PhantomData,
        })
    }
}

#[cfg(feature = "dcache")]
impl<'a> EntryMemory<'a> {
    /// k0 itself with its private stack, without the embedded kernel.
    pub fn program(&self) -> Range<u32> {
        self.image.start..self.embedded.as_ptr().addr() as u32
    }
}

#[cfg(feature = "logo")]
impl<'a> EntryMemory<'a> {
    /// Carve a frame out of the high end of staging.
    pub fn scanout_words(&mut self, count: u32, fill: u32) -> Option<&'a mut [u32]> {
        let end = self.free.as_ref()?.end;
        let frame = self.tail(count as usize, 256)?;
        // A frame ends exactly at the end of staging.
        if end - frame.start != count * size_of::<u32>() as u32 {
            return None;
        }
        super::arch::fill_words(frame.take(), fill)
    }
}

#[cfg(feature = "stage")]
impl<'a> EntryMemory<'a> {
    /// Firmware reservations or an overlap can exclude the entire window.
    #[cfg(feature = "split")]
    pub fn staging_available(&self) -> bool {
        self.free.is_some()
    }

    /// Reuse staging only once the previous borrow and all its slices ended.
    #[cfg(feature = "verify")]
    pub fn lend(&mut self) -> EntryMemory<'_> {
        EntryMemory {
            image: self.image,
            #[cfg(feature = "split")]
            embedded: self.embedded,
            tree: self.tree.clone(),
            free: self.free.clone(),
            archive_start: self.archive_start,
        }
    }

    /// Split the grant before opening an archive. The upper half is
    /// permanently removed from the remaining section allocator.
    #[cfg(feature = "verify")]
    pub fn archive(&mut self, size: u32) -> Option<&'a mut [u8]> {
        let window = self.free.as_mut()?;
        let start = self.archive_start;
        if start < window.start || start > window.end {
            return None;
        }
        if size == 0 || size > window.end - start {
            return None;
        }
        window.end = start;
        // SAFETY: this subrange was removed from the exclusive grant.
        Some(unsafe { initialized(start, size) })
    }

    /// Consume the sealed staging grant and return only the output field.
    /// No earlier section borrow can survive sealing.
    #[cfg(feature = "app-profile")]
    pub fn into_output(self, range: Range<u32>) -> Option<&'a mut [u8]> {
        let window = self.free?;
        if range.is_empty() || range.start < window.start || range.end > window.end {
            return None;
        }
        // SAFETY: the unique grant owns this bounded subrange. No further
        // access to the rest of the grant is possible through this object.
        Some(unsafe { initialized(range.start, range.end - range.start) })
    }

    /// Zero the exact destinations before returning a rejected lease.
    /// The same exclusive grant and bounds checks apply as on first use.
    #[cfg(feature = "verify")]
    pub fn reclaim(&mut self, regions: &k0::boot::placement::Placement) {
        let sizes =
            [&regions.kernel, &regions.ramdisk, &regions.tree].map(|range| range.end - range.start);
        // The outstanding lease prevents changes to this grant. A broken
        // invariant here must stop the entry before any further use of RAM.
        assert!(self.lend().reserve(regions.clone(), sizes).is_some());
    }

    /// Initialize all granted bytes to zero, including any edit allowance.
    /// The caller can request smaller slices but cannot enlarge the grant.
    pub fn reserve(
        self,
        plan: k0::boot::placement::Placement,
        sizes: [u32; 3],
    ) -> Option<k0::boot::buffers::Buffers<'a>> {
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
        Some(k0::boot::buffers::Buffers { starts, parts })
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
    memory: MemoryMap,
    reserved: &'a [Range<u32>],
}

impl<'a> Firmware<'a> {
    /// # Safety
    /// The caller enters once with a loaded image, a writable firmware tree
    /// covering its declared length and exclusive peripheral access until handoff.
    /// Outside the live inputs the supplied staging window must be
    /// exclusively owned, writable RAM, smaller than isize::MAX.
    ///
    /// With the `icache` feature the firmware has also left no modified cache
    /// line that is older than memory. Clean lines may be stale. No cache
    /// beyond the CPU's own is on and no hypervisor traps CP15. The 4 KiB
    /// after the image tolerate speculative reads. From the entry on, neither
    /// the AVP nor any DMA master writes to the image or to staging.
    pub(super) unsafe fn new(
        image: &'a Image,
        kernel: u32,
        dtb: u32,
        memory: MemoryMap,
        reserved: &'a [Range<u32>],
    ) -> Self {
        Self {
            image,
            kernel,
            dtb,
            memory,
            reserved,
        }
    }

    pub fn prepare<D, O>(
        self,
        describe: impl FnOnce(&[u8]) -> D,
        run: impl FnOnce(Handoff<'_>, PeripheralAccess, EntryMemory<'_>, D) -> Result<O, Error>,
    ) -> Result<O, Error> {
        let (size, room) = self
            .memory
            .check(self.image, self.kernel, self.dtb, self.reserved)?;
        // SAFETY: the checked payload follows the live stack in the loaded image.
        let payload = unsafe { slice::from_raw_parts(self.kernel as *const u8, size) };
        if !zimage::valid(payload) {
            return Err(Error::Kernel);
        }
        // SAFETY: the map checks the prefix against RAM and the entire image.
        let prefix = unsafe { slice::from_raw_parts(self.dtb as *const u8, 8) };
        let len = fdt::tree_size(prefix, room)?;
        // SAFETY: new guarantees exclusive access. The prefix borrow has ended.
        let tree = unsafe { slice::from_raw_parts_mut(self.dtb as *mut u8, len) };
        // This entry contract currently supports an empty FDT reservation
        // map only. A new firmware reservation must be reviewed by the port.
        #[cfg(any(feature = "stage", feature = "logo"))]
        let no_reservations = fdt::empty_reservations(tree);
        // Finish all immutable device discovery before borrowing /chosen mutably.
        let devices = describe(tree);
        let mut inputs = request::parse(tree)?;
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
                && live.iter().all(|r| {
                    r.end <= self.memory.staging.start || r.start >= self.memory.staging.end
                }))
            .then_some(self.memory.staging.clone())
        });
        let ram = EntryMemory {
            image: self.image,
            #[cfg(feature = "split")]
            embedded: payload,
            tree,
            #[cfg(any(feature = "stage", feature = "logo"))]
            free,
            #[cfg(feature = "verify")]
            archive_start: self.memory.staging.start.midpoint(self.memory.staging.end),
        };
        run(inputs, PeripheralAccess(()), ram, devices)
    }
}
