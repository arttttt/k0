use super::*;
use k0::drivers::{
    Registers, Timer,
    usb::chipidea::dma::{PAGE, Page, Ring},
};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
};
use usb::control::Speed;

const PORT_STATUS: usize = 0x44;
const PORT_RESET: u32 = 1 << 8;
const SETUP_STATUS: usize = 0xd8;
const PRIME: usize = 0xdc;
const FLUSH: usize = 0xe0;
const ACTIVE_QUEUES: usize = 0xe4;
const COMPLETE: usize = 0xe8;
const HALTED: u32 = 1 << 6;
const PORT_CHANGE: u32 = 1 << 2;
const PORT_SPEED: usize = 0x84;
const HIGH: u32 = 2 << 25;
const GET_CONFIGURATION: [u8; 8] = [0x80, 8, 0, 0, 0, 0, 1, 0];
const ADDRESS_SEVEN: [u8; 8] = [0, 5, 7, 0, 0, 0, 0, 0];
const CONFIGURE: [u8; 8] = [0, 9, 1, 0, 0, 0, 0, 0];
const DMA: u32 = 0x8100_0000;
const STATUS: usize = 0x04;
const ADDRESS: usize = 0x14;
const LIST: usize = 0x18;
const RESET: u32 = 1 << 6;
const SETUP: usize = 40;
const HEAD: usize = 64;
const NEXT: usize = 8;
const TOKEN: usize = 4;
const DATA: usize = 8;
const CONTROL_IN: u32 = 1 << 16;
const BULK_IN: u32 = 1 << 17;
const BULK_OUT: u32 = 1 << 1;

struct Host {
    memory: RefCell<[u8; PAGE]>,
    registers: [Cell<u32>; 64],
    input: RefCell<Option<Vec<u8>>>,
    output: RefCell<Vec<u8>>,
    delay_in: Cell<u32>,
    queued_in: Cell<bool>,
    reset_at_stop: Cell<bool>,
    reset_on: Cell<u32>,
    setup_on: Cell<u32>,
    on_flush: Cell<bool>,
    out_error: Cell<bool>,
    unplug_on: Cell<u32>,
    unplugged: Cell<bool>,
    packets: RefCell<Vec<usize>>,
    status_seen: Cell<bool>,
    isolated: Cell<bool>,
    stuck_reset: Cell<bool>,
    stuck_run: Cell<bool>,
}
struct Grant<'a>(&'a Host);
impl Page for Grant<'_> {
    fn address(&self) -> u64 {
        u64::from(DMA)
    }
    fn aperture(&self) -> Range<u64> {
        self.address()..self.address() + PAGE as u64
    }
    fn connected(&self) -> bool {
        !self.0.isolated.get()
    }
    fn write(&mut self, offset: usize, data: &[u8]) {
        self.0.memory.borrow_mut()[offset..offset + data.len()].copy_from_slice(data);
    }
    fn read(&self, offset: usize, data: &mut [u8]) {
        data.copy_from_slice(&self.0.memory.borrow()[offset..offset + data.len()]);
    }
    fn publish(&mut self, _: Range<usize>) {}
    fn acquire(&mut self, _: Range<usize>) {}
    fn quarantine(&mut self) {
        self.0.isolated.set(true);
    }
}

