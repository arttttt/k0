//! Polled Tegra124 packet transfers. The port owns the bus exclusively and
//! supplies live clocks, reset release, pinmux and standard/fast mode timing.
use super::Bus;
use crate::drivers::{Registers, Timer};

const CNFG: usize = 0x00;
const STATUS: usize = 0x1c;
const SL_CNFG: usize = 0x20;
const TX: usize = 0x50;
const RX: usize = 0x54;
const PACKET_STATUS: usize = 0x58;
const PACKET_BUSY: u32 = 1;
const FIFO_CONTROL: usize = 0x5c;
const FIFO_STATUS: usize = 0x60;
const CLK_DIVISOR: usize = 0x6c;
// TRM §33.5.21. The slave queues occupy a separate pair of nibbles.
const MASTER_FIFO_COUNTS: u32 = 0xff;
const INT_MASK: usize = 0x64;
const INT_STATUS: usize = 0x68;
const BUS_CLEAR: usize = 0x84;
const CONFIG_LOAD: usize = 0x8c;

const PACKET_MODE: u32 = 1 << 10;
const MASTER: u32 = (1 << 11) | PACKET_MODE; // New master FSM and packet mode.
const DEBOUNCE: u32 = 7 << 12;
const NEWSL: u32 = 1 << 2;
const NACK: u32 = 1 << 1;
const BUSY: u32 = 1 << 8;
const EMPTY: u32 = 8 << 4; // Eight TX slots free, zero RX words.
const PACKET_DONE: u32 = 1 << 7;
const ALL_DONE: u32 = 1 << 6;
const DONE: u32 = PACKET_DONE | ALL_DONE;
// Only completion and FIFO requests are benign. Fail on arbitration loss,
// NACK, FIFO faults and any other unexpected event.
const FAULT: u32 = !(DONE | 3);

// Generic packet header, followed by length minus one and I2C flags.
const PACKET_ID_ONE: u32 = 1 << 16;
const CONTROLLER_ID_SHIFT: u32 = 12;
const PROTOCOL_I2C: u32 = 1 << 4;
const CONTROLLER_COUNT: u8 = 6;
const ADDRESS_SHIFT: u32 = 1;
const RESTART: u32 = 1 << 16;
const NOTIFY: u32 = 1 << 17;
const READ: u32 = 1 << 19;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Address,
    NotReady,
    Timeout,
    Transfer(u32),
    Fifo,
}

impl Error {
    pub fn is_nack(self) -> bool {
        const NO_ACK: u32 = 1 << 3;
        matches!(self, Self::Transfer(status) if status & FAULT == NO_ACK)
    }
}

pub struct Controller<'a, R, T> {
    io: &'a mut R,
    timer: &'a T,
    id: u8,
    failed: bool,
}

#[derive(Clone, Copy)]
enum Entry {
    Live,
    Owned,
}

impl Entry {
    fn idle(self, io: &impl Registers) -> bool {
        // TRM §33.4.1. STATUS applies only in normal mode.
        if io.read(CNFG) & PACKET_MODE == 0 {
            return io.read(STATUS) & BUSY == 0;
        }
        // After reset or initial idle qualification, the
        // exclusive owner uses ALL_DONE and FIFO counts. The T124 packet
        // status can still show BUSY after a completed repeated start.
        matches!(self, Self::Owned) || io.read(PACKET_STATUS) & PACKET_BUSY == 0
    }
}

/// Fixed packet profile for a controller the port can reset exclusively.
/// Only three configuration words may differ from reset (TRM §33.5).
pub struct PacketProfile {
    divisor: u32,
    fifo: u32,
}

impl PacketProfile {
    const TRIGGERS: u32 = (7 << 5) | (7 << 2);
    const SLAVE_ADDR1: usize = 0x2c;
    const SLAVE_ADDR2: usize = 0x30;
    const TLOW_EXT: usize = 0x34;
    const SLAVE_DELAY: usize = 0x3c;
    const SLAVE_MASK: usize = 0x40;
    const DELAY_RESET: u32 = 0x1e;
    const MASK_RESET: u32 = 0xfd;
    const DIV_RESET: u32 = 0x0019_0001;
    const CFG_RESET: u32 = 1 << 11;
    const TIMING: usize = 0x94;
    const TIMING_RESET: [u32; 4] = [0x204, 0x0407_0404, 0x308, 0x000b_0b0b];
    const BUS_CLEAR_RESET: u32 = 0x0009_0004;

