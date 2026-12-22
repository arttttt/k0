//! Order of instruction cache operations.
use crate::{
    barriers::Barriers,
    icache::{self, Invalidate, Restoration, Switch},
    registers::CacheState::{self, Disabled, Enabled},
};
use Step::{DataBarrier, InstructionBarrier, InvalidateBranches, InvalidateCode, Run, Set};
use core::cell::RefCell;

const RESULT: u32 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    DataBarrier,
    InvalidateCode,
    InvalidateBranches,
    InstructionBarrier,
    Set(CacheState),
    Run,
}

const SYNCHRONIZE: [Step; 5] = [
    DataBarrier,
    InvalidateCode,
    InvalidateBranches,
    DataBarrier,
    InstructionBarrier,
];

struct Cpu<'a> {
    state: CacheState,
    /// A write of this value has no effect.
    ignored: Option<CacheState>,
    steps: &'a RefCell<Vec<Step>>,
}

impl Barriers for Cpu<'_> {
    fn data_barrier(&mut self) {
        self.steps.borrow_mut().push(DataBarrier);
    }
    fn instruction_barrier(&mut self) {
        self.steps.borrow_mut().push(InstructionBarrier);
    }
}

impl Invalidate for Cpu<'_> {
    fn invalidate_all(&mut self) {
        self.steps.borrow_mut().push(InvalidateCode);
    }
    fn invalidate_branches(&mut self) {
        self.steps.borrow_mut().push(InvalidateBranches);
    }
}

impl Switch for Cpu<'_> {
    fn state(&self) -> CacheState {
        self.state
    }
    fn set_state(&mut self, state: CacheState) {
        self.steps.borrow_mut().push(Set(state));
        if self.ignored != Some(state) {
            self.state = state;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Finished(u32, Restoration),
    /// The result of the returned work, run without the cache.
    Returned(u32),
}

fn observe(inherited: CacheState, ignored: Option<CacheState>) -> (Outcome, CacheState, Vec<Step>) {
    let steps = RefCell::new(Vec::new());
    let mut cpu = Cpu {
        state: inherited,
        ignored,
        steps: &steps,
    };
    let run = || {
        steps.borrow_mut().push(Run);
        RESULT
    };
    let outcome = match icache::with_enabled(&mut cpu, run) {
        Ok((result, restoration)) => Outcome::Finished(result, restoration),
        Err(work) => {
            assert!(!steps.borrow().contains(&Run));
            Outcome::Returned(work())
        }
    };
    (outcome, cpu.state, steps.take())
}

fn switched_scope() -> Vec<Step> {
    [
        &SYNCHRONIZE[..],
        &[Set(Enabled), InstructionBarrier, Run],
        &[Set(Disabled), InstructionBarrier],
        &SYNCHRONIZE,
    ]
    .concat()
}

#[test]
fn a_disabled_cache_is_emptied_before_use_and_after_restoration() {
    assert_eq!(
        observe(Disabled, None),
        (
            Outcome::Finished(RESULT, Restoration::Confirmed),
            Disabled,
            switched_scope()
        )
    );
}

#[test]
fn an_inherited_enable_is_kept_but_its_lines_are_not() {
    let steps = [&SYNCHRONIZE[..], &[Run], &SYNCHRONIZE].concat();
    assert_eq!(
        observe(Enabled, None),
        (
            Outcome::Finished(RESULT, Restoration::Confirmed),
            Enabled,
            steps
        )
    );
}

#[test]
fn work_is_returned_unused_when_the_enable_is_ignored() {
    let steps = [
        &SYNCHRONIZE[..],
        &[Set(Enabled), InstructionBarrier],
        &[Run],
    ]
    .concat();
    assert_eq!(
        observe(Disabled, Some(Enabled)),
        (Outcome::Returned(RESULT), Disabled, steps)
    );
}

#[test]
fn a_failed_restoration_keeps_the_result_and_still_discards_lines() {
    assert_eq!(
        observe(Disabled, Some(Disabled)),
        (
            Outcome::Finished(RESULT, Restoration::Unconfirmed),
            Enabled,
            switched_scope()
        )
    );
}
