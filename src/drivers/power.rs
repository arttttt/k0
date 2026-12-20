//! Borrowed power resources. Providers own readback and partial writes.
use super::Timer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    Owned,
    /// Another owner guarantees a stable input for the whole session.
    Shared,
}

pub trait Supply<E> {
    /// Read all prerequisites without changing any output.
    fn state(&mut self) -> Result<State, E>;
    /// Confirm the output and wait for the provider's rise time here.
    /// The consumer starts its inter-supply delay only after success.
    fn enable(&mut self, timer: &impl Timer) -> Result<(), E>;
    /// Restore the initial state, even after an uncertain enable.
    /// Keep shared sources on. Retrying after a partial release is valid.
    /// For an owned supply wait for discharge, including after a retry
    /// that already finds the latch low. Only then can another rail fall.
    fn release(&mut self, timer: &impl Timer) -> Result<(), E>;
}

pub trait Reset<E> {
    fn asserted(&mut self) -> Result<bool, E>;
    fn set_asserted(&mut self, asserted: bool) -> Result<(), E>;
}
