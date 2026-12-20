//! One outstanding transfer per EP1 direction on ChipIdea device cores.
//! Offsets are relative to the operational register bank. Link handles
//! control transfers and reset events. The port owns the PHY and DMA page.
pub mod device;
pub mod dma;
pub mod link;
use crate::drivers::{Registers, Timer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Out,
    In,
}
impl Direction {
    fn bit(self) -> u32 {
        match self {
            Self::Out => 1 << 1,
            Self::In => 1 << 17,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Busy,
    Reset,
    SetupPending,
    Unavailable,
    Length,
    Disconnected,
    Timeout,
    Transfer,
    Quarantined,
}

/// Own a coherent, controller-visible packet and dTD for each direction.
/// A failed flush must retain all grants until a controller reset.
pub trait Queues {
    fn connected(&self) -> bool;
    fn submit(&mut self, dir: Direction, token: u32, data: &[u8]) -> bool;
    /// Invalidate DMA caches and return the final dTD token.
    fn completion(&mut self, dir: Direction) -> u32;
    fn copy_out(&self, data: &mut [u8]);
    /// Called only after PRIME, FLUSH and STATUS all went idle.
    fn flushed(&mut self, dir: Direction);
    fn quarantine(&mut self);
}
pub struct Controller<'a, R, T, Q> {
    regs: &'a mut R,
    timer: &'a T,
    queues: &'a mut Q,
    packet: usize,
    base: usize,
    failed: bool,
    observe_events: bool,
}
const RX_ENABLE: u32 = 1 << 7;
const TX_ENABLE: u32 = 1 << 23;
const BULK: u32 = 2;
const TYPE_MASK: u32 = 3;
const RX_TYPE: u32 = 2;
const TX_TYPE: u32 = 18;
const CONTROL: u32 = RX_ENABLE | TX_ENABLE | (BULK << RX_TYPE) | (BULK << TX_TYPE);
const MASK: u32 =
    RX_ENABLE | TX_ENABLE | (TYPE_MASK << RX_TYPE) | (TYPE_MASK << TX_TYPE) | 1 | (1 << 16);
const ACTIVE: u32 = 1 << 7;
const IOC: u32 = 1 << 15;
const REMAINING: u32 = 0x7fff;
const COMMAND: usize = 0;
const LIST: usize = 0x18;
const ADDRESS: usize = 0x14;
const PRIME: usize = 0;
const FLUSH: usize = 4;
const STATUS: usize = 8;
const COMPLETE: usize = 12;
const EP1: usize = 20;
#[derive(Clone, Copy)]
pub enum Layout {
    Classic,
    LowPower,
}
impl Layout {
    fn mode(self) -> usize {
        match self {
            Self::Classic => 0x68,
            Self::LowPower => 0xc8,
        }
    }
    fn prime(self) -> usize {
        match self {
            Self::Classic => 0x70,
            Self::LowPower => 0xdc,
        }
    }
}
impl<'a, R: Registers, T: Timer, Q: Queues> Controller<'a, R, T, Q> {
    /// Accept only a configured, idle pair. Never replace a live queue.
    pub fn claim(
        regs: &'a mut R,
        timer: &'a T,
        queues: &'a mut Q,
        layout: Layout,
        packet: usize,
    ) -> Result<Self, Error> {
        let base = layout.prime();
        if !matches!(packet, 64 | 512)
            || !queues.connected()
            || regs.read(base + EP1) & MASK != CONTROL
        {
            return Err(Error::Unavailable);
        }
        let endpoints = Direction::In.bit() | Direction::Out.bit();
        if [PRIME, FLUSH, STATUS, COMPLETE]
            .iter()
            .any(|offset| regs.read(base + offset) & endpoints != 0)
        {
            return Err(Error::Busy);
        }
        Ok(Self {
            regs,
            timer,
            queues,
            packet,
            base,
            failed: false,
            observe_events: false,
        })
    }

    fn abort(&mut self, dir: Direction, error: Error) -> Error {
        let bit = dir.bit();
        self.failed = true;
        self.regs.write(self.base + FLUSH, bit);
        if !self.timer.wait(|| {
            [PRIME, FLUSH, STATUS]
                .iter()
                .all(|offset| self.regs.read(self.base + offset) & bit == 0)
        }) {
            self.queues.quarantine();
            return Error::Quarantined;
        }
        self.regs.write(self.base + COMPLETE, bit);
        self.queues.flushed(dir);
        error
    }
    fn interrupted(&self) -> Option<Error> {
        if self.observe_events {
            link::pending(self.regs, self.base)
        } else {
            None
        }
    }

    fn transfer(&mut self, dir: Direction, data: &[u8], length: usize) -> Result<usize, Error> {
        if self.failed || !self.queues.connected() {
            return Err(Error::Disconnected);
        }
        if let Some(reason) = self.interrupted() {
            return Err(reason);
        }
        if length > self.packet {
            return Err(Error::Length);
        }
        let bit = dir.bit();
        let token = ((length as u32) << 16) | IOC | ACTIVE;
        if !self.queues.submit(dir, token, data) {
            return Err(Error::Busy);
        }
        self.regs.write(self.base + PRIME, bit);
        let done = self.timer.wait(|| {
            self.interrupted().is_some()
                || !self.queues.connected()
                || self.regs.read(self.base + COMPLETE) & bit != 0
        });
        if !self.queues.connected() {
            return Err(self.abort(dir, Error::Disconnected));
        }
        if let Some(reason) = self.interrupted() {
            return Err(self.abort(dir, reason));
        }
        if !done {
            return Err(self.abort(dir, Error::Timeout));
        }
        let status = self.queues.completion(dir);
        let left = ((status >> 16) & REMAINING) as usize;
        if status & 0xff != 0
            || left > length
            || (dir == Direction::In && left != 0)
            || [PRIME, STATUS]
                .iter()
                .any(|off| self.regs.read(self.base + off) & bit != 0)
        {
            return Err(self.abort(dir, Error::Transfer));
        }
        self.regs.write(self.base + COMPLETE, bit);
        Ok(length - left)
    }
    pub fn receive(&mut self, out: &mut [u8; 512]) -> Result<usize, Error> {
        let n = match self.transfer(Direction::Out, &[], self.packet) {
            // A host can leave a configured link idle or switch to EP0.
            // A confirmed flush lets the next poll prime a fresh OUT.
            Err(Error::Timeout | Error::SetupPending) if self.observe_events => return Ok(0),
            result => result?,
        };
        self.queues.copy_out(&mut out[..n]);
        Ok(n)
    }
    pub fn send(&mut self, reply: &[u8]) -> Result<(), Error> {
        self.transfer(Direction::In, reply, reply.len()).map(|_| ())
    }
}