impl Host {
    fn new() -> Self {
        let host = Self {
            memory: RefCell::new([0; PAGE]),
            registers: std::array::from_fn(|_| Cell::default()),
            input: RefCell::default(),
            output: RefCell::default(),
            delay_in: Cell::default(),
            queued_in: Cell::default(),
            reset_at_stop: Cell::default(),
            reset_on: Cell::default(),
            setup_on: Cell::default(),
            on_flush: Cell::default(),
            out_error: Cell::default(),
            unplug_on: Cell::default(),
            unplugged: Cell::default(),
            packets: RefCell::default(),
            status_seen: Cell::default(),
            isolated: Cell::default(),
            stuck_reset: Cell::default(),
            stuck_run: Cell::default(),
        };
        host.reg(LIST).set(DMA);
        host
    }
    fn reg(&self, offset: usize) -> &Cell<u32> {
        &self.registers[offset / 4]
    }
    fn setup(&self, request: [u8; 8]) {
        self.memory.borrow_mut()[SETUP..SETUP + 8].copy_from_slice(&request);
        self.reg(SETUP_STATUS).set(1);
    }
    fn prime(&self, mask: u32) {
        if mask == self.reset_on.get() {
            self.reg(STATUS).set(RESET | PORT_CHANGE);
            self.reg(ADDRESS).set(0);
            return;
        }
        if self.unplug_on.get() == mask {
            self.unplugged.set(true);
            return;
        }
        if self.setup_on.get() == mask {
            self.setup_on.set(0);
            self.setup(GET_CONFIGURATION);
        }
        if mask == BULK_IN && self.delay_in.get() > 0 {
            self.queued_in.set(true);
            return;
        }
        if self.on_flush.get() && mask == BULK_OUT {
            self.reg(ACTIVE_QUEUES).set(mask);
            return;
        }
        let incoming = mask & (CONTROL_IN | BULK_IN) != 0;
        let lane = (mask.trailing_zeros() as usize % 16) * 2 + usize::from(incoming);
        let mut bytes = self.memory.borrow_mut();
        let word = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        let td = (word(lane * HEAD + NEXT) - DMA) as usize;
        let buf = (word(td + DATA) - DMA) as usize;
        let mut left = (word(td + TOKEN) >> 16) as usize;
        if incoming {
            if mask == BULK_IN {
                self.packets.borrow_mut().push(left);
            }
            if mask == CONTROL_IN && left == 0 {
                self.status_seen.set(true);
            }
            *self.output.borrow_mut() = bytes[buf..buf + left].to_vec();
            left = 0;
        } else if mask == BULK_OUT {
            let Some(data) = self.input.take() else {
                return;
            };
            bytes[buf..buf + data.len()].copy_from_slice(&data);
            left -= data.len();
        } else {
            assert_eq!(left, 0);
        }
        let mut token = (left as u32) << 16;
        if mask == BULK_OUT && self.out_error.get() {
            token |= HALTED;
        }
        bytes[td + TOKEN..td + TOKEN + 4].copy_from_slice(&token.to_le_bytes());
        self.reg(COMPLETE).set(mask);
    }
}
struct Bank<'a>(&'a Host);
impl Registers for Bank<'_> {
    fn read(&self, off: usize) -> u32 {
        if off == COMPLETE && self.0.queued_in.get() {
            let left = self.0.delay_in.get() - 1;
            self.0.delay_in.set(left);
            if left == 0 {
                self.0.queued_in.set(false);
                self.0.prime(BULK_IN);
            }
        }
        self.0.reg(off).get()
    }
    fn write(&self, off: usize, value: u32) {
        let host = self.0;
        if off == COMMAND && value == DEVICE_RESET && !host.stuck_reset.get() {
            host.reg(COMMAND).set(0);
        } else if off == COMMAND && value == 0 && host.stuck_run.get() {
            assert_eq!(host.reg(COMMAND).get(), RUN);
        } else if off == PRIME {
            host.prime(value);
        } else if [STATUS, SETUP_STATUS, COMPLETE].contains(&off) {
            host.reg(off).set(self.read(off) & !value);
        } else if off == FLUSH {
            if value & BULK_IN != 0 {
                host.queued_in.set(false);
                if host.reset_at_stop.replace(false) {
                    host.reg(STATUS).set(RESET | PORT_CHANGE);
                    host.reg(ADDRESS).set(0);
                }
            }
            host.reg(ACTIVE_QUEUES)
                .set(host.reg(ACTIVE_QUEUES).get() & !value);
            if value == BULK_OUT && host.on_flush.replace(false) {
                host.prime(value);
            }
        } else {
            if off == ADDRESS && value != 0 {
                assert!(host.status_seen.replace(false));
            }
            host.reg(off).set(value);
        }
    }
}
struct Tick;
impl Timer for Tick {
    fn now(&self) -> u32 {
        0
    }
    fn wait(&self, mut ready: impl FnMut() -> bool) -> bool {
        ready()
    }
}

impl Phy for Host {
    fn ready(&self) -> bool {
        !self.unplugged.get()
    }
    fn released(&self) -> bool {
        true
    }
}

fn on_port<T>(
    host: &Host,
    speed: Speed,
    run: impl FnOnce(
        &mut k0::drivers::usb::chipidea::link::Link<'_, '_, Bank<'_>, Tick, Grant<'_>>,
    ) -> T,
) -> Result<T, PortError> {
    let mut bank = Bank(host);
    let mut grant = Grant(host);
    let mut ring = Ring::new(&mut grant, speed.packet()).unwrap();
    host.reg(PORT_SPEED)
        .set(if speed == Speed::High { HIGH } else { 0 });
    tegra124::with_device(&Gates(true), host, &Tick, &mut bank, &mut ring, run)
}

