pub mod tegra124;

/// One host's exclusive source. The controller never selects a parent or
/// encodes a clock register. Restoration remains retryable on lost writes.
pub trait SdmmcClock {
    fn ready(&self) -> bool;
    /// Highest supported input at or below the controller's limit, without I/O.
    fn transfer_hz(&self, ceiling: u32) -> Option<u32>;
    /// Apply exactly the previously selected input, or fail.
    fn enable_transfer(&self, hz: u32) -> bool;
    fn restore(&self) -> bool;
}
