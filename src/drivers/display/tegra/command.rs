//! Low-power DCS short writes on a pair of dedicated Tegra124 hosts.
//!
//! The owner supplies calibrated, powered, settled hosts with empty TX
//! FIFOs and keeps their clocks on throughout the borrow. These registers
//! alone cannot establish calibration, panel power or exclusive ownership.
use crate::drivers::{Registers, Timer, display::panel::DisplayCommandSetWriter};

// Tegra DSI register numbers are word offsets.
const WR_DATA: usize = 4 * 0x0a;
const POWER: usize = 4 * 0x0b;
const HOST_CONTROL: usize = 4 * 0x0f;
const CONTROL: usize = 4 * 0x10;
const TRIGGER: usize = 4 * 0x13;
const STATUS: usize = 4 * 0x15;
const TALLY: usize = 4 * 0x46;
const GANGED: usize = 4 * 0x53;

const HOST_ENABLE: u32 = 1;
const CRC_RESET: u32 = 1 << 20;
const LP_WRITE: u32 = (2 << 12) | (1 << 1) | 1; // Host trigger, CS and ECC.
const HOST_TRIGGER: u32 = 1 << 1;
const IDLE: u32 = 1 << 10;
const FIFO_FAULT: u32 = (1 << 9) | (1 << 8);
const RX_COUNT: u32 = 0x1f;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Link {
    A,
    B,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Power,
    Mode,
    Busy,
    Fifo,
    HardwareTimeout,
    TriggerTimeout,
    IdleTimeout,
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error {
    pub link: Link,
    pub step: Step,
}

fn on(link: Link) -> impl Fn(Step) -> Error {
    move |step| Error { link, step }
}

fn idle(io: &impl Registers) -> Result<bool, Step> {
    let status = io.read(STATUS);
    if status & (FIFO_FAULT | RX_COUNT) != 0 {
        return Err(Step::Fifo);
    }
    // HTX, LRX and TA counters. Bit 24 is a separate reset status.
    if io.read(TALLY) & 0x00ff_ffff != 0 {
        return Err(Step::HardwareTimeout);
    }
    Ok(status & IDLE != 0)
}

fn ready(io: &impl Registers) -> Result<(), Step> {
    if io.read(POWER) != 1 {
        return Err(Step::Power);
    }
    // VC0, one LP data lane, host FIFO, no video, BTA or HS transfer.
    if io.read(CONTROL) != HOST_ENABLE
        || io.read(HOST_CONTROL) & !CRC_RESET != LP_WRITE
        || io.read(GANGED) != 0
    {
        return Err(Step::Mode);
    }
    if io.read(TRIGGER) != 0 || !idle(io)? {
        return Err(Step::Busy);
    }
    Ok(())
}

fn send(io: &impl Registers, timer: &impl Timer, packet: u32) -> Result<(), Step> {
    io.write(WR_DATA, packet);
    io.write(TRIGGER, HOST_TRIGGER);
    // Observe acceptance before claiming completion. If a short transfer
    // finished before the first sample, retrying could duplicate a command.
    let mut trigger = io.read(TRIGGER);
    if trigger == 0 && idle(io)? {
        return Err(Step::Unconfirmed);
    }
    let mut status = Ok(false);
    let complete = timer.wait(|| {
        status = match trigger {
            HOST_TRIGGER => idle(io).map(|_| false),
            0 => idle(io),
            _ => Err(Step::Busy),
        };
        if status != Ok(false) {
            return true;
        }
        trigger = io.read(TRIGGER);
        false
    });
    status?;
    if !complete {
        return Err(if trigger == HOST_TRIGGER {
            Step::TriggerTimeout
        } else {
            Step::IdleTimeout
        });
    }
    ready(io)
}

pub struct Commands<'a, A, B, T> {
    a: &'a mut A,
    b: &'a mut B,
    timer: &'a T,
    failure: Option<Error>,
}

impl<'a, A: Registers, B: Registers, T: Timer> Commands<'a, A, B, T> {
    /// Neither host is reconfigured or reset, even after a timeout.
    pub fn new(a: &'a mut A, b: &'a mut B, timer: &'a T) -> Result<Self, Error> {
        let pair = Self {
            a,
            b,
            timer,
            failure: None,
        };
        pair.check()?;
        Ok(pair)
    }

    fn check(&self) -> Result<(), Error> {
        ready(self.a).map_err(on(Link::A))?;
        ready(self.b).map_err(on(Link::B))
    }

    /// Success means both hosts completed transmission. There is no panel ACK.
    /// On failure the two halves can be out of sync. The owner must recover
    /// both hosts and the panel before opening a fresh session.
    pub fn write(&mut self, opcode: u8, parameter: Option<u8>) -> Result<(), Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        let kind = if parameter.is_some() { 0x15 } else { 0x05 };
        let packet = u32::from_le_bytes([kind, opcode, parameter.unwrap_or(0), 0]);
        let result = self.broadcast(packet);
        self.failure = result.err();
        result
    }

    fn broadcast(&self, packet: u32) -> Result<(), Error> {
        self.check()?;
        send(self.a, self.timer, packet).map_err(on(Link::A))?;
        // B may have faulted during the wait for A.
        ready(self.b)
            .and_then(|()| send(self.b, self.timer, packet))
            .map_err(on(Link::B))
    }
}