    fn matches(&self, io: &impl Registers) -> bool {
        io.read(CNFG) == MASTER
            && io.read(SL_CNFG) == NEWSL
            && io.read(Self::SLAVE_ADDR1) == 0
            && io.read(Self::SLAVE_ADDR2) == 0
            && io.read(Self::TLOW_EXT) == 0
            && io.read(Self::SLAVE_DELAY) == Self::DELAY_RESET
            && io.read(Self::SLAVE_MASK) == Self::MASK_RESET
            && io.read(CLK_DIVISOR) == self.divisor
            && io.read(FIFO_CONTROL) == self.fifo
            && io.read(BUS_CLEAR) == Self::BUS_CLEAR_RESET
            && Self::TIMING_RESET
                .iter()
                .enumerate()
                .all(|(i, v)| io.read(Self::TIMING + i * 4) == *v)
            && io.read(INT_STATUS) & DONE == 0
            && idle(io, Entry::Owned).is_ok()
    }

    /// This is a configuration check only. No TX is legal before reset.
    pub fn capture(
        io: &impl Registers,
        timer: &impl Timer,
        divisor: u16,
    ) -> Result<Option<Self>, Error> {
        const DRAIN_US: u32 = 600; // Over four bytes at standard speed.
        const STANDARD_DIV_SHIFT: u32 = 16;
        let profile = Self {
            divisor: u32::from(divisor) << STANDARD_DIV_SHIFT,
            fifo: io.read(FIFO_CONTROL) & Self::TRIGGERS,
        };
        let snapshot = || {
            let config = io.read(CNFG);
            if config & PACKET_MODE == 0 && io.read(STATUS) & BUSY != 0 {
                return Err(Error::NotReady);
            }
            Ok((
                config,
                io.read(FIFO_STATUS),
                io.read(INT_STATUS),
                profile.matches(io),
            ))
        };
        let before = snapshot()?;
        if !timer.delay(DRAIN_US) || before != snapshot()? {
            return Err(Error::NotReady);
        }
        let (_, _, _, admitted) = before;
        Ok(admitted.then_some(profile))
    }

    /// The caller has asserted and released reset since capture. Require
    /// proof that the old packet engine was actually reset before use.
    pub fn restore<'a, R: Registers, T: Timer>(
        &self,
        io: &'a mut R,
        timer: &'a T,
        id: u8,
    ) -> Result<Controller<'a, R, T>, Error> {
        if id >= CONTROLLER_COUNT
            || io.read(CNFG) != Self::CFG_RESET
            || io.read(CLK_DIVISOR) != Self::DIV_RESET
            || io.read(FIFO_CONTROL) != 0
        {
            return Err(Error::NotReady);
        }
        io.write(CLK_DIVISOR, self.divisor);
        io.write(FIFO_CONTROL, self.fifo);
        io.write(CNFG, MASTER);
        io.write(CONFIG_LOAD, 1);
        if !timer.wait(|| io.read(CONFIG_LOAD) == 0) || !self.matches(io) {
            return Err(Error::NotReady);
        }
        Ok(Controller {
            io,
            timer,
            id,
            failed: false,
        })
    }
}

fn idle(io: &impl Registers, entry: Entry) -> Result<(), Error> {
    if io.read(INT_MASK) != 0
        || !entry.idle(io)
        || io.read(CONFIG_LOAD) != 0
        || io.read(BUS_CLEAR) & 1 != 0
        || io.read(FIFO_CONTROL) & 3 != 0
        || io.read(FIFO_STATUS) & MASTER_FIFO_COUNTS != EMPTY
        || io.read(INT_STATUS) & FAULT != 0
    {
        return Err(Error::NotReady);
    }
    Ok(())
}

fn ready(io: &impl Registers, entry: Entry) -> Result<(), Error> {
    idle(io, entry)?;
    if io.read(CNFG) & !DEBOUNCE != MASTER || io.read(SL_CNFG) & !NACK != NEWSL {
        return Err(Error::NotReady);
    }
    Ok(())
}

impl<'a, R: Registers, T: Timer> Controller<'a, R, T> {
    /// Borrow an existing packet controller without changing its configuration.
    pub fn new(io: &'a mut R, timer: &'a T, id: u8) -> Result<Self, Error> {
        if id >= CONTROLLER_COUNT {
            return Err(Error::NotReady);
        }
        ready(io, Entry::Live)?;
        Ok(Self {
            io,
            timer,
            id,
            failed: false,
        })
    }

