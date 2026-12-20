//! Poll a port with an installed endpoint list. The board owns controller
//! start/stop, the speed negotiated by the PHY and the DMA grant.
use super::{
    dma::{Endpoint, Page, Ring},
    *,
};

const COMMAND: usize = 0;
const USB_STATUS: usize = 4;
const ADDRESS: usize = 0x14;
const LIST: usize = 0x18;
const SETUP_DISTANCE: usize = 4;
const EP0: usize = EP1 - 4;
const RESET: u32 = 1 << 6;
const TRIPWIRE: u32 = 1 << 13;
const ADDRESS_SHIFT: u32 = 25;
const CLEAR_TOGGLES: u32 = (1 << 6) | (1 << 22);
const STALL: u32 = 1 | (1 << 16);
const CONTROL_PAIR: u32 = 1 | (1 << 16);
const DATA_PAIR: u32 = CONTROL_PAIR << 1;
const OWNED: u32 = CONTROL_PAIR | DATA_PAIR;

pub(super) fn pending(regs: &impl Registers, base: usize) -> Option<Error> {
    if regs.read(USB_STATUS) & RESET != 0 {
        Some(Error::Reset)
    } else if regs.read(base - SETUP_DISTANCE) & 1 != 0 {
        Some(Error::SetupPending)
    } else {
        None
    }
}

pub struct Link<'a, 'p, R, T, P: Page> {
    regs: &'a mut R,
    timer: &'a T,
    ring: &'a mut Ring<'p, P>,
    layout: Layout,
    base: usize,
}

