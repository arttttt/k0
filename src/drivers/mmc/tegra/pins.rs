//! Electrical state of an eight-line Tegra bus.
const DATA_LINES: usize = 8;

#[derive(Clone, Copy)]
pub struct Signals {
    pub drive: u32,
    pub clock: u32,
    pub command: u32,
    pub data: [u32; DATA_LINES],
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
        // The adapter supplies signals with native function zero.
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
