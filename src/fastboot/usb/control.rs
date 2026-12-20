//! Standard device requests for one Fastboot interface. The controller
//! supplies link speed and owns the control transfer status handshake.
use super::{Bulk, Exit, Failure, Session, interface, step};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Full,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Address(u8),
    Configuration(u8),
}

pub trait EndpointZero {
    type Error;
    /// Finish data and status stages or report a lost connection.
    fn reply(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
    /// Complete the status stage and only then apply the address.
    fn address(&mut self, address: u8) -> Result<(), Self::Error>;
    /// Enable or quiesce EP1 before acknowledging configuration.
    /// A failed quiesce must quarantine DMA until controller reset.
    fn configure(&mut self, speed: Option<Speed>) -> Result<(), Self::Error>;
    fn stall(&mut self) -> Result<(), Self::Error>;
}
pub struct Device<'a> {
    protocol: Session<'a>,
    speed: Speed,
    address: u8,
    configured: bool,
    vendor: u16,
    product: u16,
    serial: &'a str,
}
impl<'a> Device<'a> {
    /// USB identifiers are assigned by the port. No default VID/PID.
    pub fn new(
        protocol: Session<'a>,
        speed: Speed,
        vendor: u16,
        product: u16,
        serial: &'a str,
    ) -> Option<Self> {
        if matches!(vendor, 0 | u16::MAX)
            || serial.is_empty()
            || serial.len() > 30
            || !serial.bytes().all(|c| c.is_ascii_alphanumeric())
        {
            return None;
        }
        Some(Self {
            protocol,
            speed,
            address: 0,
            configured: false,
            vendor,
            product,
            serial,
        })
    }
    /// Invalidate the old address and every download. The caller must
    /// stop physical queues before accepting packets at the new speed.
    pub fn reset(&mut self, speed: Speed) {
        self.speed = speed;
        self.address = 0;
        self.configured = false;
        self.protocol.disconnect();
    }
    fn descriptor(&self, value: u16, index: u16, out: &mut [u8; 64]) -> Option<usize> {
        let kind = (value >> 8) as u8;
        let number = value as u8;
        if kind != 3 && (index != 0 || number != 0) {
            return None;
        }
        match kind {
            1 => {
                let [vl, vh] = self.vendor.to_le_bytes();
                let [pl, ph] = self.product.to_le_bytes();
                out[..18]
                    .copy_from_slice(&[18, 1, 0, 2, 0, 0, 0, 64, vl, vh, pl, ph, 0, 1, 0, 1, 2, 1]);
                Some(18)
            }
            2 | 7 => {
                let high = (self.speed == Speed::High) ^ (kind == 7);
                out[..9].copy_from_slice(&[9, kind, 32, 0, 1, 1, 0, 0x80, 50]);
                out[9..32].copy_from_slice(&interface(high));
                Some(32)
            }
            3 if number == 0 && index == 0 => {
                out[..4].copy_from_slice(&[4, 3, 9, 4]);
                Some(4)
            }
            3 if index == 0x409 => {
                let text = match number {
                    1 => "k0 Fastboot",
                    2 => self.serial,
                    _ => return None,
                };
                let len = 2 + text.len() * 2;
                out[0] = len as u8;
                out[1] = 3;
                for (unit, c) in out[2..len]
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(text.encode_utf16())
                {
                    unit.copy_from_slice(&c.to_le_bytes());
                }
                Some(len)
            }
            6 => {
                out[..10].copy_from_slice(&[10, 6, 0, 2, 0, 0, 0, 64, 1, 0]);
                Some(10)
            }
            _ => None,
        }
    }

