//! One outstanding transfer per EP1 direction on ChipIdea device cores.
//! Offsets are relative to the operational register bank in the low-power
//! layout that Tegra K1 uses (TRM 19.13.1). Link handles control
//! transfers and reset events. The port owns the PHY and DMA page.
pub(crate) mod device;
pub mod dma;
pub mod link;
use crate::drivers::{
    Registers, Timer,
    usb::{FULL_SPEED_BULK, MAX_PACKET},
};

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

/// Cable and PHY state that the port can observe while a transfer waits.
pub trait Presence {
    fn present(&self) -> bool;
}

/// Own a coherent, controller-visible packet and dTD for each direction.
/// A failed flush must retain all grants until a controller reset.
pub trait Queues {
    fn connected(&self) -> bool;
    fn submit(&mut self, dir: Direction, token: u32, data: &[u8]) -> bool;
    /// Invalidate DMA caches and return the final dTD token.
    fn completion(&mut self, dir: Direction) -> u32;
    /// Copy the packet that completed without error. False when none did.
    fn copy_out(&self, data: &mut [u8]) -> bool;
    /// Called only after PRIME, FLUSH and STATUS all went idle.
    fn flushed(&mut self, dir: Direction);
    fn quarantine(&mut self);
}
pub struct Controller<'a, R, T, Q> {
    regs: &'a mut R,
    timer: &'a T,
    queues: &'a mut Q,
    packet: usize,
    failed: bool,
    presence: &'a dyn Presence,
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
const ERRORS: u32 = 0xff;
// Operational register offsets, relative to CAPLENGTH (TRM 19.13.1).
const COMMAND: usize = 0;
const ADDRESS: usize = 0x14;
const LIST: usize = 0x18;
const MODE: usize = 0xc8;
const PRIME: usize = 0xdc;
const FLUSH: usize = 0xe0;
const STATUS: usize = 0xe4;
const COMPLETE: usize = 0xe8;
const EP1: usize = 0xf0;
/// A host that is busy elsewhere does not end a reply. Timer::wait bounds
/// one poll to 100 ms; a reply keeps its queue for up to one second.
const REPLY_WAITS: usize = 10;

impl<'a, R: Registers, T: Timer, Q: Queues> Controller<'a, R, T, Q> {
    /// Accept only a configured, idle pair. Never replace a live queue.
    pub(super) fn claim(
        regs: &'a mut R,
        timer: &'a T,
        queues: &'a mut Q,
        packet: usize,
        presence: &'a dyn Presence,
    ) -> Result<Self, Error> {
        if !matches!(packet, FULL_SPEED_BULK | MAX_PACKET)
            || !queues.connected()
            || regs.read(EP1) & MASK != CONTROL
        {
            return Err(Error::Unavailable);
        }
        let endpoints = Direction::In.bit() | Direction::Out.bit();
        if [PRIME, FLUSH, STATUS, COMPLETE]
            .into_iter()
            .any(|offset| regs.read(offset) & endpoints != 0)
        {
            return Err(Error::Busy);
        }
        Ok(Self {
            regs,
            timer,
            queues,
            packet,
            failed: false,
            presence,
        })
    }

    /// The DMA page is usable and the cable is still present.
    fn link(&self) -> bool {
        self.queues.connected() && self.presence.present()
    }

    fn idle(&self, bit: u32) -> bool {
        [PRIME, FLUSH, STATUS]
            .into_iter()
            .all(|offset| self.regs.read(offset) & bit == 0)
    }

    /// A bus reset ends every transfer. A SETUP packet only concerns a
    /// receive: a reply stays queued until the host takes it.
    fn event(&self, dir: Direction) -> Option<Error> {
        match link::pending(self.regs) {
            Some(Error::SetupPending) if dir == Direction::In => None,
            other => other,
        }
    }

    /// A retired dTD is clean when it carries no error, moved no more
    /// bytes than were armed and left the endpoint idle.
    fn count(&self, dir: Direction, length: usize, status: u32) -> Result<usize, Error> {
        let left = ((status >> 16) & REMAINING) as usize;
        if status & ERRORS != 0
            || left > length
            || (dir == Direction::In && left != 0)
            || [PRIME, STATUS]
                .into_iter()
                .any(|off| self.regs.read(off) & dir.bit() != 0)
        {
            return Err(Error::Transfer);
        }
        Ok(length - left)
    }

