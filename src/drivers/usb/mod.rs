//! Device controller drivers with port-owned DMA memory.
pub mod chipidea;
pub mod tegra124;

/// The supported USB device transports share one bulk endpoint pair.
pub const BULK_OUT: u8 = 0x01;
pub const BULK_IN: u8 = 0x81;
pub const CONTROL_PACKET: usize = 64;
pub const FULL_SPEED_BULK: usize = 64;
pub const MAX_PACKET: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Full,
    High,
}
impl Speed {
    pub const fn packet(self) -> usize {
        match self {
            Self::Full => FULL_SPEED_BULK,
            Self::High => MAX_PACKET,
        }
    }
}
