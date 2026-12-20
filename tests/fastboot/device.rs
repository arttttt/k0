use super::*;
use core::cell::Cell;
use k0::drivers::{
    Registers, Timer,
    usb::chipidea::{Controller, Direction, Error, Layout, Queues},
};
use usb::control::{Device, EndpointZero, Speed};

#[derive(Default)]
struct Control {
    address: u8,
    configured: Option<Speed>,
    stalled: bool,
    lose_status: bool,
    reply: Vec<u8>,
}
impl EndpointZero for Control {
    type Error = ();
    fn reply(&mut self, bytes: &[u8]) -> Result<(), ()> {
        if self.lose_status {
            return Err(());
        }
        self.reply = bytes.to_vec();
        Ok(())
    }
    fn address(&mut self, address: u8) -> Result<(), ()> {
        self.address = address;
        Ok(())
    }
    fn configure(&mut self, speed: Option<Speed>) -> Result<(), ()> {
        self.configured = speed;
        Ok(())
    }
    fn stall(&mut self) -> Result<(), ()> {
        self.stalled = true;
        Ok(())
    }
}
struct Clock;
impl Timer for Clock {
    fn now(&self) -> u32 {
        0
    }
    fn wait(&self, mut f: impl FnMut() -> bool) -> bool {
        f()
    }
}
#[derive(Default)]
struct Bank {
    busy: Cell<u32>,
    done: Cell<u32>,
    timeout: bool,
    stuck: bool,
}
// Independent register expectations for the classic operational bank.
const EP1_CONTROL: usize = 0x84;
const PRIME: usize = 0x70;
const FLUSH: usize = 0x74;
const ACTIVE_ENDPOINTS: usize = 0x78;
const COMPLETE: usize = 0x7c;
const OUT: u32 = 1 << 1;
const IN: u32 = 1 << 17;
const BULK_ENABLED: u32 = 0x0088_0088;
const ACTIVE_IOC: u32 = (1 << 7) | (1 << 15);
const HALTED: u32 = 1 << 6;
impl Registers for Bank {
    fn read(&self, reg: usize) -> u32 {
        match reg {
            EP1_CONTROL => BULK_ENABLED,
            PRIME => self.busy.get(),
            FLUSH | ACTIVE_ENDPOINTS => 0,
            COMPLETE => self.done.get(),
            _ => panic!("bad offset"),
        }
    }
    fn write(&self, reg: usize, v: u32) {
        assert!(matches!(v, OUT | IN));
        match reg {
            PRIME if self.timeout => self.busy.set(v),
            PRIME => self.done.set(v),
            COMPLETE => self.done.set(self.done.get() & !v),
            FLUSH if self.stuck => {}
            FLUSH => self.busy.set(0),
            _ => panic!("bad offset"),
        }
    }
}
#[derive(Default)]
struct Dma {
    input: Vec<u8>,
    output: Vec<u8>,
    quarantined: bool,
    fault: bool,
}
impl Queues for Dma {
    fn connected(&self) -> bool {
        !self.quarantined
    }
    fn submit(&mut self, dir: Direction, token: u32, data: &[u8]) -> bool {
        assert_eq!(token & 0xffff, ACTIVE_IOC);
        if dir == Direction::In {
            assert_eq!(token >> 16, data.len() as u32);
            self.output.extend_from_slice(data);
        } else {
            assert_eq!(token >> 16, 512);
        }
        true
    }
    fn completion(&mut self, dir: Direction) -> u32 {
        if self.fault {
            return HALTED;
        }
        if dir == Direction::Out {
            (512 - self.input.len() as u32) << 16
        } else {
            0
        }
    }
    fn copy_out(&self, data: &mut [u8]) {
        data.copy_from_slice(&self.input);
    }
    fn flushed(&mut self, _: Direction) {}
    fn quarantine(&mut self) {
        self.quarantined = true;
    }
}
fn enumerate(dev: &mut Device<'_>) {
    let mut ep = Control::default();
    dev.setup(&mut ep, [0x80, 6, 0, 1, 0, 0, 8, 0]).unwrap();
    assert_eq!(ep.reply, [18, 1, 0, 2, 0, 0, 0, 64]);
    dev.setup(&mut ep, [0, 9, 1, 0, 0, 0, 0, 0]).unwrap();
    assert!(ep.stalled && ep.configured.is_none());
    dev.setup(&mut ep, [0, 5, 7, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(ep.address, 7);
    dev.setup(&mut ep, [0x80, 6, 0, 2, 0, 0, 255, 0]).unwrap();
    assert_eq!(ep.reply.len(), 32);
    assert_eq!(&ep.reply[9..], &usb::interface(true));
    dev.setup(&mut ep, [0, 9, 1, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(ep.configured, Some(Speed::High));
}
#[test]
fn configured_bulk_pair_recovers_after_a_bus_reset() {
    let mut ram = [0; 512];
    let profile = model_profile();
    let mut device = profile.open(Speed::High, &mut ram).unwrap();
    let mut bank = Bank::default();
    let mut dma = Dma::default();
    let mut transfer = |dev: &mut Device<'_>, input: &[u8]| {
        dma.input = input.to_vec();
        dma.output.clear();
        let mut bus = Controller::claim(&mut bank, &Clock, &mut dma, Layout::Classic, 512).unwrap();
        let outcome = dev.transfer(&mut bus, |data| data == b"test");
        (outcome, dma.output.clone())
    };
    assert_eq!(
        transfer(&mut device, b"boot").0,
        Err(usb::Failure::Unconfigured)
    );
    enumerate(&mut device);
    assert_eq!(
        transfer(&mut device, b"getvar:version-bootloader").1,
        b"OKAYk0"
    );
    assert_eq!(
        transfer(&mut device, b"download:00000004").1,
        b"DATA00000004"
    );
    assert!(transfer(&mut device, b"te").1.is_empty());
    device.reset(Speed::High);
    enumerate(&mut device);
    assert!(transfer(&mut device, b"boot").1.starts_with(b"FAIL"));
    assert_eq!(
        transfer(&mut device, b"download:00000004").1,
        b"DATA00000004"
    );
    assert_eq!(transfer(&mut device, b"test").1, b"OKAY");
    assert_eq!(
        transfer(&mut device, b"boot"),
        (Ok(Some(Exit::Boot)), b"OKAY".to_vec())
    );
}
#[test]
fn failed_flush_quarantines_packet_memory() {
    for (timeout, stuck, expected) in [
        (false, false, Error::Transfer),
        (true, false, Error::Timeout),
        (true, true, Error::Quarantined),
    ] {
        let mut bank = Bank {
            timeout,
            stuck,
            ..Bank::default()
        };
        let mut dma = Dma {
            fault: true,
            ..Dma::default()
        };
        let mut bus = Controller::claim(&mut bank, &Clock, &mut dma, Layout::Classic, 512).unwrap();
        assert_eq!(bus.send(b"OKAY"), Err(expected));
        assert_eq!(bus.send(b"OKAY"), Err(Error::Disconnected));
        assert_eq!(dma.quarantined, stuck);
    }
}

const UNCONFIGURE: [u8; 8] = [0, 9, 0, 0, 0, 0, 0, 0];
const CONFIGURE: [u8; 8] = [0, 9, 1, 0, 0, 0, 0, 0];

fn exchange(
    dev: &mut Device<'_>,
    request: &[u8],
    lost: bool,
) -> (Result<Option<Exit>, usb::Failure<()>>, Vec<u8>) {
    let mut link = Link {
        request,
        response: Vec::new(),
        lost,
    };
    let result = dev.transfer(&mut link, |image| image == b"test");
    (result, link.response)
}

fn download(dev: &mut Device<'_>) {
    assert_eq!(
        exchange(dev, b"download:00000004", false).1,
        b"DATA00000004"
    );
    assert_eq!(exchange(dev, b"test", false).1, b"OKAY");
}

#[test]
fn no_ready_image_survives_a_new_configuration() {
    for unconfigure in [true, false] {
        let mut ram = [0; 64];
        let profile = model_profile();
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        enumerate(&mut dev);
        download(&mut dev);
        let mut ep = Control::default();
        if unconfigure {
            dev.setup(&mut ep, UNCONFIGURE).unwrap();
            assert_eq!(
                exchange(&mut dev, b"boot", false).0,
                Err(usb::Failure::Unconfigured)
            );
        }
        dev.setup(&mut ep, CONFIGURE).unwrap();
        assert!(exchange(&mut dev, b"boot", false).1.starts_with(b"FAIL"));
        download(&mut dev);
        assert_eq!(exchange(&mut dev, b"boot", false).0, Ok(Some(Exit::Boot)));
    }
}

#[test]
fn lost_control_status_or_bulk_ack_revokes_boot() {
    for control in [true, false] {
        let mut ram = [0; 64];
        let profile = model_profile();
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        enumerate(&mut dev);
        download(&mut dev);
        if control {
            let mut ep = Control {
                lose_status: true,
                ..Control::default()
            };
            assert!(dev.setup(&mut ep, CONFIGURE).is_err());
            assert_eq!(ep.configured, None);
        } else {
            assert_eq!(
                exchange(&mut dev, b"boot", true).0,
                Err(usb::Failure::Transport(()))
            );
        }
        assert_eq!(
            exchange(&mut dev, b"boot", false).0,
            Err(usb::Failure::Unconfigured)
        );
        enumerate(&mut dev);
        assert!(exchange(&mut dev, b"boot", false).1.starts_with(b"FAIL"));
    }
}

#[test]
fn disconnect_during_download_clears_the_borrowed_buffer() {
    let mut ram = [0; 64];
    {
        let profile = model_profile();
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        enumerate(&mut dev);
        assert_eq!(
            exchange(&mut dev, b"download:00000004", false).1,
            b"DATA00000004"
        );
        assert!(exchange(&mut dev, b"te", false).1.is_empty());
    }
    assert_eq!(ram, [0; 64]);
}

#[test]
fn incomplete_profile_cannot_open_an_endpoint() {
    use usb::profile::{Identity, Profile};
    let identity = || Identity {
        vendor_id: 1,
        product_id: 1,
        serial: "model",
        product: "test",
    };
    let digest = [1; 32];
    for rejected in [
        Identity {
            vendor_id: 0,
            ..identity()
        },
        Identity {
            product_id: 0,
            ..identity()
        },
        Identity {
            serial: "",
            ..identity()
        },
        Identity {
            product: "bad name",
            ..identity()
        },
    ] {
        assert!(Profile::new(rejected, digest).is_none());
    }
    assert!(Profile::new(identity(), [0; 32]).is_none());
    let profile = Profile::new(identity(), digest).unwrap();
    let mut ram = [0; 64];
    assert!(profile.open(Speed::High, &mut []).is_none());
    let mut dev = profile.open(Speed::High, &mut ram).unwrap();
    enumerate(&mut dev);
    assert_eq!(exchange(&mut dev, b"getvar:product", false).1, b"OKAYtest");
}
