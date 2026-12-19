#[path = "../../drivers/display/tegra.rs"]
mod display;
#[path = "../../drivers/mmc/tegra.rs"]
mod sdmmc;
mod probe;

use crate::entry::Firmware;
use k0::boot::{Error, MemoryMap};

const MEMORY: MemoryMap = MemoryMap {
    ram_start: 0x8000_0000,
    image_limit: 0x8800_0000,
    firmware_start: 0xfd00_0000,
};

/// Caller owns the on-chip peripherals until control passes to Linux.
pub(crate) unsafe fn start(entry: Firmware<'_>) -> Result<(), Error> {
    // SAFETY: the entry contract grants exclusive access during inspection.
    entry.prepare(MEMORY, |fields| unsafe { probe::run(fields) })
}
