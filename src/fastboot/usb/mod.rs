//! The board supplies a port (EP0, bulk queues, DMA) and a USB identity.
//! The protocol names no controller driver. The adapter in `chipidea`
//! binds the first one.
use super::{Exit, Reply, Session};
use crate::drivers::Timer;
pub mod chipidea;
pub mod control;
pub mod profile;
use control::Speed;

const INTERFACE_DESCRIPTOR: u8 = 4;
const ENDPOINT_DESCRIPTOR: u8 = 5;
const VENDOR_CLASS: u8 = 0xff;
const FASTBOOT_SUBCLASS: u8 = 0x42;
const FASTBOOT_PROTOCOL: u8 = 0x03;
const BULK_TRANSFER: u8 = 2;
const BULK_OUT: u8 = 0x01;
const BULK_IN: u8 = 0x81;
const FULL_SPEED_PACKET: u16 = 64;
const HIGH_SPEED_PACKET: u16 = 512;
const REPLY_PACKET: usize = 64;
/// Largest bulk packet of the high-speed link.
pub const BULK_PACKET: usize = 512;

/// Vendor interface, Fastboot subclass and protocol, two bulk endpoints.
pub fn interface(high_speed: bool) -> [u8; 23] {
    let [low, high] = if high_speed {
        HIGH_SPEED_PACKET
    } else {
        FULL_SPEED_PACKET
    }
    .to_le_bytes();
    [
        9,
        INTERFACE_DESCRIPTOR,
        0,
        0,
        2,
        VENDOR_CLASS,
        FASTBOOT_SUBCLASS,
        FASTBOOT_PROTOCOL,
        0,
        7,
        ENDPOINT_DESCRIPTOR,
        BULK_OUT,
        BULK_TRANSFER,
        low,
        high,
        0,
        7,
        ENDPOINT_DESCRIPTOR,
        BULK_IN,
        BULK_TRANSFER,
        low,
        high,
        0,
    ]
}

pub trait Bulk {
    type Error;
    /// One OUT packet, or zero when the host stayed idle.
    fn receive(&mut self, packet: &mut [u8; BULK_PACKET]) -> Result<usize, Failure<Self::Error>>;
    /// Wait for host acknowledgement before returning.
    fn send(&mut self, reply: &[u8]) -> Result<(), Failure<Self::Error>>;
}

/// Why an exchange did not finish. Superseded and Reset describe what
/// the host did; every other case ends the session.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure<E> {
    /// A newer SETUP packet replaced the control transfer in progress.
    /// EP0 is idle again; the address, the configuration and the session
    /// are unaffected.
    Superseded,
    /// The host reset the bus. Every download is revoked and the host
    /// enumerates again.
    Reset,
    /// The cable or PHY went away. Every download is revoked.
    Disconnected,
    /// The negotiated speed needs a different endpoint list.
    Speed,
    /// A command or reply does not fit one packet.
    Length,
    /// Bulk traffic before SET_CONFIGURATION(1).
    Unconfigured,
    /// The port failed. The session is revoked and the controller must stop.
    Port(E),
}

/// Everything the protocol needs from one device controller.
pub trait Port: Bulk {
    /// True while the cable supplies VBUS and the PHY is ready.
    fn present(&mut self) -> bool;
    /// One pending SETUP packet, or None while EP0 stays idle.
    fn setup(&mut self) -> Result<Option<[u8; 8]>, Failure<Self::Error>>;
    /// Finish the data and status stages of one control transfer.
    fn reply(&mut self, bytes: &[u8]) -> Result<(), Failure<Self::Error>>;
    /// Complete the status stage and only then apply the address.
    fn address(&mut self, address: u8) -> Result<(), Failure<Self::Error>>;
    /// Enable or quiesce EP1 before acknowledging a configuration.
    fn configure(&mut self, speed: Option<Speed>) -> Result<(), Failure<Self::Error>>;
    /// Stall EP0 until the next SETUP packet.
    fn stall(&mut self) -> Result<(), Failure<Self::Error>>;
    /// Halt state of one bulk endpoint address.
    fn halted(&mut self, endpoint: u8) -> Result<bool, Failure<Self::Error>>;
    /// Clear a halt and reset the data toggle of one bulk endpoint address.
    fn clear_halt(&mut self, endpoint: u8) -> Result<(), Failure<Self::Error>>;
    /// Halt one bulk endpoint address until the host clears it.
    fn halt(&mut self, endpoint: u8) -> Result<(), Failure<Self::Error>>;
    /// Maximum packet size the endpoint list was built for.
    fn packet(&self) -> usize;
    /// Speed the PHY negotiated. Valid after a reset ended.
    fn speed(&mut self) -> Result<Speed, Failure<Self::Error>>;
    /// Stop every queue of this connection and disable EP1. True when a
    /// bus reset is pending: the host lost the address and enumerates again.
    fn stop(&mut self) -> Result<bool, Failure<Self::Error>>;
}

/// A host exit or a staged image whose OKAY the host confirmed.
#[derive(Debug, PartialEq, Eq)]
pub enum Action<T> {
    Exit(Exit),
    Boot(T),
}

/// One poll's outcome. Idle means the host sent nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<T> {
    Idle,
    Done,
    Action(Action<T>),
}

/// One bulk exchange. A staged object is returned only after its OKAY
/// reached the host; a lost reply drops it and clears the session.
pub fn step<B: Bulk, T>(
    bus: &mut B,
    session: &mut Session<'_>,
    stage: impl FnOnce(&[u8]) -> Option<T>,
) -> Result<Step<T>, Failure<B::Error>> {
    let mut packet = [0; BULK_PACKET];
    let mut response = [0; REPLY_PACKET];
    let result = (|| {
        let count = bus.receive(&mut packet)?;
        if count == 0 {
            return Ok(Step::Idle);
        }
        let reply = session.receive(packet.get(..count).ok_or(Failure::Length)?, stage);
        let n = reply.packet(&mut response);
        if n > 0 {
            bus.send(&response[..n])?;
        }
        Ok(match reply {
            Reply::Exit(exit) => Step::Action(Action::Exit(exit)),
            Reply::Boot(prepared) => Step::Action(Action::Boot(prepared)),
            _ => Step::Done,
        })
    })();
    if result.is_err() {
        session.disconnect();
    }
    result
}

/// Why service ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome<T> {
    /// The host confirmed `boot` and every queue stopped.
    Boot(T),
    Exit(Exit),
    /// The port's wait limit passed without a host exit.
    Idle,
}

/// Service one connection until the host exits, the link drops or the
/// port's wait limit passes. One iteration handles one SETUP packet or
/// one bulk exchange. A bus reset is handled inside: the speed is read
/// once the reset ended. A different packet size ends service with
/// Failure::Speed; the port then rebuilds the endpoint list and connects
/// again. Any other error means the port must stop the controller.
pub fn serve<P: Port, T>(
    port: &mut P,
    device: &mut control::Device<'_>,
    timer: &impl Timer,
    idle_us: u32,
    stage: impl Fn(&[u8]) -> Option<T>,
) -> Result<Outcome<T>, Failure<P::Error>> {
    let mut quiet = timer.now();
    loop {
        match device.poll(port, &stage)? {
            Step::Done => quiet = timer.now(),
            Step::Idle if timer.now().wrapping_sub(quiet) >= idle_us => {
                device.revoke();
                return Ok(Outcome::Idle);
            }
            Step::Idle => {}
            Step::Action(Action::Boot(prepared)) => return Ok(Outcome::Boot(prepared)),
            Step::Action(Action::Exit(exit)) => return Ok(Outcome::Exit(exit)),
        }
    }
}
