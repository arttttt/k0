pub mod tegra124;

/// One host's exclusive source. The controller never selects a parent or
/// encodes a clock register. Restoration remains retryable on lost writes.
pub trait SdmmcClock {
    fn ready(&self) -> bool;
    fn transfer_hz(&self) -> u32;
    fn enable_transfer(&self) -> bool;
    fn restore(&self) -> bool;
}
