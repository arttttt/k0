//! Executable specification for automatic boot trials. No device I/O.
#![forbid(unsafe_code)]

type Digest = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    epoch: u64,
    working: Digest,
    trial: Digest,
    limit: u8,
}

const PLAN: Plan = Plan {
    epoch: 7,
    working: [1; 32],
    trial: [2; 32],
    limit: 2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    plan: Plan,
    spent: u8,
    confirmed: bool,
}

// Each cell represents an independently durable record after decoding
// and integrity checks. None represents an unreadable or torn copy.
#[derive(Clone, Copy)]
struct Store([Option<Record>; 2]);

#[derive(Clone, Copy, Debug)]
enum Fault {
    Before,
    TornFirst,
    Between,
    TornSecond,
    AfterFlush,
    None,
}

const CUTS: [Fault; 6] = [
    Fault::Before,
    Fault::TornFirst,
    Fault::Between,
    Fault::TornSecond,
    Fault::AfterFlush,
    Fault::None,
];

impl Store {
    fn installed() -> Self {
        let ready = Record {
            plan: PLAN,
            spent: 0,
            confirmed: false,
        };
        Self([Some(ready); 2])
    }

    fn load(&self, plan: Plan) -> Option<Record> {
        let [Some(a), Some(b)] = self.0 else {
            return None;
        };
        (a == b
            && a.plan == plan
            && plan.working != plan.trial
            && a.spent <= plan.limit
            && (!a.confirmed || a.spent > 0))
            .then_some(a)
    }

    fn commit(&mut self, next: Record, fault: Fault) -> bool {
        match fault {
            Fault::Before => return false,
            Fault::TornFirst => self.0[0] = None,
            Fault::Between => self.0[0] = Some(next),
            Fault::TornSecond => self.0 = [Some(next), None],
            Fault::AfterFlush | Fault::None => self.0 = [Some(next); 2],
        }
        !matches!(fault, Fault::AfterFlush) && self.load(next.plan) == Some(next)
    }
}

#[derive(Clone, Copy, Debug)]
enum Watchdog {
    Unavailable,
    ArmFailed,
    Armed,
}

#[derive(Debug, PartialEq, Eq)]
enum Boot {
    Working,
    Trial(Record),
    Confirmed,
    Reset,
}

fn automatic(store: &mut Store, plan: Plan, watchdog: Watchdog, fault: Fault) -> Boot {
    let Some(mut record) = store.load(plan) else {
        return Boot::Working;
    };
    if record.confirmed {
        return Boot::Confirmed;
    }
    if record.spent == plan.limit || matches!(watchdog, Watchdog::Unavailable) {
        return Boot::Working;
    }
    // The candidate has passed verification. Charge it before arming.
    record.spent += 1;
    if !store.commit(record, fault) {
        return Boot::Reset;
    }
    match watchdog {
        Watchdog::Armed => Boot::Trial(record),
        _ => Boot::Reset,
    }
}

// Time is relative to the single trial handoff. A live feeder must
// honor the same deadline as the health service.
const DEADLINE: u32 = 10;

fn service_watchdog(elapsed: u32, feeder_alive: bool) -> bool {
    feeder_alive && elapsed < DEADLINE
}

fn confirm(
    store: &mut Store,
    ticket: Record,
    running: Digest,
    healthy: bool,
    elapsed: u32,
    fault: Fault,
) -> bool {
    if !healthy
        || elapsed >= DEADLINE
        || ticket.confirmed
        || ticket.spent == 0
        || ticket.plan.trial != running
        || store.load(PLAN) != Some(ticket)
    {
        return false;
    }
    store.commit(
        Record {
            confirmed: true,
            ..ticket
        },
        fault,
    )
}

fn report(store: &mut Store, ticket: Record, running: Digest, healthy: bool) -> bool {
    confirm(store, ticket, running, healthy, 1, Fault::None)
}

fn choose(store: &mut Store, manual_working: bool) -> Boot {
    if manual_working {
        return Boot::Working;
    }
    automatic(store, PLAN, Watchdog::Armed, Fault::None)
}

fn boot(store: &mut Store) -> Boot {
    choose(store, false)
}

fn trial(store: &mut Store) -> Record {
    let Boot::Trial(ticket) = boot(store) else {
        panic!("trial was not launched");
    };
    ticket
}

#[test]
fn reset_or_watchdog_expiry_never_refunds_an_unconfirmed_boot() {
    let mut store = Store::installed();
    for attempt in 1..=PLAN.limit {
        assert_eq!(trial(&mut store).spent, attempt);
        // Power-on, software reset and watchdog expiry all discard RAM.
    }
    for _ in 0..3 {
        assert_eq!(boot(&mut store), Boot::Working);
    }
}

#[test]
fn a_watchdog_is_required_before_entry() {
    let mut store = Store::installed();
    for (wd, decision, spent) in [
        (Watchdog::Unavailable, Boot::Working, 0),
        (Watchdog::ArmFailed, Boot::Reset, 1),
        (Watchdog::ArmFailed, Boot::Reset, 2),
    ] {
        assert_eq!(automatic(&mut store, PLAN, wd, Fault::None), decision);
        assert_eq!(store.load(PLAN).unwrap().spent, spent);
    }
    assert_eq!(boot(&mut store), Boot::Working);
}

