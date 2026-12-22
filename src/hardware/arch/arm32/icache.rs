//! Order of instruction cache operations on one ARMv7-A CPU.
//! The sequences follow ARM DDI 0406C.d, B2.2.9. They contain no CPU
//! instructions, so a host model can observe every step.
use super::{barriers::Barriers, registers::CacheState};

/// Each operation completes only after the barriers issued by this module.
pub trait Invalidate: Barriers {
    /// Invalidate all instruction caches to the point of unification.
    fn invalidate_all(&mut self);
    /// Invalidate all branch predictors. ARMv7-A requires this after a change
    /// of instructions. Cortex-A15 does not empty its branch target buffer
    /// here (erratum 784420).
    fn invalidate_branches(&mut self);
}

pub trait Switch {
    fn state(&self) -> CacheState;
    /// Change only the instruction cache enable.
    fn set_state(&mut self, state: CacheState);
}

/// Whether the control register shows the inherited state after a scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Restoration {
    Confirmed,
    Unconfirmed,
}

impl Restoration {
    pub fn new(confirmed: bool) -> Self {
        if confirmed {
            Self::Confirmed
        } else {
            Self::Unconfirmed
        }
    }
}

/// Make code written by this CPU visible to its instruction fetches.
///
/// The bytes must already have reached the point of unification, and no
/// unified cache may still hold older ones. A store that bypasses the data
/// cache does not remove a line that fetches can use (B2.2.3). With the MMU
/// off, prefetching can fill lines from the 4 KiB block of any executed
/// instruction and the block after it (B3.2.3), so they may exist for code
/// that never ran. Cleaning and invalidating the range to the point of
/// coherency establishes both conditions.
pub fn synchronize(cpu: &mut impl Invalidate) {
    cpu.data_barrier();
    cpu.invalidate_all();
    cpu.invalidate_branches();
    cpu.data_barrier();
    cpu.instruction_barrier();
}

/// Run with the instruction cache on, then restore the inherited state.
///
/// Discard inherited instruction lines on entry even if the cache was on.
/// They are unknown after reset. Neither invalidation reaches a unified
/// cache beyond the point of unification. Its lines must match memory on
/// entry, and lines filled by `run` may remain there.
///
/// `run` cannot synchronize code. Bytes it stores for execution must reach
/// the point of unification before it returns and may be executed only
/// after this function returns.
///
/// If the register does not confirm the enable, `run` is returned unused.
/// Otherwise its result comes with the outcome of the restoration.
pub fn with_enabled<C, F, O>(cpu: &mut C, run: F) -> Result<(O, Restoration), F>
where
    C: Invalidate + Switch,
    F: FnOnce() -> O,
{
    let inherited = cpu.state();
    synchronize(cpu);
    if inherited == CacheState::Disabled {
        cpu.set_state(CacheState::Enabled);
        cpu.instruction_barrier();
        if cpu.state() != CacheState::Enabled {
            return Err(run);
        }
    }
    let result = run();
    if inherited == CacheState::Disabled {
        cpu.set_state(CacheState::Disabled);
        cpu.instruction_barrier();
    }
    let restoration = Restoration::new(cpu.state() == inherited);
    synchronize(cpu);
    Ok((result, restoration))
}
