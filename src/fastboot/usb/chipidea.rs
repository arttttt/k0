//! The only module that names both the protocol port and a controller
//! driver. The Tegra124 adapter supplies the link.
use super::{BULK_PACKET, Bulk, Failure, Port, control::Speed};
use crate::drivers::{
    Registers, Timer,
    usb::chipidea::{
        self, Controller, Error, Queues,
        dma::Page,
        link::{Ended, Link},
    },
};

/// How a link failure maps onto the protocol. A new SETUP packet
/// supersedes a control transfer, a reset or a missing cable revokes the
/// session, and anything else is a port failure.
fn fault(error: Error) -> Failure<Error> {
    match error {
        Error::Reset => Failure::Reset,
        Error::SetupPending => Failure::Superseded,
        Error::Disconnected => Failure::Disconnected,
        error => Failure::Port(error),
    }
}

impl<R: Registers, T: Timer, Q: Queues> Bulk for Controller<'_, R, T, Q> {
    type Error = Error;
    fn receive(&mut self, packet: &mut [u8; BULK_PACKET]) -> Result<usize, Failure<Error>> {
        chipidea::Controller::receive(self, packet).map_err(fault)
    }
    fn send(&mut self, reply: &[u8]) -> Result<(), Failure<Error>> {
        chipidea::Controller::send(self, reply).map_err(fault)
    }
}

impl<R: Registers, T: Timer, P: Page> Bulk for Link<'_, '_, R, T, P> {
    type Error = Error;
    fn receive(&mut self, packet: &mut [u8; BULK_PACKET]) -> Result<usize, Failure<Error>> {
        for ep in [crate::drivers::usb::BULK_OUT, crate::drivers::usb::BULK_IN] {
            if Link::halted(self, ep).map_err(fault)? {
                return Ok(0);
            }
        }
        self.bulk().map_err(fault)?.receive(packet).map_err(fault)
    }
    fn send(&mut self, reply: &[u8]) -> Result<(), Failure<Error>> {
        self.bulk().map_err(fault)?.send(reply).map_err(fault)
    }
}

impl<R: Registers, T: Timer, P: Page> Port for Link<'_, '_, R, T, P> {
    fn present(&mut self) -> bool {
        Link::present(self)
    }
    fn setup(&mut self) -> Result<Option<[u8; 8]>, Failure<Error>> {
        Link::setup(self).map_err(fault)
    }
    fn reply(&mut self, bytes: &[u8]) -> Result<(), Failure<Error>> {
        Link::reply(self, bytes).map_err(fault)
    }
    fn address(&mut self, address: u8) -> Result<(), Failure<Error>> {
        Link::address(self, address).map_err(fault)
    }
    fn configure(&mut self, speed: Option<Speed>) -> Result<(), Failure<Error>> {
        Link::configure(self, speed.map(Speed::packet)).map_err(fault)
    }
    fn stall(&mut self) -> Result<(), Failure<Error>> {
        Link::stall(self);
        Ok(())
    }
    fn halted(&mut self, endpoint: u8) -> Result<bool, Failure<Error>> {
        Link::halted(self, endpoint).map_err(fault)
    }
    fn clear_halt(&mut self, endpoint: u8) -> Result<(), Failure<Error>> {
        Link::clear_halt(self, endpoint).map_err(fault)
    }
    fn halt(&mut self, endpoint: u8) -> Result<(), Failure<Error>> {
        Link::halt(self, endpoint).map_err(fault)
    }
    fn packet(&self) -> usize {
        Link::packet(self)
    }
    fn speed(&mut self) -> Result<Speed, Failure<Error>> {
        Link::speed(self).map_err(fault)
    }
    fn stop(&mut self) -> Result<bool, Failure<Error>> {
        Link::stop(self)
            .map(|ended| matches!(ended, Ended::Reset))
            .map_err(fault)
    }
}
