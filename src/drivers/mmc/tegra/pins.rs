//! SDMMC4 routing, Tegra K1 TRM 8.12.91–100.
use crate::drivers::Registers;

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
    pub fn read(drive: u32, mux: &impl Registers) -> Self {
        Self {
            drive,
            clock: mux.read(CLK),
            command: mux.read(CMD),
            data: core::array::from_fn(|i| mux.read(DAT0 + i * PIN_BYTES)),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Bias {
    None,
    PullDown,
    PullUp,
}

impl Bias {
    fn matches(self, pin: u32) -> bool {
        const FUNCTION: u32 = 3;
        const PULL: u32 = 3 << 2;
        const TRISTATE: u32 = 1 << 4;
        const INPUT: u32 = 1 << 5;
        const IO_RESET: u32 = 1 << 8;
        let selection = match self {
            Self::None => 0,
            Self::PullDown => 1 << 2,
            Self::PullUp => 2 << 2,
        };
        // Function zero routes each of these pins to SDMMC4.
        pin & (FUNCTION | PULL | TRISTATE | INPUT | IO_RESET) == INPUT | selection
    }
}

impl Signals {
    pub fn matches(self, clock: Bias, command: Bias) -> bool {
        clock.matches(self.clock)
            && command.matches(self.command)
            && self.data.into_iter().all(|pin| Bias::PullUp.matches(pin))
    }
}
