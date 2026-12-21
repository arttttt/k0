//! Poll a port with an installed endpoint list. The board owns controller
//! start/stop and the DMA grant. The port observes VBUS through the
//! presence callback and the link speed after a bus reset.
use super::{
    dma::{Endpoint, Page, Ring},
    *,
};

/// HOSTPC1_DEVLC in device mode, TRM 19.13.1.30 at 0x1b4.
const SPEED: usize = 0x84;
const USB_STATUS: usize = 0x04;
// PORTSC1.PR stays set while the host is resetting this port.
const PORT_STATUS: usize = 0x44;
const PORT_RESET: u32 = 1 << 8;
const EP0: usize = 0xec;
const SPEED_SHIFT: u32 = 25;
const SPEED_MASK: u32 = 3;
const FULL_SPEED: u32 = 0;
const HIGH_SPEED: u32 = 2;
/// ENDPTSETUPSTAT. Bit 0 is EP0.
const SETUP_STATUS: usize = 0xd8;
// USBSTS.URI reports reset. PCI signals the subsequent port change.
const PORT_CHANGE: u32 = 1 << 2;
const RESET: u32 = 1 << 6;
/// USBCMD.SUTW: setup packet tripwire, TRM 19.13.1.18.
const TRIPWIRE: u32 = 1 << 13;
const ADDRESS_SHIFT: u32 = 25;
// ENDPTCTRL1, TRM 19.13.1.41.
const RX_STALL: u32 = 1;
const TX_STALL: u32 = 1 << 16;
/// Writing one restarts the data PID sequence at DATA0.
const RX_TOGGLE: u32 = 1 << 6;
const TX_TOGGLE: u32 = 1 << 22;
const CLEAR_TOGGLES: u32 = RX_TOGGLE | TX_TOGGLE;
const STALL: u32 = RX_STALL | TX_STALL;
const CONTROL_PAIR: u32 = 1 | (1 << 16);
const DATA_PAIR: u32 = CONTROL_PAIR << 1;
const OWNED: u32 = CONTROL_PAIR | DATA_PAIR;
/// USB 2.0 9.2.6.1 gives the host 500 ms for a control stage.
/// Timer::wait bounds one poll to 100 ms.
const STAGE_WAITS: usize = 5;
const ENDPOINTS: [Endpoint; 2] = [Endpoint::Control, Endpoint::Bulk];
use crate::drivers::usb::{BULK_IN, BULK_OUT, Speed};

pub(super) fn pending(regs: &impl Registers) -> Option<Error> {
    if regs.read(USB_STATUS) & RESET != 0 {
        Some(Error::Reset)
    } else if regs.read(SETUP_STATUS) & 1 != 0 {
        Some(Error::SetupPending)
    } else {
        None
    }
}

/// How a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The caller must stop the controller. The host sees a disconnect
    /// and a later start connects the device again.
    Released,
    /// A bus reset arrived. The address is lost and the host enumerates
    /// again; the link stays usable.
    Reset,
}

pub struct Link<'a, 'p, R, T, P: Page> {
    regs: &'a mut R,
    timer: &'a T,
    ring: &'a mut Ring<'p, P>,
    presence: &'a dyn Presence,
    closed: bool,
}

impl<'a, 'p, R: Registers, T: Timer, P: Page> Link<'a, 'p, R, T, P> {
    /// The caller has installed the endpoint list and started the
    /// controller. Only device::with_device constructs a link.
    pub(super) fn start(
        regs: &'a mut R,
        timer: &'a T,
        ring: &'a mut Ring<'p, P>,
        presence: &'a dyn Presence,
    ) -> Self {
        Self {
            regs,
            timer,
            ring,
            presence,
            closed: false,
        }
    }

    /// Hand the borrows back after the last exchange.
    pub(super) fn release(self) -> (&'a mut R, &'a mut Ring<'p, P>) {
        (self.regs, self.ring)
    }

    /// Maximum packet size the endpoint list was built for.
    pub fn packet(&self) -> usize {
        self.ring.size(Endpoint::Bulk)
    }

    /// True while the DMA page is usable and the cable supplies VBUS.
    pub fn present(&self) -> bool {
        !self.closed && self.link()
    }

    fn link(&self) -> bool {
        self.ring.connected() && self.presence.present()
    }

