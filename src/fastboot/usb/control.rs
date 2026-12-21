//! Standard device requests for one Fastboot interface. The port owns
//! EP0, the bulk queues, the link speed and cable presence.
use super::{Bulk, Failure, Port, Session, Step, interface, step};

// USB 2.0 chapter 9 encodings.
const IN: u8 = 0x80;
const TYPE: u8 = 0x60;
const RECIPIENT: u8 = 0x1f;
const STANDARD: u8 = 0x00;
const TO_DEVICE: u8 = 0x00;
const TO_INTERFACE: u8 = 0x01;
const TO_ENDPOINT: u8 = 0x02;
const GET_STATUS: u8 = 0x00;
const CLEAR_FEATURE: u8 = 0x01;
const SET_FEATURE: u8 = 0x03;
const SET_ADDRESS: u8 = 0x05;
const GET_DESCRIPTOR: u8 = 0x06;
const GET_CONFIGURATION: u8 = 0x08;
const SET_CONFIGURATION: u8 = 0x09;
const GET_INTERFACE: u8 = 0x0a;
const SET_INTERFACE: u8 = 0x0b;
const DEVICE_DESCRIPTOR: u8 = 0x01;
const CONFIGURATION_DESCRIPTOR: u8 = 0x02;
const STRING_DESCRIPTOR: u8 = 0x03;
const DEVICE_QUALIFIER: u8 = 0x06;
const OTHER_SPEED_DESCRIPTOR: u8 = 0x07;
const ENDPOINT_HALT: u16 = 0;
const STATUS_LENGTH: usize = 2;
const LANGUAGE: u16 = 0x0409;
const MAXIMUM_ADDRESS: u16 = 127;
const FIRST_CONFIGURATION: u16 = 1;
const DEFAULT_ALTERNATE: u16 = 0;
const PRODUCT_STRING: u8 = 1;
const SERIAL_STRING: u8 = 2;
/// The only bulk endpoints the interface owns.
const BULK_OUT: u8 = 0x01;
const BULK_IN: u8 = 0x81;
const EP0_PACKET: usize = 64;
const FULL_SPEED_PACKET: usize = 64;
const HIGH_SPEED_PACKET: usize = 512;
const DEVICE_HEADER: usize = 18;
const CONFIGURATION_HEADER: usize = 9;
const CONFIGURATION_TOTAL: usize = 32;
const USB_VERSION: [u8; 2] = [0, 2];
const DEVICE_RELEASE: [u8; 2] = [0, 1];
const CONFIGURATIONS: u8 = 1;
const BUS_POWERED: u8 = 0x80;
/// bMaxPower counts units of 2 mA.
const POWER_UNIT_MA: u8 = 2;
const MAXIMUM_CURRENT_MA: u8 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Full,
    High,
}
impl Speed {
    pub fn packet(self) -> usize {
        match self {
            Self::Full => FULL_SPEED_PACKET,
            Self::High => HIGH_SPEED_PACKET,
        }
    }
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
    pub(super) fn new(
        protocol: Session<'a>,
        speed: Speed,
        vendor: u16,
        product: u16,
        serial: &'a str,
    ) -> Self {
        Self {
            protocol,
            speed,
            address: 0,
            configured: false,
            vendor,
            product,
            serial,
        }
    }

    /// The speed the endpoint list currently assumes.
    pub fn speed(&self) -> Speed {
        self.speed
    }

    fn bulk(endpoint: u16) -> bool {
        endpoint == u16::from(BULK_OUT) || endpoint == u16::from(BULK_IN)
    }

    /// Invalidate the old address and every download. The caller must
    /// stop physical queues before accepting packets at the new speed.
    pub fn reset(&mut self, speed: Speed) {
        self.speed = speed;
        self.address = 0;
        self.configured = false;
        self.protocol.disconnect();
    }

    /// Revoke the session at the current speed.
    pub fn revoke(&mut self) {
        self.reset(self.speed);
    }

