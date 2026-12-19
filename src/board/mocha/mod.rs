//! Mocha composes the firmware path with optional diagnostics.
use crate::entry::Firmware;
use k0::boot::{Error, MemoryMap};

const MEMORY: MemoryMap = MemoryMap {
    ram_start: 0x8000_0000,
    image_limit: 0x8800_0000,
    firmware_start: 0xfd00_0000,
};

/// Caller owns the on-chip peripherals until control passes to Linux.
pub(crate) unsafe fn start(entry: Firmware<'_>) -> Result<(), Error> {
    entry.prepare(MEMORY, |_fields| {
        #[cfg(any(feature = "storage", feature = "display"))]
        if let Some(buffer) = _fields.trace {
            use k0::drivers::Timer;
            use k0::probe::Trace;
            // SAFETY: single entry from firmware, after input validation.
            let (mut clocks, timer) = unsafe { crate::soc::tegra124::acquire() };
            let mut trace = Trace(buffer);
            trace.record_many(0, clocks.snapshot());
            trace.record(6, timer.now());

            #[cfg(feature = "display")]
            clocks.with_display(&timer, |io, dsi| {
                let display = k0::drivers::display::tegra::Display::new(io, &timer, 1536, 2048);
                k0::probe::display::inspect(display, dsi && _fields.display, &mut trace);
            });

            trace.record(20, timer.now());
            #[cfg(feature = "storage")]
            clocks.with_sdmmc4(|io, ready| {
                let controller = k0::drivers::mmc::tegra::Controller::new(io, &timer);
                let requested = _fields.sector.is_some() || _fields.partition.is_some();
                k0::probe::storage::inspect(controller, ready, _fields.sector, _fields.partition, &mut trace);
                if ready && requested {
                    trace.record(28, timer.now());
                }
            });
        }
    })
}
