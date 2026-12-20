use super::*;
use k0::drivers::{
    Registers, Timer,
    usb::chipidea::{
        Error, Layout,
        dma::{PAGE, Page, Ring},
        link::Link as Port,
    },
};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
};
use usb::control::Speed;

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
    prime: usize,
    input: RefCell<Option<Vec<u8>>>,
    output: RefCell<Vec<u8>>,
    reset_on: Cell<u32>,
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
    fn new(prime: usize) -> Self {
        let host = Self {
            memory: RefCell::new([0; PAGE]),
            registers: std::array::from_fn(|_| Cell::default()),
            prime,
            input: RefCell::default(),
            output: RefCell::default(),
            reset_on: Cell::default(),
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
        self.reg(self.prime - 4).set(1);
    }
    fn prime(&self, mask: u32) {
        if mask == self.reset_on.get() {
            self.reg(STATUS).set(RESET);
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
        bytes[td + TOKEN..td + TOKEN + 4].copy_from_slice(&((left as u32) << 16).to_le_bytes());
        self.reg(self.prime + 12).set(mask);
    }
}
struct Bank<'a>(&'a Host);
impl Registers for Bank<'_> {
    fn read(&self, off: usize) -> u32 {
        self.0.reg(off).get()
    }
    fn write(&self, off: usize, value: u32) {
        let host = self.0;
        if off == COMMAND && value == DEVICE_RESET && !host.stuck_reset.get() {
            host.reg(COMMAND).set(0);
        } else if off == COMMAND && value == 0 && host.stuck_run.get() {
            assert_eq!(host.reg(COMMAND).get(), RUN);
        } else if off == host.prime {
            host.prime(value);
        } else if [STATUS, host.prime - 4, host.prime + 12].contains(&off) {
            host.reg(off).set(self.read(off) & !value);
        } else if off != host.prime + 4 {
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

#[test]
fn enumeration_download_and_reset_share_the_same_dma_page() {
    for (layout, prime, speed, size) in [
        (Layout::Classic, 0x70, Speed::Full, 64),
        (Layout::LowPower, 0xdc, Speed::High, 512),
    ] {
        let host = Host::new(prime);
        let mut bank = Bank(&host);
        let mut grant = Grant(&host);
        let mut ring = Ring::new(&mut grant, size).unwrap();
        let mut port = Port::claim(&mut bank, &Tick, &mut ring, layout).unwrap();
        let mut ram = [0; 64];
        let profile = model_profile();
        let mut dev = profile.open(speed, &mut ram).unwrap();
        let mut service = || dev.service(&mut port, |image| image == b"test");
        for reset in [CONTROL_IN, BULK_OUT, BULK_IN, 0] {
            host.setup([0x80, 6, 0, 2, 0, 0, 255, 0]);
            assert_eq!(service(), Ok(None));
            assert_eq!(&host.output.borrow()[9..], &usb::interface(size == 512));
            host.setup([0, 5, 7, 0, 0, 0, 0, 0]);
            if reset == CONTROL_IN {
                host.reset_on.set(reset);
                assert_eq!(service(), Err(usb::Failure::Transport(Error::Reset)));
                host.reset_on.set(0);
                assert_eq!(host.reg(ADDRESS).get(), 0);
                continue;
            }
            assert_eq!(service(), Ok(None));
            assert_eq!(host.reg(ADDRESS).get(), 7 << 25);
            host.setup([0, 9, 1, 0, 0, 0, 0, 0]);
            assert_eq!(service(), Ok(None));
            assert_eq!(service(), Ok(None)); // no host packet
            for (input, response) in [
                (b"boot".as_slice(), b"FAIL".as_slice()),
                (b"download:00000004", b"DATA"),
                (b"test", b"OKAY"),
            ] {
                host.input.replace(Some(input.to_vec()));
                assert_eq!(service(), Ok(None));
                assert!(host.output.borrow().starts_with(response));
            }
            host.input.replace(Some(b"boot".to_vec()));
            host.reset_on.set(reset);
            if reset != 0 {
                assert_eq!(service(), Err(usb::Failure::Transport(Error::Reset)));
                host.reset_on.set(0);
                host.input.take();
            } else {
                assert_eq!(service(), Ok(Some(Exit::Boot)));
            }
            assert_eq!(host.reg(ADDRESS).get(), 0);
            assert!(!host.isolated.get());
        }
    }
}

use k0::drivers::{
    clock::tegra124 as car,
    usb::tegra124::{self, Error as PortError, Phy},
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
    let host = Host::new(0xdc);
    let mut bank = Bank(&host);
    let mut grant = Grant(&host);
    let mut ring = Ring::new(&mut grant, 512).unwrap();
    let mut start = |clock, powered, released| {
        let cable = Cable { powered, released };
        tegra124::with_device(
            &Gates(clock),
            &cable,
            &Tick,
            &mut bank,
            Layout::LowPower,
            &mut ring,
            |regs, queues| {
                assert_eq!(regs.read(COMMAND), RUN);
                let mut port = Port::claim(regs, &Tick, queues, Layout::LowPower).unwrap();
                port.stop().unwrap();
                Exit::Continue
            },
        )
    };
    assert_eq!(start(false, true, true), Err(PortError::NoClock));
    assert_eq!(start(true, false, true), Err(PortError::NoPhy));
    assert_eq!(start(true, true, false), Err(PortError::InUse));
    host.reg(COMMAND).set(RUN);
    assert_eq!(start(true, true, true), Err(PortError::InUse));
    assert_eq!(host.reg(COMMAND).get(), RUN);
    host.reg(COMMAND).set(0);
    host.stuck_reset.set(true);
    assert_eq!(start(true, true, true), Err(PortError::Timeout));
    host.stuck_reset.set(false);
    host.reg(COMMAND).set(0);
    assert_eq!(start(true, true, true), Ok(Exit::Continue));
    assert_eq!(host.reg(LIST).get(), 0);
    host.stuck_run.set(true);
    assert_eq!(start(true, true, true), Err(PortError::Quarantined));
    assert!(host.isolated.get());
}
