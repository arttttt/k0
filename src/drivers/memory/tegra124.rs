//! MC_EMEM_CFG_0, Tegra K1 TRM 16.7.1.12.

/// Offset from the base of the memory controller.
pub const EMEM_CFG: usize = 0x050;

/// The external memory window as read from the register. The value comes from
/// the BCT. nvtboot applies the BCT settings again after it identifies the RAM.
/// The register does not measure the installed DRAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aperture(pub u32);

impl Aperture {
    /// The other bits must be zero. Bit 31 moves the base from 2 GiB to zero
    /// and bits 30:14 are reserved.
    const SIZE_MIB: u32 = 0x3fff;

    /// A blocked register of this controller reads as all ones.
    pub fn readable(self) -> bool {
        self.0 != u32::MAX
    }

    /// The size of a window that starts at 2 GiB.
    pub fn size_mib(self) -> Option<u32> {
        (self.0 != 0 && self.0 & !Self::SIZE_MIB == 0).then_some(self.0)
    }
}
