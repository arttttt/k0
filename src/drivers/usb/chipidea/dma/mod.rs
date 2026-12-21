//! One exclusive, DMA-visible page. Queue heads are adjacent and indexed
//! by endpoint and direction. Descriptors and packets use separate lines.
use super::{ACTIVE, Direction, IOC, Queues, REMAINING};
use core::ops::Range;

pub const PAGE: usize = 4096;
const LINE: usize = 64;
const LANES: usize = 4;
const HEAD_NEXT: usize = 8;
const HEAD_STATUS: usize = 12;
const SETUP: usize = 40;
const TERMINATE: u32 = 1;
const SETUP_INTERRUPT: u32 = 1 << 15;
const DISABLE_AUTO_ZLP: u32 = 1 << 29;
const TOKEN: usize = 4;
const BUFFER: usize = 8;
const CONTROL_PACKET: usize = 64;
const MAX_PACKET: usize = 512;
const DESC_BASE: usize = LANES * LINE;
const DATA_BASE: usize = 2 * LANES * LINE;
const _: () = assert!(DATA_BASE + LANES * MAX_PACKET <= PAGE);

/// The port reserves one contiguous page outside all live RAM ranges.
/// Only the grant accesses the mapping. publish and acquire include DMA
/// barriers and any cache maintenance. quarantine survives dropping a
/// queue and prevents another grant until hardware reset.
pub trait Page {
    fn address(&self) -> u64;
    fn aperture(&self) -> Range<u64>;
    fn connected(&self) -> bool;
    fn write(&mut self, offset: usize, data: &[u8]);
    fn read(&self, offset: usize, data: &mut [u8]);
    fn publish(&mut self, bytes: Range<usize>);
    fn acquire(&mut self, bytes: Range<usize>);
    fn quarantine(&mut self);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Control,
    Bulk,
}
impl Endpoint {
    fn index(self, dir: Direction) -> usize {
        usize::from(self == Self::Bulk) * 2 + usize::from(dir == Direction::In)
    }
}

pub struct Ring<'a, P: Page> {
    page: &'a mut P,
    base: u32,
    packet: usize,
    active: [bool; LANES],
    received: usize,
    failed: bool,
}
impl<P: Page> Drop for Ring<'_, P> {
    fn drop(&mut self) {
        if self.active.contains(&true) && !self.failed {
            self.page.quarantine();
        }
    }
}

impl<'a, P: Page> Ring<'a, P> {
    /// The port must hold the controller stopped while installing heads.
    pub fn new(page: &'a mut P, packet: usize) -> Option<Self> {
        let start = page.address();
        let base = u32::try_from(start).ok()?;
        let aperture = page.aperture();
        if base == 0
            || !start.is_multiple_of(PAGE as u64)
            || start < aperture.start
            || start + PAGE as u64 > aperture.end
            || !matches!(packet, CONTROL_PACKET | MAX_PACKET)
            || !page.connected()
        {
            return None;
        }
        let mut ring = Self {
            page,
            base,
            packet,
            active: [false; LANES],
            received: 0,
            failed: false,
        };
        for offset in (0..PAGE).step_by(LINE) {
            ring.page.write(offset, &[0; LINE]);
        }
        for ep in [Endpoint::Control, Endpoint::Bulk] {
            for dir in [Direction::Out, Direction::In] {
                let head = ep.index(dir) * LINE;
                let setup = if ep == Endpoint::Control && dir == Direction::Out {
                    SETUP_INTERRUPT
                } else {
                    0
                };
                ring.word(
                    head,
                    ((ring.size(ep) as u32) << 16) | DISABLE_AUTO_ZLP | setup,
                );
                ring.word(head + HEAD_NEXT, TERMINATE);
            }
        }
        ring.page.publish(0..PAGE);
        Some(ring)
    }