    /// Wait for the port change before sampling the negotiated speed.
    pub fn speed(&mut self) -> Result<Speed, Error> {
        if !self.timer.wait(|| {
            !self.link()
                || (self.regs.read(USB_STATUS) & PORT_CHANGE != 0
                    && self.regs.read(PORT_STATUS) & PORT_RESET == 0)
        }) {
            return Err(Error::Timeout);
        }
        if !self.link() {
            return Err(Error::Disconnected);
        }
        self.regs.write(USB_STATUS, PORT_CHANGE);
        match (self.regs.read(SPEED) >> SPEED_SHIFT) & SPEED_MASK {
            FULL_SPEED => Ok(Speed::Full),
            HIGH_SPEED => Ok(Speed::High),
            _ => Err(Error::Unavailable),
        }
    }

    /// One bulk exchange at a time. The controller observes SETUP and
    /// reset events while it is borrowed.
    pub fn bulk(&mut self) -> Result<Controller<'_, R, T, Ring<'p, P>>, Error> {
        if self.closed || !self.ring.connected() {
            return Err(Error::Disconnected);
        }
        let packet = self.packet();
        Controller::claim(self.regs, self.timer, self.ring, packet, self.presence)
    }

    /// Stop the selected queues after a confirmed flush.
    fn flush(&mut self, mask: u32, endpoints: &[Endpoint]) -> Result<(), Error> {
        self.regs.write(FLUSH, mask);
        if !self.timer.wait(|| {
            [PRIME, FLUSH, STATUS]
                .into_iter()
                .all(|off| self.regs.read(off) & mask == 0)
        }) {
            self.ring.quarantine();
            return Err(Error::Quarantined);
        }
        self.regs.write(COMPLETE, mask);
        for ep in endpoints {
            for dir in [Direction::Out, Direction::In] {
                self.ring.retire(*ep, dir);
            }
        }
        Ok(())
    }

    /// End every transfer of this connection and disable EP1. The caller
    /// must stop the controller after Ended::Released; a later start
    /// connects the device again.
    pub fn stop(&mut self) -> Result<Ended, Error> {
        self.regs.write(EP1, 0);
        self.flush(OWNED, &ENDPOINTS)?;
        if self.regs.read(USB_STATUS) & RESET != 0 {
            self.regs.write(SETUP_STATUS, 1);
            self.regs.write(USB_STATUS, RESET);
            return Ok(Ended::Reset);
        }
        // The host keeps its address until the controller stops. This
        // link must never answer there again.
        self.closed = true;
        self.regs.write(ADDRESS, 0);
        Ok(Ended::Released)
    }

    /// One SETUP packet, or None while EP0 stays idle. SetupPending means
    /// a newer SETUP packet replaced the one just read.
    pub fn setup(&mut self) -> Result<Option<[u8; 8]>, Error> {
        if !self.present() {
            return Err(Error::Disconnected);
        }
        match pending(self.regs) {
            None => return Ok(None),
            Some(Error::SetupPending) => {}
            Some(e) => return Err(e),
        }
        self.regs.write(SETUP_STATUS, 1);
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
        if let Some(reason) = pending(self.regs) {
            return Err(reason);
        }
        packet.map(Some).ok_or(Error::Disconnected)
    }

    fn control(&mut self, dir: Direction, bytes: &[u8]) -> Result<(), Error> {
        if let Some(reason) = pending(self.regs) {
            return Err(reason);
        }
        let mask = dir.bit() >> 1;
        if bytes.len() > self.ring.size(Endpoint::Control) {
            return Err(Error::Length);
        }
        if [PRIME, FLUSH, STATUS, COMPLETE]
            .into_iter()
            .any(|offset| self.regs.read(offset) & mask != 0)
        {
            return Err(Error::Busy);
        }
        let token = ((bytes.len() as u32) << 16) | IOC | ACTIVE;
        if !self.ring.enqueue(Endpoint::Control, dir, token, bytes) {
            return Err(Error::Busy);
        }
        self.regs.write(PRIME, mask);
        // A newer SETUP packet supersedes the transfer at once. A host
        // that is merely slow may still finish the stage in time.
        let done = (0..STAGE_WAITS).any(|_| {
            self.timer.wait(|| {
                !self.link() || pending(self.regs).is_some() || self.regs.read(COMPLETE) & mask != 0
            })
        });
        if !self.link() {
            return Err(Error::Disconnected);
        }
        // A new SETUP can be visible together with the preceding status ACK.
        // Consume a completed status before servicing that next request.
        if let Some(reason) = pending(self.regs)
            && (reason == Error::Reset || self.regs.read(COMPLETE) & mask == 0)
        {
            return Err(reason);
        }
        if !done {
            return Err(Error::Timeout);
        }
        let token = self.ring.finish(Endpoint::Control, dir);
        if token & ((REMAINING << 16) | 0xff) != 0
            || [PRIME, STATUS]
                .into_iter()
                .any(|off| self.regs.read(off) & mask != 0)
        {
            return Err(Error::Transfer);
        }
        self.regs.write(COMPLETE, mask);
        Ok(())
    }