impl<A: Registers, B: Registers, T: Timer> DisplayCommandSetWriter for Commands<'_, A, B, T> {
    type Error = Error;

    fn write(&mut self, opcode: u8, parameter: Option<u8>) -> Result<(), Error> {
        Commands::write(self, opcode, parameter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::{Cell, RefCell};
    use std::vec::Vec;

    #[derive(Default)]
    struct Clock(Cell<u32>);
    impl Timer for Clock {
        fn now(&self) -> u32 {
            self.0.set(self.0.get().wrapping_add(10_000));
            self.0.get()
        }
    }

    struct Host {
        control: u32,
        host: u32,
        ganged: u32,
        trigger: Cell<u32>,
        status: Cell<u32>,
        tally: Cell<u32>,
        power: u32,
        fault: Option<Step>,
        packets: RefCell<Vec<u32>>,
        staged: Cell<Option<u32>>,
    }

    impl Default for Host {
        fn default() -> Self {
            Self {
                control: 1,
                host: 0x0010_2003,
                ganged: 0,
                trigger: Cell::new(0),
                status: Cell::new(0x400),
                tally: Cell::new(1 << 24),
                power: 1,
                fault: None,
                packets: RefCell::default(),
                staged: Cell::default(),
            }
        }
    }

    impl Registers for Host {
        fn read(&self, offset: usize) -> u32 {
            match offset {
                0x2c => self.power,
                0x3c => self.host,
                0x40 => self.control,
                0x4c if self.fault == Some(Step::TriggerTimeout) => self.trigger.get(),
                0x4c => self.trigger.replace(0),
                0x54 => self.status.get(),
                0x118 => self.tally.get(),
                0x14c => self.ganged,
                _ => panic!("unexpected register read"),
            }
        }

        fn write(&self, offset: usize, value: u32) {
            match (offset, value) {
                (0x28, word) => assert!(self.staged.replace(Some(word)).is_none()),
                (0x4c, 2) => {
                    self.packets.borrow_mut().push(self.staged.take().unwrap());
                    self.trigger.set(2);
                    match self.fault {
                        Some(Step::Fifo) => self.status.set(0x600),
                        Some(Step::HardwareTimeout) => self.tally.set(1),
                        Some(Step::IdleTimeout) => self.status.set(0),
                        Some(Step::Unconfirmed) => self.trigger.set(0),
                        _ => {}
                    }
                }
                _ => panic!("unexpected register write"),
            }
        }
    }

    #[test]
    fn short_packets_use_hardware_ecc_on_both_links() {
        let (mut a, mut b) = (Host::default(), Host::default());
        let clock = Clock(Cell::new(u32::MAX - 15_000));
        let mut pair = Commands::new(&mut a, &mut b, &clock).unwrap();
        pair.write(0x11, None).unwrap();
        pair.write(0x51, Some(0xff)).unwrap();
        pair.write(0x53, Some(0)).unwrap();
        for host in [a, b] {
            assert_eq!(host.packets.into_inner(), [0x1105, 0xff5115, 0x5315]);
            assert_eq!(host.staged.get(), None);
        }
    }

    #[test]
    fn neither_link_is_touched_if_the_other_is_unavailable() {
        for (reg, value, step) in [
            (POWER, 0, Step::Power),
            (CONTROL, 3, Step::Mode),
            (CONTROL, 0x10001, Step::Mode),
            (HOST_CONTROL, 0x2023, Step::Mode),
            (HOST_CONTROL, 0x2007, Step::Mode),
            (GANGED, 1, Step::Mode),
            (TRIGGER, 1, Step::Busy),
            (TRIGGER, 2, Step::Busy),
            (STATUS, 0, Step::Busy),
            (STATUS, 0x401, Step::Fifo),
            (STATUS, 0x500, Step::Fifo),
            (TALLY, 0x10000, Step::HardwareTimeout),
        ] {
            let (mut a, mut b) = (Host::default(), Host::default());
            match reg {
                POWER => b.power = value,
                CONTROL => b.control = value,
                HOST_CONTROL => b.host = value,
                GANGED => b.ganged = value,
                TRIGGER => b.trigger.set(value),
                STATUS => b.status.set(value),
                TALLY => b.tally.set(value),
                _ => unreachable!(),
            }
            let error = Commands::new(&mut a, &mut b, &Clock::default())
                .err()
                .unwrap();
            assert_eq!((error.link, error.step), (Link::B, step));
            for host in [a, b] {
                assert!(host.packets.into_inner().is_empty());
                assert_eq!(host.staged.get(), None);
            }
        }
    }

    #[test]
    fn both_hosts_are_rechecked_before_each_command() {
        let (mut a, mut b) = (Host::default(), Host::default());
        let clock = Clock::default();
        let mut pair = Commands::new(&mut a, &mut b, &clock).unwrap();
        pair.write(0x11, None).unwrap();
        pair.b.trigger.set(2);
        let error = pair.write(0x29, None).unwrap_err();
        assert_eq!((error.link, error.step), (Link::B, Step::Busy));
        assert_eq!(a.packets.into_inner(), [0x1105]);
        assert_eq!(b.packets.into_inner(), [0x1105]);
    }

    #[test]
    fn a_partial_or_ambiguous_transfer_blocks_further_commands() {
        for link in [Link::A, Link::B] {
            for step in [
                Step::Unconfirmed,
                Step::Fifo,
                Step::HardwareTimeout,
                Step::TriggerTimeout,
                Step::IdleTimeout,
            ] {
                let (mut a, mut b) = (Host::default(), Host::default());
                match link {
                    Link::A => a.fault = Some(step),
                    Link::B => b.fault = Some(step),
                }
                let clock = Clock::default();
                let mut pair = Commands::new(&mut a, &mut b, &clock).unwrap();
                assert_eq!(pair.write(0x11, None), Err(Error { link, step }));
                assert_eq!(pair.write(0x29, None), Err(Error { link, step }));
                assert_eq!(a.packets.into_inner(), [0x1105]);
                assert_eq!(b.packets.into_inner().len(), usize::from(link == Link::B));
            }
        }
    }
}
