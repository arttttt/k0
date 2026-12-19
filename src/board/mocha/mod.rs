//! Mocha composes the firmware path with optional diagnostics.
use crate::hardware::Firmware;
use k0::boot::{Error, MemoryMap};

const MEMORY: MemoryMap = MemoryMap {
    ram_start: 0x8000_0000,
    image_limit: 0x8800_0000,
    firmware_start: 0xfd00_0000,
};

pub(crate) fn start(entry: Firmware<'_>) -> Result<(), Error> {
    entry.prepare(MEMORY, |inputs, _access| {
        // External sources are validated only. Keep booting the embedded image.
        let _fields = inputs.probe;
        #[cfg(any(feature = "storage", feature = "display"))]
        if let Some(buffer) = _fields.trace {
            use k0::drivers::Timer;
            use k0::probe::Trace;
            let (mut clocks, timer) = crate::hardware::soc::tegra124::acquire(_access);
            let mut trace = Trace::start(buffer, clocks.snapshot(), timer.now());

            #[cfg(feature = "display")]
            clocks.with_display(&timer, |io, dsi| {
                let display = k0::drivers::display::tegra::Display::new(io, &timer, 1536, 2048);
                k0::probe::display::inspect(display, dsi && _fields.display, &mut trace);
            });

            trace.after_display(timer.now());
            #[cfg(feature = "ext4")]
            let measure = !_fields.display
                && _fields
                    .partition
                    .as_ref()
                    .and_then(|part| part.file.as_ref())
                    .is_some_and(|file| file.stream);
            #[cfg(feature = "storage")]
            clocks.with_sdmmc4(|io, ready| {
                let controller = k0::drivers::mmc::tegra::Controller::new(io, &timer);
                k0::probe::storage::inspect(
                    controller,
                    ready,
                    _fields.sector,
                    _fields.partition,
                    &mut trace,
                );
            });
            #[cfg(feature = "ext4")]
            if measure {
                trace.stack_used(crate::hardware::stack_used());
            }
        }
    })
}