#[test]
fn only_the_current_healthy_trial_can_be_promoted_once() {
    let mut store = Store::installed();
    let old = trial(&mut store);
    let current = trial(&mut store);
    for (ticket, running, healthy) in [
        (old, PLAN.trial, true),
        (current, PLAN.working, true),
        (current, PLAN.trial, false),
    ] {
        assert!(!report(&mut store, ticket, running, healthy));
        assert_eq!(store.load(PLAN), Some(current));
    }
    assert!(report(&mut store, current, PLAN.trial, true));
    assert!(!report(&mut store, current, PLAN.trial, true));
    assert_eq!(boot(&mut store), Boot::Confirmed);
}

#[test]
fn a_live_feeder_cannot_mask_a_hung_health_service() {
    let mut store = Store::installed();
    let pending = trial(&mut store);
    assert!(!service_watchdog(0, false));
    assert!(service_watchdog(DEADLINE - 1, true));
    assert!(!service_watchdog(DEADLINE, true));
    assert!(!confirm(
        &mut store,
        pending,
        PLAN.trial,
        true,
        DEADLINE,
        Fault::None
    ));
    assert_eq!(trial(&mut store).spent, 2);
    assert_eq!(boot(&mut store), Boot::Working);
}

#[test]
fn manual_working_bypasses_pending_and_confirmed_state() {
    let mut store = Store::installed();
    let pending = trial(&mut store);
    assert_eq!(choose(&mut store, true), Boot::Working);
    assert_eq!(store.load(PLAN), Some(pending));
    let current = trial(&mut store);
    assert!(report(&mut store, current, PLAN.trial, true));
    assert_eq!(choose(&mut store, true), Boot::Working);
    assert_eq!(boot(&mut store), Boot::Confirmed);
}

#[test]
fn a_cut_during_debit_cannot_grant_an_extra_entry() {
    for fault in CUTS {
        let mut store = Store::installed();
        trial(&mut store);
        let decision = automatic(&mut store, PLAN, Watchdog::Armed, fault);
        assert_eq!(
            matches!(decision, Boot::Trial(_)),
            matches!(fault, Fault::None)
        );
        // Only a cut before either copy changed can leave the last try.
        let retry = boot(&mut store);
        assert_eq!(
            matches!(retry, Boot::Trial(_)),
            matches!(fault, Fault::Before)
        );
        assert_eq!(boot(&mut store), Boot::Working);
    }
}

#[test]
fn a_cut_during_confirmation_requires_both_durable_copies() {
    for fault in CUTS {
        let mut store = Store::installed();
        trial(&mut store);
        let last = trial(&mut store);
        confirm(&mut store, last, PLAN.trial, true, 1, fault);
        let expected = match fault {
            Fault::AfterFlush | Fault::None => Boot::Confirmed,
            _ => Boot::Working,
        };
        assert_eq!(boot(&mut store), expected);
    }
}

#[test]
fn stale_or_unreadable_state_does_not_restart_the_budget() {
    let mut store = Store::installed();
    let first = trial(&mut store);
    let last = trial(&mut store);
    for copy in 0..2 {
        for damage in [None, Some(first)] {
            let mut damaged = store;
            damaged.0[copy] = damage;
            assert_eq!(boot(&mut damaged), Boot::Working);
        }
    }
    for new in [
        Plan { epoch: 8, ..PLAN },
        Plan {
            trial: [3; 32],
            ..PLAN
        },
        Plan {
            working: [3; 32],
            ..PLAN
        },
    ] {
        assert_eq!(
            automatic(&mut store, new, Watchdog::Armed, Fault::None),
            Boot::Working
        );
        assert_eq!(store.load(PLAN), Some(last));
    }
}

#[test]
fn no_sequence_of_interrupted_writes_can_extend_the_trial() {
    fn explore(store: Store, entries: u8, resets: u8) {
        if resets == 0 {
            return;
        }
        for cut in CUTS {
            let mut next = store;
            match automatic(&mut next, PLAN, Watchdog::Armed, cut) {
                Boot::Trial(record) => {
                    assert_eq!(next.load(PLAN), Some(record));
                    assert!(entries < PLAN.limit);
                    explore(next, entries + 1, resets - 1);
                }
                Boot::Reset => explore(next, entries, resets - 1),
                Boot::Working => assert_eq!(boot(&mut next), Boot::Working),
                Boot::Confirmed => panic!("promotion without Linux confirmation"),
            }
        }
    }
    explore(Store::installed(), 0, 8);
}

#[test]
fn matching_copies_alone_do_not_authorize_a_trial() {
    let ready = Store::installed().load(PLAN).unwrap();
    let mut invalid = Store([None; 2]);
    assert_eq!(boot(&mut invalid), Boot::Working);
    for record in [
        Record {
            spent: PLAN.limit + 1,
            ..ready
        },
        Record {
            confirmed: true,
            ..ready
        },
    ] {
        let mut store = Store([Some(record); 2]);
        assert_eq!(boot(&mut store), Boot::Working);
        assert_eq!(store.0, [Some(record); 2]);
    }
}
