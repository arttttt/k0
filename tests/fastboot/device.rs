// A second, model controller proves the protocol needs no ChipIdea.
use super::*;
use std::collections::VecDeque;
use usb::{Port, control::Device, control::Speed};

const BULK_OUT: u8 = 0x01;
const BULK_IN: u8 = 0x81;

/// One model device controller: scripted EP0, one bulk pair.
struct Model {
    /// SETUP packets the host will send.
    pending: VecDeque<[u8; 8]>,
    /// Data of every EP0 data stage, in order.
    ep0: Vec<Vec<u8>>,
    address: u8,
    configured: Option<Speed>,
    stalls: usize,
    /// Halt state of EP1 OUT and EP1 IN.
    halting: [bool; 2],
    /// Directions whose data toggle was reset.
    toggles: u8,
    present: bool,
    speed: Speed,
    packet: usize,
    input: Vec<u8>,
    output: Vec<u8>,
    lost: bool,
    /// Every EP0 data or status stage loses its handshake.
    lose_status: bool,
    /// The next operation is superseded by a newer SETUP packet.
    supersede: bool,
    /// A bus reset is waiting for the next operation.
    reset: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            pending: VecDeque::new(),
            ep0: Vec::new(),
            address: 0,
            configured: None,
            stalls: 0,
            halting: [false; 2],
            toggles: 0,
            present: true,
            speed: Speed::High,
            packet: 512,
            input: Vec::new(),
            output: Vec::new(),
            lost: false,
            lose_status: false,
            supersede: false,
            reset: false,
        }
    }
}
impl Model {
    fn lane(endpoint: u8) -> usize {
        usize::from(endpoint == BULK_IN)
    }
    fn event(&mut self) -> Result<(), Failure<()>> {
        if self.reset {
            self.reset = false;
            return Err(Failure::Reset);
        }
        if self.supersede {
            self.supersede = false;
            return Err(Failure::Superseded);
        }
        Ok(())
    }
}

impl Bulk for Model {
    type Error = ();
    fn receive(&mut self, out: &mut [u8; 512]) -> Result<usize, Failure<()>> {
        self.event()?;
        let n = self.input.len();
        out[..n].copy_from_slice(&self.input);
        self.input.clear();
        Ok(n)
    }
    fn send(&mut self, bytes: &[u8]) -> Result<(), Failure<()>> {
        self.event()?;
        if self.lost {
            return Err(Failure::Port(()));
        }
        self.output.extend_from_slice(bytes);
        Ok(())
    }
}
impl Port for Model {
    fn present(&mut self) -> bool {
        self.present
    }
    fn setup(&mut self) -> Result<Option<[u8; 8]>, Failure<()>> {
        self.event()?;
        Ok(self.pending.pop_front())
    }
    fn reply(&mut self, bytes: &[u8]) -> Result<(), Failure<()>> {
        self.event()?;
        if self.lose_status {
            return Err(Failure::Port(()));
        }
        self.ep0.push(bytes.to_vec());
        Ok(())
    }
    fn address(&mut self, address: u8) -> Result<(), Failure<()>> {
        self.reply(&[])?;
        self.address = address;
        Ok(())
    }
    fn configure(&mut self, speed: Option<Speed>) -> Result<(), Failure<()>> {
        self.event()?;
        self.configured = speed;
        Ok(())
    }
    fn stall(&mut self) -> Result<(), Failure<()>> {
        self.stalls += 1;
        Ok(())
    }
    fn halted(&mut self, endpoint: u8) -> Result<bool, Failure<()>> {
        Ok(self.halting[Self::lane(endpoint)])
    }
    fn clear_halt(&mut self, endpoint: u8) -> Result<(), Failure<()>> {
        let lane = Self::lane(endpoint);
        self.halting[lane] = false;
        self.toggles |= 1 << lane;
        Ok(())
    }
    fn halt(&mut self, endpoint: u8) -> Result<(), Failure<()>> {
        self.halting[Self::lane(endpoint)] = true;
        Ok(())
    }
    fn packet(&self) -> usize {
        self.packet
    }
    fn speed(&mut self) -> Result<Speed, Failure<()>> {
        Ok(self.speed)
    }
    fn stop(&mut self) -> Result<bool, Failure<()>> {
        self.configured = None;
        Ok(self.reset)
    }
}

