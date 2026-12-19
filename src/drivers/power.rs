//! Operations on a borrowed supply or reset signal. The provider owns
//! the wiring, readback and bookkeeping for partially completed writes.

pub trait Supply {
    /// Check all prerequisites without changing any output.
    fn ready(&mut self) -> bool;
    /// Return true only after confirming the requested supply is active.
    fn enable(&mut self) -> bool;
    /// Restore the initial state, even after an uncertain enable.
    /// Leave shared or permanently powered sources alone.
    fn release(&mut self) -> bool;
}

pub trait Reset {
    /// None means the level or ownership is uncertain.
    fn asserted(&mut self) -> Option<bool>;
    fn set_asserted(&mut self, asserted: bool) -> bool;
}
