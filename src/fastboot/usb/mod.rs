//! The board supplies EP0, DMA and a USB identity. Endpoints
//! provide one packet at a time and report disconnects as errors.
use super::{Exit, Reply, Session};
pub mod control;
pub mod profile;

/// Vendor interface, Fastboot subclass and protocol, two bulk endpoints.
pub fn interface(high_speed: bool) -> [u8; 23] {
    let [low, high] = if high_speed { 512u16 } else { 64u16 }.to_le_bytes();
    [
        9, 4, 0, 0, 2, 0xff, 0x42, 3, 0, 7, 5, 0x01, 2, low, high, 0, 7, 5, 0x81, 2, low, high, 0,
    ]
}

pub trait Bulk {
    type Error;
    fn receive(&mut self, packet: &mut [u8; 512]) -> Result<usize, Self::Error>;
    /// Wait for host acknowledgement before returning.
    fn send(&mut self, reply: &[u8]) -> Result<(), Self::Error>;
}
#[derive(Debug, PartialEq, Eq)]
pub enum Failure<E> {
    Transport(E),
    Length,
    Unconfigured,
}
pub fn step<B: Bulk>(
    bus: &mut B,
    session: &mut Session<'_>,
    stage: impl FnOnce(&[u8]) -> bool,
) -> Result<Option<Exit>, Failure<B::Error>> {
    let mut packet = [0; 512];
    let mut response = [0; 64];
    let result = (|| {
        let count = bus.receive(&mut packet).map_err(Failure::Transport)?;
        let reply = session.receive(packet.get(..count).ok_or(Failure::Length)?, stage);
        let n = reply.packet(&mut response);
        if n > 0 {
            bus.send(&response[..n]).map_err(Failure::Transport)?;
        }
        Ok(if let Reply::Exit(action) = reply {
            Some(action)
        } else {
            None
        })
    })();
    if result.is_err() {
        session.disconnect();
    }
    result
}

use crate::drivers::{Registers, Timer, usb::chipidea};
impl<R: Registers, T: Timer, Q: chipidea::Queues> Bulk for chipidea::Controller<'_, R, T, Q> {
    type Error = chipidea::Error;
    fn receive(&mut self, packet: &mut [u8; 512]) -> Result<usize, Self::Error> {
        self.receive(packet)
    }
    fn send(&mut self, reply: &[u8]) -> Result<(), Self::Error> {
        self.send(reply)
    }
}