#[test]
fn enumeration_download_and_reset_share_the_same_dma_page() {
    for speed in [Speed::Full, Speed::High] {
        for reset in [CONTROL_IN, BULK_OUT, BULK_IN, 0] {
            let host = Host::new();
            on_port(&host, speed, |port| {
                let mut ram = [0; 64];
                let profile = model_profile();
                let mut dev = profile.open(speed, &mut ram).unwrap();
                let mut service = || dev.poll(port, |data| (data == b"test").then_some(()));
                host.setup(ADDRESS_SEVEN);
                if reset == CONTROL_IN {
                    host.reset_on.set(reset);
                    assert_eq!(service(), Ok(Step::Done));
                    assert_eq!(host.reg(ADDRESS).get(), 0);
                    host.reset_on.set(0);
                    host.setup(ADDRESS_SEVEN);
                }
                host.setup_on.set(CONTROL_IN);
                assert_eq!(service(), Ok(Step::Done));
                assert_eq!(host.reg(ADDRESS).get(), 7 << 25);
                assert_eq!(service(), Ok(Step::Done));
                host.setup(CONFIGURE);
                host.setup_on.set(CONTROL_IN);
                assert_eq!(service(), Ok(Step::Done));
                assert_eq!(service(), Ok(Step::Done));
                assert_eq!(&*host.output.borrow(), &[1]);
                for request in [[2, 3, 0, 0, 1, 0, 0, 0], [2, 1, 0, 0, 1, 0, 0, 0]] {
                    host.setup(request);
                    assert_eq!(service(), Ok(Step::Done));
                    assert_eq!(service(), Ok(Step::Idle));
                }
                host.input.replace(Some(b"download:00000004".to_vec()));
                host.setup_on.set(BULK_OUT);
                assert_eq!(service(), Ok(Step::Done));
                assert!(host.output.borrow().starts_with(b"DATA"));
                assert_eq!(service(), Ok(Step::Done));
                host.input.replace(Some(b"test".to_vec()));
                host.on_flush.set(true);
                host.setup_on.set(BULK_IN);
                // One model read per 100 ms wait. The reply takes three waits.
                host.delay_in.set(3);
                assert_eq!(service(), Ok(Step::Done));
                assert_eq!(&*host.output.borrow(), b"OKAY");
                assert_eq!(service(), Ok(Step::Done));
                host.input.replace(Some(b"boot".to_vec()));
                if reset == BULK_IN || reset == BULK_OUT {
                    host.reset_on.set(reset);
                    assert_eq!(service(), Ok(Step::Done));
                    host.reset_on.set(0);
                    host.input.take();
                    host.setup(ADDRESS_SEVEN);
                    assert_eq!(service(), Ok(Step::Done));
                } else {
                    assert_eq!(service(), Ok(Step::Action(Action::Boot(()))));
                }
            })
            .unwrap();
            assert!(!host.isolated.get());
            assert_eq!(host.reg(COMMAND).get(), 0);
        }
    }
}

#[test]
fn an_out_error_at_flush_is_a_transfer_failure() {
    for speed in [Speed::Full, Speed::High] {
        let host = Host::new();
        on_port(&host, speed, |port| {
            let profile = model_profile();
            let mut ram = [0; 64];
            let mut dev = profile.open(speed, &mut ram).unwrap();
            for setup in [ADDRESS_SEVEN, CONFIGURE] {
                host.setup(setup);
                assert_eq!(dev.poll(port, reject), Ok(Step::Done));
            }
            host.input.replace(Some(b"continue".to_vec()));
            host.on_flush.set(true);
            host.out_error.set(true);
            assert_eq!(
                dev.poll(port, reject),
                Err(Failure::Port(k0::drivers::usb::chipidea::Error::Transfer))
            );
            assert!(host.packets.borrow().is_empty());
        })
        .unwrap();
    }
}

#[test]
fn reset_after_ack_revokes_the_action_without_a_second_stop() {
    let host = Host::new();
    on_port(&host, Speed::High, |port| {
        let profile = model_profile();
        let mut ram = [0; 64];
        let mut dev = profile.open(Speed::High, &mut ram).unwrap();
        for setup in [ADDRESS_SEVEN, CONFIGURE] {
            host.setup(setup);
            assert_eq!(dev.poll(port, reject), Ok(Step::Done));
        }
        host.reset_at_stop.set(true);
        host.input.replace(Some(b"continue".to_vec()));
        assert_eq!(dev.poll(port, reject), Ok(Step::Done));
        host.setup(ADDRESS_SEVEN);
        assert_eq!(dev.poll(port, reject), Ok(Step::Done));
        assert_eq!(host.reg(ADDRESS).get(), 7 << 25);
    })
    .unwrap();
}

