//! A second PHY with automatic tuning and a one-to-one DDR input clock.
use super::super::phy::{DATA_CRC, EXECUTE, SAMPLED};
use super::*;
use crate::drivers::{WAIT_WINDOW_MS, WAIT_WINDOW_US};
use emmc::{Rejection, Setting, Timing, Width};

const RATE: u32 = 40_000_000;
const LIMIT: u32 = 3;

struct Automatic {
    bank: Bank,
    commands: Cell<u32>,
    complete: bool,
    corrupt: bool,
    hold_data: bool,
    rejection: Option<Rejection>,
    irq_reads: Cell<u32>,
    ready_after: Option<u32>,
}

impl Automatic {
    fn new() -> Self {
        Self {
            bank: Bank {
                words: core::array::from_fn(|_| Cell::new(0)),
                unstable: false,
                stuck: false,
            },
            commands: Cell::new(0),
            complete: true,
            corrupt: false,
            hold_data: false,
            rejection: None,
            irq_reads: Cell::new(0),
            ready_after: None,
        }
    }

    fn session<'a>(&'a self, status: &'a mut Status) -> Session<'a, Self, Clock> {
        self.write(CLOCK, INTERNAL_STABLE);
        Session {
            io: self,
            timer: &Clock,
            status,
            control: POWER_ON,
            clock: INTERNAL_STABLE as u16,
            timing: 0,
            start: 0,
            sd_hz: None,
            advanced: false,
            source: RATE,
            hs200_timeout: None,
            slot: Slot {
                wired: Width::Eight,
                source_hz: RATE,
                max_hz: RATE,
                high_speed: true,
                use_high_speed_bit: true,
            },
            changed: false,
            outstanding: false,
            cleanup: false,
        }
    }
}

impl Registers for Automatic {
    fn read(&self, reg: usize) -> u32 {
        if reg == IRQ {
            self.irq_reads.set(self.irq_reads.get() + 1);
            if self.ready_after == Some(self.irq_reads.get()) {
                self.bank.words[IRQ / 4].set(TRANSFER_COMPLETE);
            }
        }
        self.bank.read(reg)
    }
    fn write(&self, reg: usize, value: u32) {
        self.bank.write(reg, value);
        if reg == COMMAND {
            let mode = (self.read(HOST_CONTROL_2_WORD) >> 16) as u16;
            assert_ne!(mode & EXECUTE, 0);
            self.commands.set(self.commands.get() + 1);
            if self.complete && self.commands.get() == LIMIT {
                self.write16(TIMING, (mode & !EXECUTE) | SAMPLED);
            }
            if self.hold_data {
                const DATA_INHIBIT: u32 = 1 << 1;
                self.bank.write(PRESENT, DATA_INHIBIT);
            }
            self.bank.words[IRQ / 4].set(if self.corrupt { DATA_CRC } else { BUFFER_READY });
        }
    }
}
impl Port for Automatic {
    fn phy(&self) -> impl Phy + '_ {
        self
    }
    fn write8(&self, reg: usize, value: u8) {
        self.bank.write8(reg, value);
    }
    fn write16(&self, reg: usize, value: u16) {
        self.bank.write16(reg, value);
    }
}
impl Phy for &Automatic {
    fn prepare(&self) -> Result<(), (Error, Rejection)> {
        self.rejection
            .map_or(Ok(()), |why| Err((Error::NotReady, why)))
    }
    fn activate(&self, _: Setting) -> Result<u32, Error> {
        Ok(RATE)
    }
    fn tune(&self, host: &mut impl Tuning) -> Result<(), Error> {
        const BLOCK_TIMEOUT_US: u32 = 50_000;
        host.begin()?;
        for invalid in [0, WAIT_WINDOW_US] {
            assert!(matches!(host.issue(invalid), Err(Error::NotReady)));
        }
        for _ in 0..LIMIT {
            let step = host.issue(BLOCK_TIMEOUT_US)?;
            if !step.block_ready {
                break;
            }
            if !step.executing && step.sampled {
                return Ok(());
            }
        }
        host.reset()?;
        Err(Error::Timeout)
    }
}
fn setting(timing: Timing) -> Setting {
    Setting {
        timing,
        width: Width::Eight,
        hz: RATE,
    }
}

