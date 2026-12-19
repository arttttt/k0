//! Register blocks are constructed only after the board checks clock and power.
use core::{arch::asm, ptr};

pub struct Registers<const BASE: usize, const SIZE: usize> {
    _private: (),
}

impl<const BASE: usize, const SIZE: usize> Registers<BASE, SIZE> {
    /// The caller must own this peripheral and keep its MMIO range accessible
    /// for the entire lifetime of the register block.
    pub unsafe fn take() -> Self {
        Self { _private: () }
    }

    fn address<T>(&self, offset: usize) -> *mut T {
        assert!(offset.is_multiple_of(align_of::<T>()) && offset <= SIZE - size_of::<T>());
        ptr::without_provenance_mut(BASE + offset)
    }

    #[inline]
    pub fn read(&self, offset: usize) -> u32 {
        // SAFETY: take establishes MMIO access; address checks width and alignment.
        unsafe { self.address::<u32>(offset).read_volatile() }
    }

    #[inline]
    fn store<T: Copy>(&self, offset: usize, value: T) {
        // SAFETY: only the integer-width methods below call this function.
        // Each peripheral write must complete before the next operation.
        unsafe {
            self.address::<T>(offset).write_volatile(value);
            asm!("dsb sy", options(nostack, preserves_flags));
        }
    }

    pub fn write(&self, offset: usize, value: u32) {
        self.store(offset, value);
    }

    pub fn write16(&self, offset: usize, value: u16) {
        self.store(offset, value);
    }

    pub fn write8(&self, offset: usize, value: u8) {
        self.store(offset, value);
    }
}

pub type Car = Registers<0x60006000, 0x1000>;
pub type Pmc = Registers<0x7000e400, 0x400>;
pub type Timer = Registers<0x60005010, 4>;
pub type Sdmmc4 = Registers<0x700b0600, 0x200>;
pub type DisplayA = Registers<0x54200000, 0x4000>;

impl Timer {
    pub fn now(&self) -> u32 {
        self.read(0)
    }

    pub fn delay(&self, us: u32) -> bool {
        let start = self.now();
        // Keep a second bound in case the hardware counter stops.
        (0..1_000_000).any(|_| self.now().wrapping_sub(start) >= us)
    }

    pub fn wait(&self, mut ready: impl FnMut() -> bool) -> bool {
        let start = self.now();
        for _ in 0..2_000_000 {
            if ready() {
                return true;
            }
            if self.now().wrapping_sub(start) >= 100_000 {
                break;
            }
        }
        false
    }
}
