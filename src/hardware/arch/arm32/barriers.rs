//! Ordering primitives of the executing CPU.

pub trait Barriers {
    /// Complete earlier memory accesses and cache maintenance.
    fn data_barrier(&mut self);
    /// Refetch later instructions under the current state.
    fn instruction_barrier(&mut self);
}
