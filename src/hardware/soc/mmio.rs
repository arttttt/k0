//! Physical register access on the privileged ARM32 entry path.
use core::{arch::asm, ptr};
use k0::drivers::Registers;

pub struct Mmio<const BASE: usize, const SIZE: usize> {
    _private: (),
}

impl<const BASE: usize, const SIZE: usize> Mmio<BASE, SIZE> {
    /// Caller owns the peripheral and keeps it accessible throughout use.
    pub(super) unsafe fn take() -> Self {
        Self { _private: () }
    }

    fn address<T>(&self, offset: usize) -> *mut T {
        assert!(offset.is_multiple_of(align_of::<T>()) && offset <= SIZE - size_of::<T>());
        ptr::without_provenance_mut(BASE + offset)
    }

    /// Check once, then keep reading the same register for this borrow.
    #[inline]
    fn reader(&self, offset: usize) -> impl Fn() -> u32 + '_ {
        let reg = self.address::<u32>(offset);
        // SAFETY: take establishes MMIO access for the borrow. address
        // checks bounds and alignment. Each call is one volatile word read.
        move || unsafe { reg.read_volatile() }
    }

    #[inline]
    fn store<T: Copy>(&self, offset: usize, value: T) {
        // SAFETY: only integer stores of the peripheral's legal widths.
        unsafe {
            self.address::<T>(offset).write_volatile(value);
            asm!("dsb sy", options(nostack, preserves_flags));
        }
    }
}

impl<const BASE: usize, const SIZE: usize> Registers for Mmio<BASE, SIZE> {
    fn read(&self, offset: usize) -> u32 {
        self.reader(offset)()
    }

    fn write(&self, offset: usize, value: u32) {
        self.store(offset, value);
    }
}

// Sub-word writes are valid only on these two SDHCI windows. This
// private marker cannot be added by consumers of another MMIO block.
#[cfg(feature = "storage")]
trait HostWindow {}
#[cfg(feature = "storage")]
impl HostWindow for super::tegra124::Sdmmc4 {}
#[cfg(feature = "sd")]
impl HostWindow for super::tegra124::Sdmmc3 {}

#[cfg(feature = "storage")]
impl<const BASE: usize, const SIZE: usize> k0::drivers::mmc::sdhci::Port for Mmio<BASE, SIZE>
where
    Self: HostWindow,
{
    fn read_fifo(&self, offset: usize, block: &mut k0::storage::Block) {
        let next = self.reader(offset);
        // SAFETY: this exclusive, initialized byte buffer permits every u32
        // bit pattern. align_to_mut separates any unaligned prefix and tail.
        if let ([], words, []) = unsafe { block.align_to_mut::<u32>() } {
            for word in words {
                *word = next().to_le();
            }
        } else {
            // Do not issue an unaligned word store with the MMU off.
            for word in block.as_chunks_mut::<{ size_of::<u32>() }>().0 {
                *word = next().to_le_bytes();
            }
        }
    }

    fn write16(&self, offset: usize, value: u16) {
        self.store(offset, value);
    }

    fn write8(&self, offset: usize, value: u8) {
        self.store(offset, value);
    }
}
