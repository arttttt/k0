//! Data and unified cache maintenance by address, to the point of coherency.
//! The rules follow ARM DDI 0406C.d, B2.2.7 and B2.2.9.
//!
//! Every operation cleans and invalidates. An invalidation alone would drop
//! a neighbour's modified bytes in a shared line. A clean alone can corrupt
//! memory on Cortex-A15 (errata 827671 and 777774).
use super::{barriers::Barriers, registers::CacheType, span::Span};

pub trait LineMaintenance: Barriers {
    fn cache_type(&self) -> CacheType;
    /// Write a modified line back and drop it.
    fn clean_invalidate_line(&mut self, address: u32);
}

/// The range shares a write-back granule with other data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedGranule;

/// A buffer that a device may write. It must come back through
/// [`take_from_device`] before this CPU reads it.
#[must_use]
pub struct DeviceBuffer(Span);

/// Write modified lines back and drop them. A device can then read what this
/// CPU stored.
pub fn clean_invalidate(cpu: &mut impl LineMaintenance, span: Span) {
    // Stores to non-cacheable memory are otherwise unordered with a clean.
    cpu.data_barrier();
    for address in span.blocks(cpu.cache_type().data_line()) {
        cpu.clean_invalidate_line(address);
    }
    cpu.data_barrier();
}

/// Pass a buffer to a device that writes it. No eviction can then overwrite
/// device data. A shared granule would allow one for a neighbour.
pub fn give_to_device(
    cpu: &mut impl LineMaintenance,
    span: Span,
) -> Result<DeviceBuffer, SharedGranule> {
    if !span.fills(cpu.cache_type().write_back_granule()) {
        return Err(SharedGranule);
    }
    clean_invalidate(cpu, span);
    Ok(DeviceBuffer(span))
}

/// Take a buffer back after the transfer. Speculation may have filled lines
/// with old bytes. They are clean, so nothing is written over device data.
pub fn take_from_device(cpu: &mut impl LineMaintenance, buffer: DeviceBuffer) {
    clean_invalidate(cpu, buffer.0);
}