    pub fn list_address(&self) -> u32 {
        self.base
    }
    fn word(&mut self, offset: usize, value: u32) {
        self.page.write(offset, &value.to_le_bytes());
    }
    pub(super) fn idle(&self) -> bool {
        !self.active.contains(&true)
    }
    pub(super) fn cleared(&mut self) {
        self.active.fill(false);
        self.received = 0;
    }
    /// Mark one lane idle after a confirmed flush.
    pub(super) fn retire(&mut self, ep: Endpoint, dir: Direction) {
        self.active[ep.index(dir)] = false;
        if ep == Endpoint::Bulk && dir == Direction::Out {
            self.received = 0;
        }
    }
    pub(super) fn size(&self, ep: Endpoint) -> usize {
        if ep == Endpoint::Control {
            CONTROL_PACKET
        } else {
            self.packet
        }
    }
    /// Read under the controller's setup tripwire.
    pub fn setup_packet(&mut self) -> Option<[u8; 8]> {
        if !self.connected() {
            return None;
        }
        self.page.acquire(0..LINE);
        let mut bytes = [0; 8];
        self.page.read(SETUP, &mut bytes);
        Some(bytes)
    }
    pub(super) fn enqueue(
        &mut self,
        ep: Endpoint,
        dir: Direction,
        token: u32,
        data: &[u8],
    ) -> bool {
        let lane = ep.index(dir);
        let count = ((token >> 16) & REMAINING) as usize;
        if !self.connected()
            || self.active[lane]
            || count > self.size(ep)
            || token != ((count as u32) << 16) | IOC | ACTIVE
            || data.len() != if dir == Direction::Out { 0 } else { count }
        {
            return false;
        }
        let head = lane * LINE;
        let descriptor = DESC_BASE + lane * LINE;
        let packet = DATA_BASE + lane * MAX_PACKET;
        if ep == Endpoint::Bulk && dir == Direction::Out {
            if count != self.packet {
                return false;
            }
            self.received = 0;
        }
        self.page.write(packet, data);
        self.page.publish(packet..packet + self.size(ep));
        self.word(descriptor, TERMINATE);
        self.word(descriptor + TOKEN, token);
        self.word(descriptor + BUFFER, self.base + packet as u32);
        self.page.publish(descriptor..descriptor + LINE);
        self.page.acquire(head..head + LINE);
        self.word(head + HEAD_NEXT, self.base + descriptor as u32);
        self.word(head + HEAD_STATUS, 0);
        self.active[lane] = true;
        self.page.publish(head..head + LINE);
        true
    }
    pub(super) fn finish(&mut self, ep: Endpoint, dir: Direction) -> u32 {
        let lane = ep.index(dir);
        if self.failed || !self.active[lane] {
            return ACTIVE;
        }
        let desc = DESC_BASE + lane * LINE;
        self.page.acquire(desc..desc + LINE);
        let mut bytes = [0; 4];
        self.page.read(desc + TOKEN, &mut bytes);
        let status = u32::from_le_bytes(bytes);
        if status & ACTIVE == 0 {
            self.active[lane] = false;
            if dir == Direction::Out {
                let packet = DATA_BASE + lane * MAX_PACKET;
                self.page.acquire(packet..packet + self.size(ep));
                if ep == Endpoint::Bulk && status & 0xff == 0 {
                    self.received = self
                        .packet
                        .saturating_sub(((status >> 16) & REMAINING) as usize);
                }
            }
        }
        status
    }
}
impl<P: Page> Queues for Ring<'_, P> {
    fn connected(&self) -> bool {
        !self.failed && self.page.connected()
    }
    fn submit(&mut self, dir: Direction, token: u32, data: &[u8]) -> bool {
        self.enqueue(Endpoint::Bulk, dir, token, data)
    }
    fn completion(&mut self, dir: Direction) -> u32 {
        self.finish(Endpoint::Bulk, dir)
    }
    /// A length other than the received packet yields zeros and False,
    /// so the caller cannot mistake missing bytes for a command.
    fn copy_out(&self, data: &mut [u8]) -> bool {
        let lane = Endpoint::Bulk.index(Direction::Out);
        if self.failed || self.active[lane] || data.len() > self.received {
            data.fill(0);
            return false;
        }
        self.page.read(DATA_BASE + lane * MAX_PACKET, data);
        true
    }
    fn flushed(&mut self, dir: Direction) {
        self.retire(Endpoint::Bulk, dir);
    }
    fn quarantine(&mut self) {
        self.failed = true;
        self.page.quarantine();
    }
}

#[cfg(test)]
mod tests;
