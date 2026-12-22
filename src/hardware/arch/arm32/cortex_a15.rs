//! Admission rules of one processor. ARMv7-A leaves ACTLR to each design.
//! Values follow the Cortex-A15 TRM, ARM DDI 0438I, 4.3.1, 4.3.28 and 4.3.31.
//! Errata are listed in ARM-EPM-028090 (r2) and ARM-EPM-045620 (r4). No
//! notice for r3 was available, so its full list is unknown.
use super::registers::{CacheState, Sctlr};

/// Main ID Register.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Midr(pub u32);

impl Midr {
    /// Implementer and primary part number.
    const PART_MASK: u32 = 0xff00_fff0;
    const CORTEX_A15: u32 = 0x4100_c0f0;
    const VARIANT_SHIFT: u32 = 20;
    const VARIANT_MASK: u32 = 0xf;

    /// ACTLR, NSACR and L2CTLR have the meaning used here only on this part.
    pub fn is_cortex_a15(self) -> bool {
        self.0 & Self::PART_MASK == Self::CORTEX_A15
    }

    fn variant(self) -> u32 {
        (self.0 >> Self::VARIANT_SHIFT) & Self::VARIANT_MASK
    }
}

/// Auxiliary Control Register.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Actlr(pub u32);

impl Actlr {
    const SMP: u32 = 1 << 6;

    pub fn smp(self) -> bool {
        self.0 & Self::SMP != 0
    }

    pub fn with_smp(self) -> Self {
        Self(self.0 | Self::SMP)
    }
}

/// Non-Secure Access Control Register. Non-secure PL1 can only read it.
#[derive(Clone, Copy)]
pub struct Nsacr(pub u32);

impl Nsacr {
    /// NS_SMP lets Non-secure writes change ACTLR.SMP and no other bit.
    const SMP_WRITABLE: u32 = 1 << 18;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Refused,
    /// Maintenance is allowed now.
    Ready,
    /// Maintenance is allowed once ACTLR.SMP is set, which is possible here.
    NeedsSmp,
}

/// Whether this CPU may maintain and enable its caches.
///
/// - ACTLR.SMP must be set before enabling a cache or the MMU and before
///   any cache or TLB maintenance.
/// - It may be set only at boot, before the MMU or a cache is on. Clearing it
///   belongs to a power-down sequence, so there is no way back.
/// - On r2 a write to it can have no effect although it reads back (erratum
///   799270). The notice excludes r3. Other variants are refused.
/// - Branch prediction with the MMU off can use targets from the time it was
///   on and fetch from any address (erratum 784420). Only a write to ACTLR
///   makes these targets removable, so refuse this state.
pub fn admit(midr: Midr, actlr: Actlr, nsacr: Nsacr, sctlr: Sctlr) -> Admission {
    const VARIANT_WITH_RELIABLE_SMP: u32 = 3;
    if !midr.is_cortex_a15() || (!sctlr.mmu() && sctlr.branch_prediction()) {
        Admission::Refused
    } else if actlr.smp() {
        Admission::Ready
    } else if midr.variant() == VARIANT_WITH_RELIABLE_SMP
        && nsacr.0 & Nsacr::SMP_WRITABLE != 0
        && sctlr.inactive()
        && sctlr.icache() == CacheState::Disabled
    {
        Admission::NeedsSmp
    } else {
        Admission::Refused
    }
}
