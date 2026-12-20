//! SDMMC4 routing, Tegra K1 TRM 8.12.91–100 and 18.1.3.24.
use crate::drivers::Registers;

const GMA: usize = 0x900;
const CLK: usize = 0x258;
const CMD: usize = 0x25c;
const DAT0: usize = 0x260;
const PIN_BYTES: usize = 4;
const DATA_LINES: usize = 8;

#[derive(Clone, Copy)]
pub struct Signals {
    pub drive: u32,
    pub clock: u32,
    pub command: u32,
    pub data: [u32; DATA_LINES],
}

impl Signals {
    pub fn read(misc: &impl Registers, mux: &impl Registers) -> Self {
        Self {
            drive: misc.read(GMA),
            clock: mux.read(CLK),
            command: mux.read(CMD),
            data: core::array::from_fn(|i| mux.read(DAT0 + i * PIN_BYTES)),
        }
    }
}
