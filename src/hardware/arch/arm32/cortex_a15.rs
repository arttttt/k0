//! Admission rules of one processor. ARMv7-A leaves ACTLR to each design.
//! Values follow the Cortex-A15 TRM, ARM DDI 0438I, 4.3.1 and 4.3.28.
//! Errata are listed in ARM-EPM-028090 (r2) and ARM-EPM-045620 (r4). No
//! notice for r3 was available, so its status is unknown.
use super::registers::Sctlr;

/// Main ID Register.
#[derive(Clone, Copy)]
pub struct Midr(pub u32);

/// Auxiliary Control Register.
#[derive(Clone, Copy)]
pub struct Actlr(pub u32);

/// Implementer and primary part number. Variant, architecture and revision
/// are ignored.
const PART_MASK: u32 = 0xff00_fff0;
const CORTEX_A15: u32 = 0x4100_c0f0;
const SMP: u32 = 1 << 6;

/// Whether cache maintenance is allowed in the present CPU state.
///
/// - ACTLR.SMP must be set before enabling a cache or the MMU and before
///   any cache or TLB maintenance.
/// - Branch prediction with the MMU off can use targets from the time it was
///   on and fetch from any address (erratum 784420). Only a write to ACTLR
///   makes these targets removable, so refuse this state.
/// - Refuse every other processor. Its requirements have not been checked.
pub fn permits_maintenance(midr: Midr, actlr: Actlr, sctlr: Sctlr) -> bool {
    midr.0 & PART_MASK == CORTEX_A15
        && actlr.0 & SMP != 0
        && (sctlr.mmu() || !sctlr.branch_prediction())
}