#[test]
fn one_start_can_consume_multiple_blocks_without_a_software_tap() {
    for complete in [true, false] {
        let io = Automatic {
            complete,
            ..Automatic::new()
        };
        let mut status = Status::default();
        let mut session = io.session(&mut status);
        session.activate(setting(Timing::Hs200)).unwrap();
        assert_eq!(
            session.tune_hs200(Width::Eight),
            if complete {
                Ok(())
            } else {
                Err(Error::Timeout)
            }
        );
        assert_eq!(io.commands.get(), LIMIT);
        assert_eq!(io.read(ENABLE), PIO_EVENTS);
        let mode = (io.read(HOST_CONTROL_2_WORD) >> 16) as u16;
        assert_eq!(
            mode & (EXECUTE | SAMPLED),
            if complete { SAMPLED } else { 0 }
        );
    }
}

#[test]
fn automatic_steps_wait_for_inhibit_before_the_next_command() {
    let io = Automatic {
        hold_data: true,
        ..Automatic::new()
    };
    let mut status = Status::default();
    let mut session = io.session(&mut status);
    session.activate(setting(Timing::Hs200)).unwrap();
    assert_eq!(session.tune_hs200(Width::Eight), Err(Error::Timeout));
    assert_eq!(io.commands.get(), 1);
    assert_eq!(io.read(ENABLE), PIO_EVENTS);
}

#[test]
fn command_failure_does_not_consume_the_remaining_automatic_steps() {
    let io = Automatic {
        corrupt: true,
        ..Automatic::new()
    };
    let mut status = Status::default();
    let mut session = io.session(&mut status);
    session.activate(setting(Timing::Hs200)).unwrap();
    assert_eq!(session.tune_hs200(Width::Eight), Err(Error::Timeout));
    assert_eq!(io.commands.get(), 1);
    assert_eq!(io.read(ENABLE), PIO_EVENTS);
    assert_eq!(
        (io.read(HOST_CONTROL_2_WORD) >> 16) as u16 & (EXECUTE | SAMPLED),
        0
    );
}

#[test]
fn exact_rate_precedes_card_clock_and_prepare_preserves_reason() {
    let io = Automatic::new();
    let mut status = Status::default();
    io.session(&mut status)
        .activate(setting(Timing::Ddr52))
        .unwrap();
    for timing in [Timing::Ddr52, Timing::Hs200] {
        let mut wrong = setting(timing);
        wrong.hz -= 1;
        assert_eq!(
            io.session(&mut status).activate(wrong),
            Err(Error::NotReady)
        );
        assert_eq!(io.read(CLOCK) & u32::from(bus::CARD), 0);
    }
    for reason in [
        Rejection::Clock,
        Rejection::Wiring,
        Rejection::Calibration,
        Rejection::Host,
    ] {
        let io = Automatic {
            rejection: Some(reason),
            ..Automatic::new()
        };
        let mut status = Status::default();
        assert_eq!(
            io.session(&mut status).activate(setting(Timing::Hs200)),
            Err(Error::NotReady)
        );
        assert_eq!(status.rejected, Some((Timing::Hs200, reason)));
    }
}

#[test]
fn switch_can_finish_in_second_window_or_exhaust_its_budget() {
    // Clock::wait checks once per window. event then reads IRQ for status.
    const READS_PER_WINDOW: u32 = 2;
    for ready_after in [Some(READS_PER_WINDOW + 1), None] {
        let io = Automatic {
            ready_after,
            ..Automatic::new()
        };
        let mut status = Status::default();
        let result = io.session(&mut status).switch_complete(WAIT_WINDOW_MS + 1);
        assert_eq!(result, ready_after.map(|_| ()).ok_or(Error::Timeout));
        assert_eq!(io.irq_reads.get(), 2 * READS_PER_WINDOW);
    }
}