    /// Explicitly switch an idle polling controller to packet mode. This
    /// persists until the owner resets it. Never flush a predecessor's FIFO.
    pub fn prepare(io: &'a mut R, timer: &'a T, id: u8) -> Result<Self, Error> {
        if id >= CONTROLLER_COUNT {
            return Err(Error::NotReady);
        }
        idle(io, Entry::Live)?;
        let config = io.read(CNFG);
        if config & !(DEBOUNCE | MASTER) != 0 || io.read(SL_CNFG) & !(NEWSL | NACK) != 0 {
            return Err(Error::NotReady);
        }
        io.write(SL_CNFG, NEWSL | NACK);
        if io.read(SL_CNFG) != (NEWSL | NACK) {
            return Err(Error::NotReady);
        }
        io.write(CNFG, config | MASTER);
        if io.read(CNFG) != (config | MASTER) {
            return Err(Error::NotReady);
        }
        io.write(CONFIG_LOAD, 1);
        if !timer.wait(|| io.read(CONFIG_LOAD) == 0) {
            return Err(Error::Timeout);
        }
        Self::new(io, timer, id)
    }

    /// Only an exclusive port may supply this operation. It must quiesce
    /// the bus, reset the controller and restore timing and pinmux, without
    /// changing the external device. On failure it must remain retryable.
    pub fn with_recovery<F>(self, restore: F) -> Recovering<'a, R, T, F>
    where
        F: FnMut(&mut R, &T) -> Result<(), Error>,
    {
        Recovering {
            controller: self,
            restore,
        }
    }

    pub fn finish(self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Transfer(self.io.read(INT_STATUS)));
        }
        ready(self.io, Entry::Owned)
    }

    fn clear_done(&self) -> Result<(), Error> {
        let status = self.io.read(INT_STATUS);
        if status & FAULT != 0 {
            return Err(Error::Transfer(status));
        }
        if status & DONE != 0 {
            self.io.write(INT_STATUS, status & DONE);
            if self.io.read(INT_STATUS) & (DONE | FAULT) != 0 {
                return Err(Error::NotReady);
            }
        }
        Ok(())
    }

    fn transfer(&mut self, device: u8, register: u8, value: Option<u8>) -> Result<u8, Error> {
        if !(0x08..=0x77).contains(&device) {
            return Err(Error::Address);
        }
        if self.failed {
            return Err(Error::NotReady);
        }
        // A pre-existing BUSY, fault or unexpected FIFO state also needs
        // an explicit port recovery before the next transaction.
        self.failed = true;
        ready(self.io, Entry::Owned)?;
        self.clear_done()?;

        // A failed transaction may still be on the wire. Recovery and
        // controller reset belong to the port. Never retry a register write.
        let address = u32::from(device) << ADDRESS_SHIFT;
        let reg = u32::from(register);
        let header = PACKET_ID_ONE | (u32::from(self.id) << CONTROLLER_ID_SHIFT) | PROTOCOL_I2C;
        let io = &*self.io;
        let send = |words: &[u32]| {
            for &word in words {
                io.write(TX, word);
            }
        };
        // Header, byte count minus one, address/flags, optional LE payload.
        // Both packets fit together in the eight-word FIFO.
        let complete = if let Some(byte) = value {
            send(&[
                header,
                1,
                address | NOTIFY,
                u32::from_le_bytes([register, byte, 0, 0]),
            ]);
            DONE
        } else {
            send(&[header, 0, address | RESTART, reg]);
            send(&[header, 0, address | READ | NOTIFY]);
            ALL_DONE
        };
        let mut status = 0;
        if !self.timer.wait(|| {
            status = io.read(INT_STATUS);
            status & FAULT != 0 || (status & complete != 0)
        }) {
            return Err(Error::Timeout);
        }
        if status & FAULT != 0 {
            return Err(Error::Transfer(status));
        }
        let read = value.is_none();
        if io.read(FIFO_STATUS) & MASTER_FIFO_COUNTS != (EMPTY | u32::from(read)) {
            return Err(Error::Fifo);
        }
        let result = if read { io.read(RX) as u8 } else { 0 };
        self.clear_done()?;
        idle(io, Entry::Owned)?;
        self.failed = false;
        Ok(result)
    }
}

impl<R: Registers, T: Timer> Bus for Controller<'_, R, T> {
    type Error = Error;

    fn read(&mut self, device: u8, register: u8) -> Result<u8, Error> {
        self.transfer(device, register, None)
    }

    fn write(&mut self, device: u8, register: u8, value: u8) -> Result<(), Error> {
        self.transfer(device, register, Some(value)).map(|_| ())
    }
}

/// The first post-fault operation must be a new read. No transaction is
/// replayed. A failed reset, preparation or read keeps writes inhibited.
pub struct Recovering<'a, R, T, F> {
    controller: Controller<'a, R, T>,
    restore: F,
}

