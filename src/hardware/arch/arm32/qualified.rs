//! The CPU state that a port has qualified for the use of its caches.
use super::cortex_a15::{Actlr, Midr};

/// L2CTLR, Cortex-A15 TRM (ARM DDI 0438I), 4.3.48.
const DATA_LATENCY_MASK: u32 = 0b111;

/// Any difference means another CPU or another way into k0. Nothing is then
/// known about the caches.
pub struct QualifiedEntry {
    /// The exact revision. Errata of any other one have not been reviewed.
    pub midr: Midr,
    /// ACTLR.SMP as the firmware leaves it.
    pub smp: bool,
    /// Lowest documented latency of the L2 data RAM. Non-secure software
    /// cannot repair L2CTLR.
    pub l2_data_cycles: u32,
}

impl QualifiedEntry {
    pub fn matches(&self, midr: Midr, actlr: Actlr, l2ctlr: u32) -> bool {
        // Encodings 0 and 1 both select 2 cycles.
        let cycles = (l2ctlr & DATA_LATENCY_MASK).max(1) + 1;
        midr == self.midr && actlr.smp() == self.smp && cycles >= self.l2_data_cycles
    }
}