    fn descriptor(&self, value: u16, index: u16, out: &mut [u8; EP0_PACKET]) -> Option<usize> {
        let kind = (value >> 8) as u8;
        let number = value as u8;
        if kind != STRING_DESCRIPTOR && (index != 0 || number != 0) {
            return None;
        }
        match kind {
            DEVICE_DESCRIPTOR => {
                let [vl, vh] = self.vendor.to_le_bytes();
                let [pl, ph] = self.product.to_le_bytes();
                out[..DEVICE_HEADER].copy_from_slice(&[
                    DEVICE_HEADER as u8,
                    DEVICE_DESCRIPTOR,
                    USB_VERSION[0],
                    USB_VERSION[1],
                    0,
                    0,
                    0,
                    EP0_PACKET as u8,
                    vl,
                    vh,
                    pl,
                    ph,
                    DEVICE_RELEASE[0],
                    DEVICE_RELEASE[1],
                    0,
                    PRODUCT_STRING,
                    SERIAL_STRING,
                    CONFIGURATIONS,
                ]);
                Some(DEVICE_HEADER)
            }
            DEVICE_QUALIFIER => {
                let qualifier = [
                    10,
                    DEVICE_QUALIFIER,
                    USB_VERSION[0],
                    USB_VERSION[1],
                    0,
                    0,
                    0,
                    EP0_PACKET as u8,
                    CONFIGURATIONS,
                    0,
                ];
                out[..qualifier.len()].copy_from_slice(&qualifier);
                Some(qualifier.len())
            }
            CONFIGURATION_DESCRIPTOR | OTHER_SPEED_DESCRIPTOR => {
                // Both configurations expose the same interface at each speed.
                let high = (self.speed == Speed::High) ^ (kind == OTHER_SPEED_DESCRIPTOR);
                out[..CONFIGURATION_HEADER].copy_from_slice(&[
                    CONFIGURATION_HEADER as u8,
                    kind,
                    CONFIGURATION_TOTAL as u8,
                    0,
                    1,
                    FIRST_CONFIGURATION as u8,
                    0,
                    BUS_POWERED,
                    MAXIMUM_CURRENT_MA / POWER_UNIT_MA,
                ]);
                out[CONFIGURATION_HEADER..CONFIGURATION_TOTAL].copy_from_slice(&interface(high));
                Some(CONFIGURATION_TOTAL)
            }
            STRING_DESCRIPTOR => match (number, index) {
                (0, 0) => {
                    out[..4].copy_from_slice(&[
                        4,
                        STRING_DESCRIPTOR,
                        LANGUAGE.to_le_bytes()[0],
                        LANGUAGE.to_le_bytes()[1],
                    ]);
                    Some(4)
                }
                (PRODUCT_STRING, LANGUAGE) => Some(self.text("k0 Fastboot", out)),
                (SERIAL_STRING, LANGUAGE) => Some(self.text(self.serial, out)),
                _ => None,
            },
            _ => None,
        }
    }

    /// A UTF-16 string descriptor. The caller truncates it to wLength.
    fn text(&self, value: &str, out: &mut [u8; EP0_PACKET]) -> usize {
        let units = value.encode_utf16().count();
        let len = 2 + units * 2;
        out[0] = len as u8;
        out[1] = STRING_DESCRIPTOR;
        for (unit, c) in out[2..len]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(value.encode_utf16())
        {
            unit.copy_from_slice(&c.to_le_bytes());
        }
        len
    }

    /// Service one standard request. A newer SETUP packet supersedes the
    /// control transfer in progress and leaves everything else as it is.
    /// Any other failure revokes the session and quiesces EP1.
    pub fn setup<P: Port>(
        &mut self,
        port: &mut P,
        request: [u8; 8],
    ) -> Result<(), Failure<P::Error>> {
        let result = self.handle(port, request);
        match result {
            Err(Failure::Superseded) => Ok(()),
            Err(error) => {
                // EP1 may have been enabled before EP0 lost the status handshake.
                self.revoke();
                port.configure(None)?;
                Err(error)
            }
            Ok(()) => Ok(()),
        }
    }