impl<'a, 'p, R: Registers, T: Timer, P: Page> Link<'a, 'p, R, T, P> {
    pub fn claim(
        regs: &'a mut R,
        timer: &'a T,
        ring: &'a mut Ring<'p, P>,
        layout: Layout,
    ) -> Result<Self, Error> {
        if !ring.connected() || regs.read(LIST) != ring.list_address() {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            regs,
            timer,
            ring,
            layout,
            base: layout.prime(),
        })
    }

    pub fn packet(&self) -> usize {
        self.ring.size(Endpoint::Bulk)
    }

    pub fn bulk(&mut self) -> Result<Controller<'_, R, T, Ring<'p, P>>, Error> {
        let packet = self.packet();
        let mut bus = Controller::claim(self.regs, self.timer, self.ring, self.layout, packet)?;
        bus.observe_events = true;
        Ok(bus)
    }

    fn flush(&mut self, mask: u32) -> Result<(), Error> {
        self.regs.write(self.base + FLUSH, mask);
        if !self.timer.wait(|| {
            [PRIME, FLUSH, STATUS]
                .iter()
                .all(|off| self.regs.read(self.base + off) & mask == 0)
        }) {
            self.ring.quarantine();
            return Err(Error::Quarantined);
        }
        self.regs.write(self.base + COMPLETE, mask);
        if mask == OWNED {
            self.ring.cleared();
        } else {
            for dir in [Direction::Out, Direction::In] {
                self.ring.flushed(dir);
            }
        }
        Ok(())
    }

    /// The caller must revoke its session before polling for new requests.
    /// After reset, wait for the port to settle and renegotiate speed.
    pub fn reset_pending(&self) -> bool {
        self.regs.read(USB_STATUS) & RESET != 0
    }

    pub fn stop(&mut self) -> Result<(), Error> {
        self.regs.write(self.base + EP1, 0);
        self.flush(OWNED)?;
        self.regs.write(ADDRESS, 0);
        if self.regs.read(USB_STATUS) & RESET != 0 {
            self.regs.write(self.base - SETUP_DISTANCE, 1);
            self.regs.write(USB_STATUS, RESET);
        }
        Ok(())
    }

    pub fn setup(&mut self) -> Result<Option<[u8; 8]>, Error> {
        if !self.ring.connected() {
            return Err(Error::Disconnected);
        }
        match pending(self.regs, self.base) {
            None => return Ok(None),
            Some(Error::SetupPending) => {}
            Some(e) => return Err(e),
        }
        let status = self.base - SETUP_DISTANCE;
        self.regs.write(status, 1);
        let mut packet = None;
        let stable = self.timer.wait(|| {
            self.regs.write(COMMAND, self.regs.read(COMMAND) | TRIPWIRE);
            packet = self.ring.setup_packet();
            self.regs.read(COMMAND) & TRIPWIRE != 0
        });
        self.regs
            .write(COMMAND, self.regs.read(COMMAND) & !TRIPWIRE);
        if !stable {
            return Err(Error::Timeout);
        }
        if let Some(reason) = pending(self.regs, self.base) {
            return Err(reason);
        }
        packet.map(Some).ok_or(Error::Disconnected)
    }

    fn control(&mut self, dir: Direction, bytes: &[u8]) -> Result<(), Error> {
        if let Some(reason) = pending(self.regs, self.base) {
            return Err(reason);
        }
        let mask = dir.bit() >> 1;
        if bytes.len() > self.ring.size(Endpoint::Control) {
            return Err(Error::Length);
        }
        if [PRIME, FLUSH, STATUS, COMPLETE]
            .iter()
            .any(|offset| self.regs.read(self.base + offset) & mask != 0)
        {
            return Err(Error::Busy);
        }
        let token = ((bytes.len() as u32) << 16) | IOC | ACTIVE;
        if !self.ring.enqueue(Endpoint::Control, dir, token, bytes) {
            return Err(Error::Busy);
        }
        self.regs.write(self.base + PRIME, mask);
        let done = self.timer.wait(|| {
            !self.ring.connected()
                || pending(self.regs, self.base).is_some()
                || self.regs.read(self.base + COMPLETE) & mask != 0
        });
        if !self.ring.connected() {
            return Err(Error::Disconnected);
        }
        if let Some(reason) = pending(self.regs, self.base) {
            return Err(reason);
        }
        if !done {
            return Err(Error::Timeout);
        }
        let token = self.ring.finish(Endpoint::Control, dir);
        if token & ((REMAINING << 16) | 0xff) != 0
            || [PRIME, STATUS]
                .iter()
                .any(|off| self.regs.read(self.base + off) & mask != 0)
        {
            return Err(Error::Transfer);
        }
        self.regs.write(self.base + COMPLETE, mask);
        Ok(())
    }

    /// Only control reads of up to one packet and no-data writes are supported.
    pub fn reply(&mut self, data: &[u8]) -> Result<(), Error> {
        let result = if data.is_empty() {
            self.control(Direction::In, &[])
        } else {
            self.control(Direction::In, data)
                .and_then(|_| self.control(Direction::Out, &[]))
        };
        if result.is_err() {
            self.flush(OWNED)?;
        }
        result
    }

    pub fn address(&mut self, address: u8) -> Result<(), Error> {
        if address > 127 {
            return Err(Error::Unavailable);
        }
        self.reply(&[])?;
        if let Some(reason) = pending(self.regs, self.base) {
            return Err(reason);
        }
        self.regs
            .write(ADDRESS, u32::from(address) << ADDRESS_SHIFT);
        Ok(())
    }

    pub fn configure(&mut self, packet: Option<usize>) -> Result<(), Error> {
        self.regs.write(self.base + EP1, 0);
        self.flush(DATA_PAIR)?;
        if let Some(size) = packet {
            if size != self.packet() || !self.ring.connected() {
                return Err(Error::Unavailable);
            }
            if let Some(reason) = pending(self.regs, self.base) {
                return Err(reason);
            }
            self.regs.write(self.base + EP1, CONTROL | CLEAR_TOGGLES);
            if self.regs.read(self.base + EP1) & MASK != CONTROL {
                return Err(Error::Unavailable);
            }
        }
        Ok(())
    }

    pub fn stall(&mut self) {
        let reg = self.base + EP0;
        self.regs.write(reg, self.regs.read(reg) | STALL);
    }
}