fn enumerate(dev: &mut Device<'_>, ep: &mut Model) {
    let stalls = ep.stalls;
    dev.setup(ep, [0x80, 6, 0, 1, 0, 0, 8, 0]).unwrap();
    assert_eq!(ep.ep0.last().unwrap(), &[18, 1, 0, 2, 0, 0, 0, 64][..]);
    dev.setup(ep, [0, 9, 1, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(ep.stalls, stalls + 1);
    assert_eq!(ep.configured, None);
    dev.setup(ep, [0, 5, 7, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(ep.address, 7);
    dev.setup(ep, [0x80, 6, 0, 2, 0, 0, 255, 0]).unwrap();
    assert_eq!(ep.ep0.last().unwrap().len(), 32);
    assert_eq!(&ep.ep0.last().unwrap()[9..], &usb::interface(true));
    dev.setup(ep, [0, 9, 1, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(ep.configured, Some(Speed::High));
}

/// One bulk exchange that must succeed. The model keeps its EP0 state.
fn exchange(dev: &mut Device<'_>, ep: &mut Model, request: &[u8]) -> Step<()> {
    ep.lost = false;
    transfer(dev, ep, request).unwrap()
}

fn transfer(dev: &mut Device<'_>, ep: &mut Model, request: &[u8]) -> Result<Step<()>, Failure<()>> {
    ep.input = request.to_vec();
    ep.output.clear();
    dev.transfer(ep, |image| (image == b"test").then_some(()))
}

fn download(dev: &mut Device<'_>, ep: &mut Model) {
    assert_eq!(exchange(dev, ep, b"download:00000004"), Step::Done);
    assert_eq!(&ep.output, b"DATA00000004");
    exchange(dev, ep, b"test");
    assert_eq!(&ep.output, b"OKAY");
}

#[test]
fn configured_bulk_pair_recovers_after_a_bus_reset() {
    let mut ram = [0; 512];
    let profile = model_profile();
    let mut device = profile.open(Speed::High, &mut ram).unwrap();
    let mut ep = Model::default();
    assert_eq!(
        transfer(&mut device, &mut ep, b"boot").unwrap_err(),
        Failure::Unconfigured
    );
    enumerate(&mut device, &mut ep);
    assert_eq!(
        transfer(&mut device, &mut ep, b"getvar:version-bootloader"),
        Ok(Step::Done)
    );
    assert_eq!(&ep.output, b"OKAYk0");
    download(&mut device, &mut ep);
    ep.stop().unwrap();
    device.reset(Speed::High);
    enumerate(&mut device, &mut ep);
    assert_eq!(transfer(&mut device, &mut ep, b"boot"), Ok(Step::Done));
    assert!(ep.output.starts_with(b"FAIL"));
    download(&mut device, &mut ep);
    assert_eq!(
        transfer(&mut device, &mut ep, b"boot"),
        Ok(Step::Action(Action::Boot(())))
    );
    assert_eq!(&ep.output, b"OKAY");
}

const UNCONFIGURE: [u8; 8] = [0, 9, 0, 0, 0, 0, 0, 0];
const CONFIGURE: [u8; 8] = [0, 9, 1, 0, 0, 0, 0, 0];

#[test]
fn no_ready_image_survives_a_new_configuration() {
    for unconfigure in [true, false] {
        let mut ram = [0; 64];
        let profile = model_profile();
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        let mut ep = Model::default();
        enumerate(&mut dev, &mut ep);
        download(&mut dev, &mut ep);
        if unconfigure {
            dev.setup(&mut ep, UNCONFIGURE).unwrap();
            assert_eq!(
                transfer(&mut dev, &mut ep, b"boot").unwrap_err(),
                Failure::Unconfigured
            );
        }
        dev.setup(&mut ep, CONFIGURE).unwrap();
        assert_eq!(exchange(&mut dev, &mut ep, b"boot"), Step::Done);
        assert!(ep.output.starts_with(b"FAIL"));
        download(&mut dev, &mut ep);
        assert_eq!(
            exchange(&mut dev, &mut ep, b"boot"),
            Step::Action(Action::Boot(()))
        );
    }
}

#[test]
fn lost_control_status_or_bulk_ack_revokes_boot() {
    for control in [true, false] {
        let mut ram = [0; 64];
        let profile = model_profile();
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        let mut ep = Model::default();
        enumerate(&mut dev, &mut ep);
        download(&mut dev, &mut ep);
        if control {
            ep.lose_status = true;
            assert_eq!(dev.setup(&mut ep, CONFIGURE), Err(Failure::Port(())));
            assert_eq!(ep.configured, None);
            ep.lose_status = false;
        } else {
            ep.lost = true;
            assert_eq!(transfer(&mut dev, &mut ep, b"boot"), Err(Failure::Port(())));
            ep.stop().unwrap();
            ep.lost = false;
        }
        assert_eq!(
            transfer(&mut dev, &mut ep, b"boot").unwrap_err(),
            Failure::Unconfigured
        );
        enumerate(&mut dev, &mut ep);
        assert_eq!(exchange(&mut dev, &mut ep, b"boot"), Step::Done);
        assert!(ep.output.starts_with(b"FAIL"));
    }
}

#[test]
fn mandatory_requests_keep_address_and_configuration() {
    let mut ram = [0; 64];
    let profile = model_profile();
    let mut dev = profile.open(Speed::High, &mut ram).unwrap();
    let mut ep = Model::default();
    // Before a configuration the interface and its endpoints do not exist.
    dev.setup(&mut ep, [0x81, 0, 0, 0, 0, 0, 2, 0]).unwrap();
    assert_eq!(ep.stalls, 1);
    enumerate(&mut dev, &mut ep);
    let stalls = ep.stalls;
    // 9.4.3 GET_STATUS of the device, the interface and an endpoint.
    dev.setup(&mut ep, [0x80, 0, 0, 0, 0, 0, 2, 0]).unwrap();
    assert_eq!(ep.ep0.last().unwrap(), &[0, 0][..]);
    dev.setup(&mut ep, [0x81, 0, 0, 0, 0, 0, 2, 0]).unwrap();
    assert_eq!(ep.ep0.last().unwrap(), &[0, 0][..]);
    dev.setup(&mut ep, [0x82, 0, 0, 0, BULK_OUT, 0, 2, 0])
        .unwrap();
    assert_eq!(ep.ep0.last().unwrap(), &[0, 0][..]);
    // 9.4.5 SET_FEATURE(ENDPOINT_HALT) halts and GET_STATUS reports it.
    dev.setup(&mut ep, [0x02, 3, 0, 0, BULK_IN, 0, 0, 0])
        .unwrap();
    assert_eq!(ep.halting, [false, true]);
    dev.setup(&mut ep, [0x82, 0, 0, 0, BULK_IN, 0, 2, 0])
        .unwrap();
    assert_eq!(ep.ep0.last().unwrap(), &[1, 0][..]);
    // CLEAR_FEATURE also returns the data toggle to DATA0.
    dev.setup(&mut ep, [0x02, 1, 0, 0, BULK_IN, 0, 0, 0])
        .unwrap();
    assert_eq!(ep.halting, [false, false]);
    assert_eq!(ep.toggles, 0b10);
    dev.setup(&mut ep, [0x02, 1, 0, 0, BULK_OUT, 0, 0, 0])
        .unwrap();
    assert_eq!(ep.toggles, 0b11);
    // EP0 has no halt feature. Neither has an unknown endpoint.
    dev.setup(&mut ep, [0x02, 1, 0, 0, 0x80, 0, 0, 0]).unwrap();
    dev.setup(&mut ep, [0x02, 3, 0, 0, 0x02, 0, 0, 0]).unwrap();
    // 9.4.10 SET_INTERFACE selects the only alternate setting.
    dev.setup(&mut ep, [0x01, 11, 0, 0, 0, 0, 0, 0]).unwrap();
    dev.setup(&mut ep, [0x01, 11, 1, 0, 0, 0, 0, 0]).unwrap();
    dev.setup(&mut ep, [0x81, 10, 0, 0, 0, 0, 1, 0]).unwrap();
    assert_eq!(ep.ep0.last().unwrap(), &[0][..]);
    assert_eq!(ep.stalls, stalls + 3);
    assert_eq!(ep.address, 7);
    assert_eq!(ep.configured, Some(Speed::High));
    assert_eq!(
        exchange(&mut dev, &mut ep, b"getvar:version-bootloader"),
        Step::Done
    );
    assert_eq!(&ep.output, b"OKAYk0");
}

#[test]
fn a_newer_setup_packet_supersedes_only_the_control_transfer() {
    let mut ram = [0; 64];
    let profile = model_profile();
    let mut dev = profile.open(Speed::High, &mut ram).unwrap();
    let mut ep = Model::default();
    enumerate(&mut dev, &mut ep);
    download(&mut dev, &mut ep);
    // A SETUP packet arrived during the data stage of another request.
    ep.supersede = true;
    dev.setup(&mut ep, [0x80, 6, 0, 1, 0, 0, 18, 0]).unwrap();
    assert_eq!(ep.address, 7);
    assert_eq!(ep.configured, Some(Speed::High));
    assert_eq!(
        exchange(&mut dev, &mut ep, b"boot"),
        Step::Action(Action::Boot(()))
    );
    // A newer SETUP packet replaced a SET_CONFIGURATION in progress. EP1
    // is not configured until the host repeats the request.
    enumerate(&mut dev, &mut ep);
    download(&mut dev, &mut ep);
    ep.supersede = true;
    dev.setup(&mut ep, CONFIGURE).unwrap();
    assert_eq!(ep.address, 7);
    assert_eq!(
        transfer(&mut dev, &mut ep, b"boot").unwrap_err(),
        Failure::Unconfigured
    );
    dev.setup(&mut ep, CONFIGURE).unwrap();
    download(&mut dev, &mut ep);
    assert_eq!(
        exchange(&mut dev, &mut ep, b"boot"),
        Step::Action(Action::Boot(()))
    );
}

struct Clock;
impl k0::drivers::Timer for Clock {
    fn now(&self) -> u32 {
        0
    }
}

#[test]
fn a_reset_revokes_the_download_and_service_continues_at_the_same_speed() {
    let mut ram = [0; 64];
    let profile = model_profile();
    let mut dev = profile.open(Speed::High, &mut ram).unwrap();
    let mut ep = Model::default();
    enumerate(&mut dev, &mut ep);
    download(&mut dev, &mut ep);
    // A bus reset arrives during the next poll.
    ep.reset = true;
    assert_eq!(dev.poll(&mut ep, reject), Ok(Step::Done));
    assert_eq!(ep.address, 7);
    assert_eq!(ep.configured, None);
    assert_eq!(dev.speed(), Speed::High);
    // The host enumerates again.
    ep.pending.extend([
        [0x80, 6, 0, 1, 0, 0, 18, 0],
        [0, 5, 7, 0, 0, 0, 0, 0],
        CONFIGURE,
    ]);
    assert_eq!(dev.poll(&mut ep, reject), Ok(Step::Done));
    assert_eq!(dev.poll(&mut ep, reject), Ok(Step::Done));
    assert_eq!(dev.poll(&mut ep, reject), Ok(Step::Done));
    assert_eq!(ep.configured, Some(Speed::High));
    assert_eq!(dev.poll(&mut ep, reject), Ok(Step::Idle));
    // The reset discarded the download.
    assert_eq!(exchange(&mut dev, &mut ep, b"boot"), Step::Done);
    assert!(ep.output.starts_with(b"FAIL"));
}

#[test]
fn a_reset_at_another_speed_ends_service_until_the_port_rebuilds() {
    let mut ram = [0; 64];
    let profile = model_profile();
    let mut dev = profile.open(Speed::High, &mut ram).unwrap();
    let mut ep = Model::default();
    enumerate(&mut dev, &mut ep);
    // The PHY negotiated full speed while the endpoint list holds 512 bytes.
    ep.speed = Speed::Full;
    ep.reset = true;
    assert_eq!(dev.poll(&mut ep, reject), Err(Failure::Speed(Speed::Full)));
    // The port rebuilt the list for full speed and opened a new device.
    ep.packet = 64;
    drop(dev);
    let mut dev = profile.open(Speed::Full, &mut ram).unwrap();
    ep.pending.extend([[0x80, 6, 0, 7, 0, 0, 255, 0]]);
    assert_eq!(dev.poll(&mut ep, reject), Ok(Step::Done));
    assert_eq!(&ep.ep0.last().unwrap()[9..], &usb::interface(true));
}

#[test]
fn a_removed_cable_ends_service_and_clears_the_download() {
    let mut ram = [0; 64];
    {
        let profile = model_profile();
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        let mut ep = Model::default();
        enumerate(&mut dev, &mut ep);
        download(&mut dev, &mut ep);
        ep.present = false;
        assert_eq!(dev.poll(&mut ep, reject), Err(Failure::Disconnected));
        assert_eq!(
            usb::serve(&mut ep, &mut dev, &Clock, u32::MAX, reject),
            Err(Failure::Disconnected)
        );
    }
    assert_eq!(ram, [0; 64]);
}

#[test]
fn serve_stops_at_the_port_wait_limit_and_at_a_host_exit() {
    let mut ram = [0; 64];
    let profile = model_profile();
    let mut dev = profile.open(Speed::High, &mut ram).unwrap();
    let mut ep = Model::default();
    // A silent host ends service once the port's limit passed.
    assert_eq!(
        usb::serve(&mut ep, &mut dev, &Clock, 0, reject),
        Ok(usb::Outcome::Idle)
    );
    // Zero is no limit for this clock: service runs until the host exits.
    enumerate(&mut dev, &mut ep);
    ep.input = b"continue".to_vec();
    assert_eq!(
        usb::serve(&mut ep, &mut dev, &Clock, 1, reject),
        Ok(usb::Outcome::Exit(Exit::Continue))
    );
}

#[test]
fn a_staged_object_leaves_service_only_after_its_okay() {
    for lost in [false, true] {
        let mut ram = [0; 64];
        let profile = model_profile();
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        let mut ep = Model::default();
        enumerate(&mut dev, &mut ep);
        download(&mut dev, &mut ep);
        ep.input = b"boot".to_vec();
        ep.lost = lost;
        let result = usb::serve(&mut ep, &mut dev, &Clock, 1, |image| {
            (image == b"test").then_some(image.len())
        });
        assert_eq!(
            result,
            if lost {
                Err(Failure::Port(()))
            } else {
                Ok(usb::Outcome::Boot(4))
            }
        );
    }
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
    let mut ep = Model::default();
    enumerate(&mut dev, &mut ep);
    assert_eq!(exchange(&mut dev, &mut ep, b"getvar:product"), Step::Done);
    assert_eq!(&ep.output, b"OKAYtest");
}
