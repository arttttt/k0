//! RAM banks of a Mocha, calculated from the window of the memory controller.
use k0::boot::banks::{Bank, Banks, Geometry};

/// EBT V9.2.4.0 builds the command line in a buffer of this size.
pub const COMMAND_LINE_BYTES: usize = 1024;

/// The tablet exists with 2 and 3 GiB.
pub const WINDOWS_MIB: [u32; 2] = [2048, 3072];

/// The start of every window that `Aperture::size_mib` accepts.
const START_MIB: u32 = 2048;
/// The first address that needs more than 32 bits.
const BOUNDARY_MIB: u32 = 4096;
/// EBT keeps 0xfd600000 to 4 GiB for itself and the secure firmware.
const RESERVED_MIB: u32 = 42;

/// The banks that the firmware must report for a window of this size. None if
/// no Mocha has it.
pub fn layout(size_mib: u32) -> Option<Banks> {
    if !WINDOWS_MIB.contains(&size_mib) {
        return None;
    }
    let geometry = Geometry {
        window: Bank {
            size_mib,
            start_mib: START_MIB,
        },
        boundary_mib: BOUNDARY_MIB,
        reserved_mib: RESERVED_MIB,
    };
    geometry.banks()
}