    /// Give up one transfer. Its bytes are lost.
    fn discard(&mut self, dir: Direction, reason: Error) -> Error {
        let bit = dir.bit();
        self.failed = true;
        self.regs.write(FLUSH, bit);
        if !self.timer.wait(|| self.idle(bit)) {
            self.queues.quarantine();
            return Error::Quarantined;
        }
        self.regs.write(COMPLETE, bit);
        self.queues.flushed(dir);
        reason
    }

    /// A SETUP packet or the host's silence ended the wait. The flush lets
    /// a transfer in progress finish (TRM 19.13.1.37), so only the retired
    /// dTD shows whether the host already took or gave the bytes.
    fn retire(&mut self, dir: Direction, length: usize, reason: Error) -> Result<usize, Error> {
        let bit = dir.bit();
        self.regs.write(FLUSH, bit);
        if !self.timer.wait(|| self.idle(bit)) {
            self.failed = true;
            self.queues.quarantine();
            return Err(Error::Quarantined);
        }
        self.regs.write(COMPLETE, bit);
        if !self.link() || self.event(dir) == Some(Error::Reset) {
            self.queues.flushed(dir);
            return Err(if self.link() {
                Error::Reset
            } else {
                Error::Disconnected
            });
        }
        let status = self.queues.completion(dir);
        // Once the controller retires a descriptor its status wins over
        // the timeout or SETUP packet that caused the flush.
        if status & ACTIVE == 0 {
            return self.count(dir, length, status);
        }
        self.queues.flushed(dir);
        Err(reason)
    }

    fn transfer(&mut self, dir: Direction, data: &[u8], length: usize) -> Result<usize, Error> {
        if self.failed || !self.link() {
            return Err(Error::Disconnected);
        }
        if let Some(reason) = self.event(dir) {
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
        self.regs.write(PRIME, bit);
        let mut waits = if dir == Direction::In { REPLY_WAITS } else { 1 };
        let done = loop {
            if self.timer.wait(|| {
                !self.link() || self.event(dir).is_some() || self.regs.read(COMPLETE) & bit != 0
            }) {
                break true;
            }
            waits -= 1;
            if waits == 0 {
                break false;
            }
        };
        if !self.link() {
            return Err(self.discard(dir, Error::Disconnected));
        }
        if self.event(dir) == Some(Error::Reset) {
            return Err(self.discard(dir, Error::Reset));
        }
        if done && self.regs.read(COMPLETE) & bit != 0 {
            let status = self.queues.completion(dir);
            return match self.count(dir, length, status) {
                Ok(count) => {
                    self.regs.write(COMPLETE, bit);
                    Ok(count)
                }
                Err(_) => Err(self.discard(dir, Error::Transfer)),
            };
        }
        // The wait ended on a SETUP packet, a reset or the host's silence.
        self.retire(dir, length, self.event(dir).unwrap_or(Error::Timeout))
    }

    /// Wait for one OUT packet. Zero means an idle link or a pending
    /// SETUP packet: the queue is confirmed idle, so the next poll can
    /// prime again.
    pub fn receive(&mut self, out: &mut [u8; MAX_PACKET]) -> Result<usize, Error> {
        let n = match self.transfer(Direction::Out, &[], self.packet) {
            // A host can leave a configured link idle or switch to EP0.
            Err(Error::Timeout | Error::SetupPending) => return Ok(0),
            result => result?,
        };
        if !self.queues.copy_out(&mut out[..n]) {
            self.failed = true;
            return Err(Error::Transfer);
        }
        Ok(n)
    }

    /// A reply that fills a packet ends with a zero-length packet. The
    /// queue heads disable the automatic one.
    pub fn send(&mut self, reply: &[u8]) -> Result<(), Error> {
        self.transfer(Direction::In, reply, reply.len())
            .map(|_| ())?;
        if reply.len() == self.packet {
            self.transfer(Direction::In, &[], 0).map(|_| ())
        } else {
            Ok(())
        }
    }
}