impl<R: Registers, T: Timer, F: FnMut(&mut R, &T) -> Result<(), Error>> Bus
    for Recovering<'_, R, T, F>
{
    type Error = Error;
    fn read(&mut self, device: u8, register: u8) -> Result<u8, Error> {
        if !(0x08..=0x77).contains(&device) {
            return Err(Error::Address);
        }
        let c = &mut self.controller;
        if c.failed {
            (self.restore)(c.io, c.timer)?;
            let mut probe = Controller::prepare(c.io, c.timer, c.id)?;
            let observed = probe.read(device, register)?;
            c.failed = false;
            return Ok(observed);
        }
        c.read(device, register)
    }
    fn write(&mut self, device: u8, register: u8, value: u8) -> Result<(), Error> {
        self.controller.write(device, register, value)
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
            let now = self.0.get();
            self.0.set(now.wrapping_add(20_000));
            now
        }
    }

    struct Fake {
        regs: [Cell<u32>; CONFIG_LOAD / 4 + 1],
        writes: RefCell<Vec<(usize, u32)>>,
        event: u32,
        fifo: u32,
        stuck: bool,
    }

    impl Fake {
        fn new() -> Self {
            let io = Self {
                regs: core::array::from_fn(|_| Cell::new(0)),
                writes: RefCell::default(),
                event: ALL_DONE,
                fifo: EMPTY | 1,
                stuck: false,
            };
            io.set(CNFG, 0x2c00);
            io.set(SL_CNFG, NEWSL);
            io.set(FIFO_STATUS, EMPTY);
            io
        }

        fn set(&self, reg: usize, value: u32) {
            self.regs[reg / 4].set(value);
        }
    }

    impl Registers for Fake {
        fn read(&self, offset: usize) -> u32 {
            if offset == RX {
                assert_eq!(self.read(FIFO_STATUS), EMPTY | 1);
                assert_eq!(self.read(INT_STATUS) & (ALL_DONE | FAULT), ALL_DONE);
                self.set(FIFO_STATUS, EMPTY);
                return 0xdead_be42;
            }
            self.regs[offset / 4].get()
        }

        fn write(&self, offset: usize, value: u32) {
            self.writes.borrow_mut().push((offset, value));
            match offset {
                TX => {
                    self.set(PACKET_STATUS, PACKET_BUSY | PACKET_ID_ONE);
                    self.set(INT_STATUS, self.read(INT_STATUS) | self.event);
                    self.set(FIFO_STATUS, self.fifo);
                }
                INT_STATUS => self.set(offset, self.read(offset) & !value),
                CONFIG_LOAD if !self.stuck => self.set(offset, 0),
                CONFIG_LOAD | SL_CNFG | CNFG => self.set(offset, value),
                _ => panic!("unexpected register write"),
            }
        }
    }

    #[test]
    fn combined_read_then_single_write() {
        let mut io = Fake::new();
        let clock = Clock::default();
        let mut bus = Controller::new(&mut io, &clock, 4).unwrap();
        assert_eq!(bus.read(0x58, 0x23), Ok(0x42));
        let read = [0x14010, 0, 0x100b0, 0x23, 0x14010, 0, 0xa00b0];
        let mut expected = read.map(|v| (TX, v)).to_vec();
        expected.push((INT_STATUS, ALL_DONE));
        bus.io.event = PACKET_DONE;
        bus.io.fifo = EMPTY;
        assert_eq!(bus.write(0x2c, 1, 0x83), Ok(()));
        expected.extend([0x14010, 1, 0x20058, 0x8301].map(|v| (TX, v)));
        expected.push((INT_STATUS, PACKET_DONE));
        assert_eq!(io.writes.into_inner(), expected);
    }

    #[test]
    fn preparation_requires_idle_exclusive_controller() {
        let clock = Clock::default();
        for (reg, value) in [
            (PACKET_STATUS, PACKET_BUSY),
            (INT_MASK, 1),
            (CONFIG_LOAD, 1),
            (FIFO_CONTROL, 2),
            (FIFO_STATUS, 0x70),
            (FIFO_STATUS, 0x81),
            (BUS_CLEAR, 1),
            (CNFG, 1 << 17),
            (INT_STATUS, 8),
        ] {
            let mut io = Fake::new();
            io.set(reg, value);
            assert!(Controller::prepare(&mut io, &clock, 0).is_err());
            assert!(io.writes.borrow().is_empty());
        }
        let mut io = Fake::new();
        io.set(CNFG, 0x2000);
        io.set(SL_CNFG, 0);
        io.set(STATUS, BUSY);
        assert!(Controller::prepare(&mut io, &clock, 0).is_err());
        assert!(io.writes.borrow().is_empty());
        io.set(STATUS, 0);
        assert!(Controller::new(&mut io, &clock, 0).is_err());
        assert!(Controller::prepare(&mut io, &clock, 6).is_err());
        assert!(Controller::prepare(&mut io, &clock, 0).is_ok());
        assert_eq!(
            io.writes.into_inner(),
            [(SL_CNFG, 6), (CNFG, 0x2c00), (CONFIG_LOAD, 1)]
        );
    }

    #[test]
    fn rejected_addresses_and_new_activity_do_not_transmit() {
        let mut io = Fake::new();
        let clock = Clock::default();
        let mut bus = Controller::new(&mut io, &clock, 0).unwrap();
        for address in [0, 7, 0x78, 0x7f, 0x80, 0xb0] {
            assert_eq!(bus.write(address, 0, 0), Err(Error::Address));
        }
        bus.io.set(INT_MASK, 1);
        assert_eq!(bus.read(0x58, 0), Err(Error::NotReady));
        assert!(io.writes.borrow().is_empty());
    }

    #[test]
    fn faults_override_completion_and_prevent_replay() {
        let clock = Clock::default();
        for bit in [2, 3, 4, 5] {
            let mut io = Fake::new();
            let event = DONE | (1 << bit);
            io.event = event;
            let mut bus = Controller::new(&mut io, &clock, 0).unwrap();
            assert_eq!(bus.read(0x58, 0), Err(Error::Transfer(event)));
            bus.io.set(INT_STATUS, 0);
            bus.io.set(FIFO_STATUS, EMPTY);
            assert_eq!(bus.write(0x58, 0, 0), Err(Error::NotReady));
            assert_eq!(io.writes.borrow().len(), 7);
        }
    }

    #[test]
    fn only_a_successful_read_can_unlock_a_failed_transfer() {
        let clock = Clock::default();
        let mut io = Fake::new();
        const NACK_EVENT: u32 = 1 << 3;
        const ADDRESS: u8 = 0x58;
        const REGISTER: u8 = 0x52;
        io.event = NACK_EVENT;
        let mut resets = 0;
        let mut bus = Controller::new(&mut io, &clock, 4)
            .unwrap()
            .with_recovery(|io, _| {
                resets += 1;
                *io = Fake::new();
                match resets {
                    1 => return Err(Error::Timeout),
                    2 => io.set(PACKET_STATUS, PACKET_BUSY),
                    3 => io.event = NACK_EVENT,
                    _ => {}
                }
                Ok(())
            });
        assert_eq!(
            bus.write(ADDRESS, REGISTER, 1),
            Err(Error::Transfer(NACK_EVENT))
        );
        for error in [Error::Timeout, Error::NotReady, Error::Transfer(NACK_EVENT)] {
            assert_eq!(bus.write(ADDRESS, REGISTER, 0), Err(Error::NotReady));
            assert_eq!(bus.read(ADDRESS, REGISTER), Err(error));
        }
        assert_eq!(bus.write(ADDRESS, REGISTER, 0), Err(Error::NotReady));
        assert_eq!(bus.read(ADDRESS, REGISTER), Ok(0x42));
        bus.controller.io.fifo = EMPTY;
        assert_eq!(bus.write(ADDRESS, REGISTER, 0), Ok(()));
        assert_eq!(resets, 4);
    }

    #[test]
    fn incomplete_transfers_and_stuck_config_are_bounded() {
        let clock = Clock(Cell::new(u32::MAX - 1));
        for (event, fifo, error) in [
            (0, EMPTY, Error::Timeout),
            (PACKET_DONE, EMPTY | 1, Error::Timeout),
            (ALL_DONE, EMPTY, Error::Fifo),
            (ALL_DONE, EMPTY | 2, Error::Fifo),
        ] {
            let mut io = Fake::new();
            io.set(INT_STATUS, DONE);
            io.event = event;
            io.fifo = fifo;
            let mut bus = Controller::new(&mut io, &clock, 0).unwrap();
            assert_eq!(bus.read(0x58, 0), Err(error));
            assert_eq!(bus.read(0x58, 0), Err(Error::NotReady));
            assert_eq!(io.writes.borrow()[0], (INT_STATUS, DONE));
        }
        let mut io = Fake::new();
        io.stuck = true;
        assert!(matches!(
            Controller::prepare(&mut io, &clock, 0),
            Err(Error::Timeout)
        ));
    }
}