    /// Control reads of up to one packet and no-data writes. A failed
    /// transfer retires EP0 only; EP1, the address and the configuration
    /// stay as they are.
    pub fn reply(&mut self, data: &[u8]) -> Result<(), Error> {
        let result = if data.is_empty() {
            self.control(Direction::In, &[])
        } else {
            self.control(Direction::In, data)
                .and_then(|_| self.control(Direction::Out, &[]))
        };
        if result.is_err() {
            self.flush(CONTROL_PAIR, &[Endpoint::Control])?;
        }
        result
    }

    /// Complete the status stage and only then apply the address.
    pub fn address(&mut self, address: u8) -> Result<(), Error> {
        if address > 127 {
            return Err(Error::Unavailable);
        }
        self.reply(&[])?;
        if pending(self.regs) == Some(Error::Reset) {
            return Err(Error::Reset);
        }
        self.regs
            .write(ADDRESS, u32::from(address) << ADDRESS_SHIFT);
        Ok(())
    }

    /// Enable or quiesce EP1 before acknowledging a configuration.
    pub fn configure(&mut self, packet: Option<usize>) -> Result<(), Error> {
        self.regs.write(EP1, 0);
        self.flush(DATA_PAIR, &[Endpoint::Bulk])?;
        if let Some(size) = packet {
            if size != self.packet() || !self.ring.connected() {
                return Err(Error::Unavailable);
            }
            if let Some(reason) = pending(self.regs) {
                return Err(reason);
            }
            self.regs.write(EP1, CONTROL | CLEAR_TOGGLES);
            if self.regs.read(EP1) & MASK != CONTROL {
                return Err(Error::Unavailable);
            }
        }
        Ok(())
    }

    /// Stall EP0 until the next SETUP packet.
    pub fn stall(&mut self) {
        let reg = EP0;
        self.regs.write(reg, self.regs.read(reg) | STALL);
    }

    /// The stall bit and the data toggle reset bit of one bulk direction.
    fn direction(endpoint: u8) -> Option<(u32, u32)> {
        match endpoint {
            BULK_OUT => Some((RX_STALL, RX_TOGGLE)),
            BULK_IN => Some((TX_STALL, TX_TOGGLE)),
            _ => None,
        }
    }

    /// Halt state of one bulk endpoint address.
    pub fn halted(&self, endpoint: u8) -> Result<bool, Error> {
        let (stall, _) = Self::direction(endpoint).ok_or(Error::Unavailable)?;
        Ok(self.regs.read(EP1) & stall != 0)
    }

    /// USB 2.0 9.4.5: clearing a halt also resets the data toggle to DATA0.
    pub fn clear_halt(&mut self, endpoint: u8) -> Result<(), Error> {
        let (stall, toggle) = Self::direction(endpoint).ok_or(Error::Unavailable)?;
        let busy = if endpoint == BULK_IN {
            Direction::In.bit()
        } else {
            Direction::Out.bit()
        };
        if [PRIME, FLUSH, STATUS, COMPLETE]
            .into_iter()
            .any(|off| self.regs.read(off) & busy != 0)
        {
            return Err(Error::Busy);
        }
        self.regs
            .write(EP1, (self.regs.read(EP1) & !stall) | toggle);
        if self.regs.read(EP1) & stall != 0 {
            return Err(Error::Transfer);
        }
        Ok(())
    }

    /// USB 2.0 9.4.5: halt one bulk endpoint until the host clears it.
    pub fn halt(&mut self, endpoint: u8) -> Result<(), Error> {
        let (stall, _) = Self::direction(endpoint).ok_or(Error::Unavailable)?;
        self.regs.write(EP1, self.regs.read(EP1) | stall);
        if self.regs.read(EP1) & stall == 0 {
            return Err(Error::Transfer);
        }
        Ok(())
    }
}
