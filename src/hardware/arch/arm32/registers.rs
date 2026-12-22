//! Fields of ARMv7-A control registers. Pure values, no CPU access.
//! Bit positions follow ARM DDI 0406C.d, B1.3.1 and B4.1.130.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheState {
    Disabled,
    Enabled,
}

/// Current Program Status Register.
#[derive(Clone, Copy)]
pub struct Cpsr(pub u32);

impl Cpsr {
    const MODE_MASK: u32 = 0x1f;
    const FIQ: u32 = 0x11;
    const IRQ: u32 = 0x12;
    const SUPERVISOR: u32 = 0x13;
    const ABORT: u32 = 0x17;
    const UNDEFINED: u32 = 0x1b;
    const SYSTEM: u32 = 0x1f;

    /// SCTLR governs its own execution only in these modes. Hyp mode obeys
    /// HSCTLR. Monitor mode can address the bank of the other security state.
    pub fn uses_sctlr(self) -> bool {
        matches!(
            self.0 & Self::MODE_MASK,
            Self::FIQ | Self::IRQ | Self::SUPERVISOR | Self::ABORT | Self::UNDEFINED | Self::SYSTEM
        )
    }
}

/// System Control Register of the current security state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sctlr(pub u32);

impl Sctlr {
    /// M enables address translation.
    pub const MMU: u32 = 1 << 0;
    /// C enables every data and unified cache for data accesses.
    pub const DCACHE: u32 = 1 << 2;
    /// The two enables that a transition changes together.
    pub const ACTIVE: u32 = Self::MMU | Self::DCACHE;
    /// Z enables branch prediction.
    const PREDICTION: u32 = 1 << 11;
    /// I enables every instruction cache visible to this CPU.
    const ICACHE: u32 = 1 << 12;
    /// WXN denies execution of all writable memory.
    const WRITE_NEVER_EXECUTE: u32 = 1 << 19;
    /// EE selects big-endian translation tables.
    const BIG_ENDIAN: u32 = 1 << 25;
    /// TRE replaces the memory types of descriptors by PRRR and NMRR.
    pub const TYPE_REMAP: u32 = 1 << 28;

    pub fn mmu(self) -> bool {
        self.0 & Self::MMU != 0
    }

    /// Whether the MMU and data cache are both on.
    pub fn active(self) -> bool {
        self.0 & Self::ACTIVE == Self::ACTIVE
    }

    /// Whether the MMU and data cache can be turned on from this state. TRE
    /// is not checked, because the transition clears it.
    pub fn permits_activation(self) -> bool {
        self.0 & (Self::ACTIVE | Self::WRITE_NEVER_EXECUTE | Self::BIG_ENDIAN) == 0
    }

    pub fn branch_prediction(self) -> bool {
        self.0 & Self::PREDICTION != 0
    }

    pub fn icache(self) -> CacheState {
        if self.0 & Self::ICACHE == 0 {
            CacheState::Disabled
        } else {
            CacheState::Enabled
        }
    }

    /// Change I alone. Every other field keeps the inherited value.
    pub fn with_icache(self, state: CacheState) -> Self {
        Self(match state {
            CacheState::Disabled => self.0 & !Self::ICACHE,
            CacheState::Enabled => self.0 | Self::ICACHE,
        })
    }
}

/// Translation Table Base Control Register, B4.1.153.
#[derive(Clone, Copy)]
pub struct Ttbcr(pub u32);

impl Ttbcr {
    /// EAE selects the long-descriptor format.
    const LONG_DESCRIPTORS: u32 = 1 << 31;

    pub fn long_descriptors(self) -> bool {
        self.0 & Self::LONG_DESCRIPTORS != 0
    }
}

/// Cache Type Register in the ARMv7 format, B4.1.42.
#[derive(Clone, Copy)]
pub struct CacheType(pub u32);

impl CacheType {
    const WORD: u32 = 4;
    const LOG2_WORDS: u32 = 0xf;
    const DATA_LINE_SHIFT: u32 = 16;
    const GRANULE_SHIFT: u32 = 24;
    /// Assumed if the register gives no write-back granule.
    const LARGEST_GRANULE: u32 = 2048;

    /// Bytes in the smallest line of any data or unified cache.
    pub fn data_line(self) -> u32 {
        Self::WORD << ((self.0 >> Self::DATA_LINE_SHIFT) & Self::LOG2_WORDS)
    }

    /// Bytes of memory that one eviction can overwrite.
    pub fn write_back_granule(self) -> u32 {
        match (self.0 >> Self::GRANULE_SHIFT) & Self::LOG2_WORDS {
            0 => Self::LARGEST_GRANULE,
            words => Self::WORD << words,
        }
    }
}