#[test]
fn reset_requires_port_change_and_returns_the_new_speed() {
    for (changed, resetting) in [(true, false), (false, false), (true, true)] {
        let host = Host::new();
        on_port(&host, Speed::High, |port| {
            let profile = model_profile();
            let mut ram = [0; 64];
            let mut dev = profile.open(Speed::High, &mut ram).unwrap();
            host.reg(PORT_SPEED).set(0);
            host.reg(STATUS)
                .set(RESET | if changed { PORT_CHANGE } else { 0 });
            if resetting {
                host.reg(PORT_STATUS).set(PORT_RESET);
            }
            let expected = if changed && !resetting {
                Failure::Speed(Speed::Full)
            } else {
                Failure::Port(k0::drivers::usb::chipidea::Error::Timeout)
            };
            assert_eq!(dev.poll(port, reject), Err(expected));
        })
        .unwrap();
        if changed && !resetting {
            on_port(&host, Speed::Full, |port| {
                host.setup(ADDRESS_SEVEN);
                let profile = model_profile();
                let mut ram = [0; 64];
                let mut dev = profile.open(Speed::Full, &mut ram).unwrap();
                assert_eq!(dev.poll(port, reject), Ok(Step::Done));
            })
            .unwrap();
        }
    }
}

#[test]
fn full_speed_reply_terminates_and_vbus_loss_revokes_the_download() {
    let host = Host::new();
    on_port(&host, Speed::Full, |port| {
        let profile = model_profile();
        let mut ram = [0; 64];
        let mut dev = profile.open(Speed::Full, &mut ram).unwrap();
        for setup in [ADDRESS_SEVEN, CONFIGURE] {
            host.setup(setup);
            assert_eq!(dev.poll(port, reject), Ok(Step::Done));
        }
        port.bulk().unwrap().send(&[1; 64]).unwrap();
        assert_eq!(&*host.packets.borrow(), &[64, 0]);
        host.input.replace(Some(b"download:00000004".to_vec()));
        assert_eq!(dev.poll(port, reject), Ok(Step::Done));
        host.unplug_on.set(BULK_OUT);
        assert_eq!(dev.poll(port, reject), Err(Failure::Disconnected));
    })
    .unwrap();
}

use k0::drivers::{
    clock::tegra124 as car,
    usb::tegra124::{self, Error as PortError, Phy, Refusal},
};
const COMMAND: usize = 0;
const DEVICE_RESET: u32 = 1 << 1;
const RUN: u32 = 1;
const USB_CLOCK: u32 = 1 << 22;
struct Gates(bool);
impl Registers for Gates {
    fn read(&self, reg: usize) -> u32 {
        match reg {
            car::GATES_L if self.0 => USB_CLOCK,
            car::GATES_L | car::RESET_L => 0,
            _ => panic!("unexpected clock read"),
        }
    }
    fn write(&self, _: usize, _: u32) {
        panic!("shared clocks must be preserved");
    }
}
struct Cable {
    powered: bool,
    released: bool,
}
impl Phy for Cable {
    fn ready(&self) -> bool {
        self.powered
    }
    fn released(&self) -> bool {
        self.released
    }
}
#[test]
fn tegra_requires_a_released_port_and_confirms_stop_before_exit() {
    let host = Host::new();
    let mut bank = Bank(&host);
    let mut grant = Grant(&host);
    let mut ring = Ring::new(&mut grant, 512).unwrap();
    let mut start = |clock, powered, released| {
        let cable = Cable { powered, released };
        tegra124::with_device(&Gates(clock), &cable, &Tick, &mut bank, &mut ring, |port| {
            assert_eq!(host.reg(COMMAND).get(), RUN);
            port.stop().unwrap();
            Exit::Continue
        })
    };
    assert_eq!(
        start(false, true, true),
        Err(PortError::Refused(Refusal::NoClock))
    );
    assert_eq!(
        start(true, false, true),
        Err(PortError::Refused(Refusal::NoPhy))
    );
    assert_eq!(
        start(true, true, false),
        Err(PortError::Refused(Refusal::InUse))
    );
    host.reg(COMMAND).set(RUN);
    assert_eq!(
        start(true, true, true),
        Err(PortError::Refused(Refusal::InUse))
    );
    assert_eq!(host.reg(COMMAND).get(), RUN);
    host.reg(COMMAND).set(0);
    host.stuck_reset.set(true);
    assert_eq!(
        start(true, true, true),
        Err(PortError::Refused(Refusal::ResetTimeout))
    );
    host.stuck_reset.set(false);
    host.reg(COMMAND).set(0);
    assert_eq!(start(true, true, true), Ok(Exit::Continue));
    assert_eq!(host.reg(LIST).get(), 0);
    host.stuck_run.set(true);
    assert_eq!(start(true, true, true), Err(PortError::Running));
    assert!(host.isolated.get());
}