    pub fn setup<E: EndpointZero>(&mut self, ep: &mut E, request: [u8; 8]) -> Result<(), E::Error> {
        let result = self.handle_setup(ep, request);
        if result.is_err() {
            self.reset(self.speed);
            // The controller may already have enabled EP1 before EP0
            // lost the status handshake. A stop failure takes priority.
            ep.configure(None)?;
        }
        result
    }
    fn handle_setup<E: EndpointZero>(
        &mut self,
        ep: &mut E,
        request: [u8; 8],
    ) -> Result<(), E::Error> {
        let [kind, op, vl, vh, il, ih, ll, lh] = request;
        let value = u16::from_le_bytes([vl, vh]);
        let index = u16::from_le_bytes([il, ih]);
        let length = u16::from_le_bytes([ll, lh]);
        let mut out = [0; 64];
        let change = match (kind, op, value, index, length) {
            (0x80, 6, _, _, 1..) => {
                let Some(n) = self.descriptor(value, index, &mut out) else {
                    return ep.stall();
                };
                return ep.reply(&out[..n.min(usize::from(length))]);
            }
            (0x80, 0, 0, 0, 2) => return ep.reply(&[0, 0]),
            (0x80, 8, 0, 0, 1) => return ep.reply(&[u8::from(self.configured)]),
            (0x81, 10, 0, 0, 1) if self.configured => return ep.reply(&[0]),
            (0, 5, 0..=127, 0, 0) if !self.configured => Change::Address(vl),
            (0, 9, 0..=1, 0, 0) if self.address != 0 => Change::Configuration(vl),
            _ => return ep.stall(),
        };
        match change {
            Change::Address(address) => {
                ep.address(address)?;
                self.address = address;
            }
            Change::Configuration(config) => {
                self.configured = false;
                self.protocol.disconnect();
                ep.configure((config == 1).then_some(self.speed))?;
                ep.reply(&[])?;
                self.configured = config == 1;
            }
        }
        Ok(())
    }
    pub fn transfer<B: Bulk>(
        &mut self,
        bus: &mut B,
        stage: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Option<Exit>, Failure<B::Error>> {
        if !self.configured {
            return Err(Failure::Unconfigured);
        }
        let outcome = step(bus, &mut self.protocol, stage);
        if !matches!(outcome, Ok(None)) {
            self.reset(self.speed);
        }
        outcome
    }
}

use crate::drivers::{
    Registers, Timer,
    usb::chipidea::{Error, dma::Page, link::Link},
};

impl Speed {
    fn packet(self) -> usize {
        match self {
            Self::Full => 64,
            Self::High => 512,
        }
    }
}

impl<R: Registers, T: Timer, P: Page> EndpointZero for Link<'_, '_, R, T, P> {
    type Error = Error;
    fn reply(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.reply(bytes)
    }
    fn address(&mut self, address: u8) -> Result<(), Error> {
        self.address(address)
    }
    fn configure(&mut self, speed: Option<Speed>) -> Result<(), Error> {
        self.configure(speed.map(Speed::packet))
    }
    fn stall(&mut self) -> Result<(), Error> {
        self.stall();
        Ok(())
    }
}

impl Device<'_> {
    /// Service a setup request or one bulk packet. An error revokes all
    /// downloads and requires the port to check the link before reuse.
    pub fn service<R: Registers, T: Timer, P: Page>(
        &mut self,
        port: &mut Link<'_, '_, R, T, P>,
        stage: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Option<Exit>, Failure<Error>> {
        let result = (|| {
            if self.speed.packet() != port.packet() {
                return Err(Failure::Transport(Error::Unavailable));
            }
            if let Some(request) = port.setup().map_err(Failure::Transport)? {
                self.setup(port, request).map_err(Failure::Transport)?;
                return Ok(None);
            }
            if !self.configured {
                return Ok(None);
            }
            let mut bus = port.bulk().map_err(Failure::Transport)?;
            let action = self.transfer(&mut bus, stage)?;
            if port.reset_pending() {
                return Err(Failure::Transport(Error::Reset));
            }
            Ok(action)
        })();
        if !matches!(result, Ok(None)) {
            self.reset(self.speed);
            port.stop().map_err(Failure::Transport)?;
        }
        result
    }
}