    fn handle<P: Port>(&mut self, port: &mut P, request: [u8; 8]) -> Result<(), Failure<P::Error>> {
        let [kind, op, vl, vh, il, ih, ll, lh] = request;
        let value = u16::from_le_bytes([vl, vh]);
        let index = u16::from_le_bytes([il, ih]);
        let length = usize::from(u16::from_le_bytes([ll, lh]));
        let status = |byte: u8| [byte, 0];
        let mut out = [0; EP0_PACKET];
        let recipient = kind & RECIPIENT;
        let kind = kind & (IN | TYPE);
        match (kind, recipient, op, value, index, length) {
            (IN, TO_DEVICE, GET_DESCRIPTOR, _, _, 1..) => {
                let Some(n) = self.descriptor(value, index, &mut out) else {
                    return port.stall();
                };
                port.reply(&out[..n.min(length)])
            }
            // 9.4.3: the device is bus powered and remote wakeup is off.
            (IN, TO_DEVICE, GET_STATUS, 0, 0, 1..) => {
                port.reply(&status(0)[..STATUS_LENGTH.min(length)])
            }
            (IN, TO_INTERFACE, GET_STATUS, 0, 0, 1..) if self.configured => {
                port.reply(&status(0)[..STATUS_LENGTH.min(length)])
            }
            (IN, TO_ENDPOINT, GET_STATUS, 0, endpoint, 1..)
                if self.configured && Self::bulk(endpoint) =>
            {
                let halted = u8::from(port.halted(endpoint as u8)?);
                port.reply(&status(halted)[..STATUS_LENGTH.min(length)])
            }
            (IN, TO_DEVICE, GET_CONFIGURATION, 0, 0, 1..) => {
                port.reply(&status(u8::from(self.configured))[..1.min(length)])
            }
            (IN, TO_INTERFACE, GET_INTERFACE, 0, 0, 1..) if self.configured => {
                port.reply(&status(0)[..1.min(length)])
            }
            (STANDARD, TO_DEVICE, SET_ADDRESS, 0..=MAXIMUM_ADDRESS, 0, 0) if !self.configured => {
                port.address(vl)?;
                self.address = vl;
                Ok(())
            }
            (STANDARD, TO_DEVICE, SET_CONFIGURATION, 0..=FIRST_CONFIGURATION, 0, 0)
                if self.address != 0 =>
            {
                self.configured = false;
                self.protocol.disconnect();
                port.configure((value == FIRST_CONFIGURATION).then_some(self.speed))?;
                port.reply(&[])?;
                self.configured = value == FIRST_CONFIGURATION;
                Ok(())
            }
            // 9.4.5: clearing a halt also returns both data toggles to DATA0.
            // EP0 has no halt feature and unknown endpoints are request errors.
            (STANDARD, TO_ENDPOINT, CLEAR_FEATURE, ENDPOINT_HALT, endpoint, 0)
                if self.configured && Self::bulk(endpoint) =>
            {
                port.clear_halt(endpoint as u8)?;
                port.reply(&[])
            }
            (STANDARD, TO_ENDPOINT, SET_FEATURE, ENDPOINT_HALT, endpoint, 0)
                if self.configured && Self::bulk(endpoint) =>
            {
                port.halt(endpoint as u8)?;
                port.reply(&[])
            }
            // 9.4.10: only the default alternate setting exists.
            (STANDARD, TO_INTERFACE, SET_INTERFACE, DEFAULT_ALTERNATE, 0, 0) if self.configured => {
                port.reply(&[])
            }
            _ => port.stall(),
        }
    }

    /// One bulk exchange. Every error and every exit revokes the session.
    pub fn transfer<B: Bulk, T>(
        &mut self,
        bus: &mut B,
        stage: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Result<Step<T>, Failure<B::Error>> {
        if !self.configured {
            return Err(Failure::Unconfigured);
        }
        let outcome = step(bus, &mut self.protocol, stage);
        if matches!(outcome, Err(_) | Ok(Step::Action(_))) {
            self.revoke();
        }
        outcome
    }

    /// One SETUP packet or one bulk exchange. A staged image leaves only
    /// after its OKAY and a confirmed stop of every queue. A bus reset
    /// revokes the session; service continues at the negotiated speed
    /// when the endpoint list fits it.
    pub fn poll<P: Port, T>(
        &mut self,
        port: &mut P,
        stage: impl Fn(&[u8]) -> Option<T>,
    ) -> Result<Step<T>, Failure<P::Error>> {
        if !port.present() {
            return Err(self.revoke_link(port, Failure::Disconnected));
        }
        let result = self.exchange(port, stage);
        match result {
            Err(Failure::Reset) => self.renegotiate(port).map(|()| Step::Done),
            Err(Failure::Superseded) => Ok(Step::Done),
            Err(error) => Err(self.revoke_link(port, error)),
            Ok(step) => Ok(step),
        }
    }

    fn exchange<P: Port, T>(
        &mut self,
        port: &mut P,
        stage: impl Fn(&[u8]) -> Option<T>,
    ) -> Result<Step<T>, Failure<P::Error>> {
        if port.packet() != self.speed.packet() {
            // The endpoint list was built for another speed.
            return Err(Failure::Speed);
        }
        if let Some(request) = port.setup()? {
            return self.setup(port, request).map(|()| Step::Done);
        }
        if !self.configured {
            return Ok(Step::Idle);
        }
        match self.transfer(port, stage)? {
            Step::Action(action) => {
                self.revoke();
                // A reset that arrived before the stop cancels the exit.
                if port.stop()? {
                    return Err(Failure::Reset);
                }
                Ok(Step::Action(action))
            }
            step => Ok(step),
        }
    }

    fn revoke_link<P: Port>(
        &mut self,
        port: &mut P,
        error: Failure<P::Error>,
    ) -> Failure<P::Error> {
        self.revoke();
        // A stop failure takes priority: the controller may own a queue.
        port.stop().err().unwrap_or(error)
    }

    /// USB 2.0 9.1.1.5: a bus reset returns the device to the default
    /// state at the speed the PHY negotiated. The endpoint list has to
    /// match that speed.
    fn renegotiate<P: Port>(&mut self, port: &mut P) -> Result<(), Failure<P::Error>> {
        self.revoke();
        port.stop()?;
        let speed = port.speed()?;
        if speed.packet() != port.packet() {
            return Err(Failure::Speed);
        }
        self.reset(speed);
        Ok(())
    }
}
