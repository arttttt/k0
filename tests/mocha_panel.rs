#![cfg(feature = "panel")]
#![forbid(unsafe_code)]

use core::cell::{Cell, RefCell};
use k0::drivers::{
    Registers, Timer,
    display::{
        panel::sharp::lq079l1sx01,
        tegra::{Mode, command::Commands, prepare, video},
    },
    i2c::Bus,
    pmic::palmas::{Grant, Grants, Palmas},
};

#[path = "../src/board/mocha/panel.rs"]
mod panel;
#[path = "../src/board/mocha/pins.rs"]
mod pins;

#[derive(Default)]
struct Clock(Cell<u32>);
impl Timer for Clock {
    fn now(&self) -> u32 {
        self.0.get()
    }

    fn delay(&self, us: u32) -> bool {
        self.0.set(self.now() + us);
        true
    }
}

// Check the physical write sequence independently of the board descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pad {
    Ph3,
    Pi4,
    Ps2,
    Pbb4,
}

use Pad::*;

#[derive(Default)]
struct Gpio {
    output: RefCell<[bool; 4]>,
    writes: RefCell<Vec<(Pad, bool)>>,
}

impl Registers for Gpio {
    fn read(&self, offset: usize) -> u32 {
        let (pad, bit) = match offset & !0x30 {
            0x10c => (Ph3, 3),
            0x200 => (Pi4, 4),
            0x408 => (Ps2, 2),
            0x60c => (Pbb4, 4),
            _ => panic!("unexpected pin"),
        };
        match offset & 0x30 {
            0x00 | 0x10 => 1 << bit,
            0x20 => u32::from(self.output.borrow()[pad as usize]) << bit,
            _ => 0,
        }
    }

    fn write(&self, offset: usize, value: u32) {
        let (pad, bit) = match offset {
            0x1ac => (Ph3, 3),
            0x2a0 => (Pi4, 4),
            0x4a8 => (Ps2, 2),
            _ => panic!("only the three masked GPIO latches may change"),
        };
        assert!(value == 0x100 << bit || value == 0x101 << bit);
        let high = value & (1 << bit) != 0;
        self.output.borrow_mut()[pad as usize] = high;
        self.writes.borrow_mut().push((pad, high));
    }
}

struct Mux(bool);
impl Registers for Mux {
    fn read(&self, offset: usize) -> u32 {
        // The ARM replay checks each exact pinmux address separately.
        assert!(offset < 0x1000 && offset.is_multiple_of(4));
        u32::from(self.0) << 4
    }

    fn write(&self, _: usize, _: u32) {
        panic!("no pad changes")
    }
}

#[derive(Default)]
struct Supplies {
    writes: Vec<(u8, u8, u8)>,
    avdd: bool,
    vio: bool,
    lost_ack: Option<usize>,
    stuck_vio: bool,
}

impl Bus for Supplies {
    type Error = ();

    fn read(&mut self, device: u8, register: u8) -> Result<u8, ()> {
        Ok(match (device, register) {
            (0x58, 0x52) => u8::from(self.avdd) * 0x11,
            (0x58, 0x53) => 0x13,
            (0x58, 0x58) => 0x11,
            (0x58, 0x59) => 7,
            (0x58, 0xdc | 0xe0 | 0xe4 | 0xfb) => 0,
            (0x59, 0x81) => 16,
            (0x59, 0x82) => u8::from(self.vio) << 4,
            _ => panic!("unexpected PMIC read"),
        })
    }

    fn write(&mut self, device: u8, register: u8, value: u8) -> Result<(), ()> {
        self.writes.push((device, register, value));
        match (device, register, value) {
            (0x58, 0x52, _) => self.avdd = value & 1 != 0,
            (0x59, 0x85, 16) => self.vio = true,
            (0x59, 0x84, 16) => self.vio = self.stuck_vio,
            _ => panic!("unexpected PMIC write"),
        }
        if self.lost_ack == Some(self.writes.len()) {
            return Err(());
        }
        Ok(())
    }
}

fn grants() -> Grants {
    Grants {
        ldo2: Grant::ExclusiveActiveHigh,
        ldo5: Grant::SharedActiveHigh,
        gpio4: Grant::ExclusiveActiveHigh,
    }
}

// Each host shares its actual register image across calibration,
// command transmission, video and the transition back to LP.
struct Bank {
    words: [Cell<u32>; 0x56],
    packets: RefCell<Vec<u32>>,
    calibration: bool,
}

impl Bank {
    fn new(calibration: bool) -> Self {
        let bank = Self {
            words: [const { Cell::new(0) }; 0x56],
            packets: RefCell::default(),
            calibration,
        };
        if !calibration {
            bank.words[0x0f].set(0x43);
            bank.words[0x4b].set(0x010f_010f);
            bank.words[0x51].set(0x1000_0000);
        }
        bank
    }
}

impl Registers for Bank {
    fn read(&self, offset: usize) -> u32 {
        let reg = offset / 4;
        if !self.calibration && reg == 0x13 {
            return self.words[reg].replace(0);
        }
        self.words[reg].get()
    }

    fn write(&self, offset: usize, value: u32) {
        let reg = offset / 4;
        match (self.calibration, reg) {
            (true, 0) if value & 1 != 0 => self.words[2].set(1 << 16),
            (true, 2) => self.words[2].set(self.words[2].get() & !value),
            (false, 0x10) => {
                self.words[reg].set(value);
                self.words[0x15].set(if value & 2 == 0 { 0x400 } else { 0 });
            }
            (false, 0x13) => {
                assert_eq!(self.words[0x10].get(), 1);
                self.packets.borrow_mut().push(self.words[0x0a].get());
                self.words[reg].set(value);
            }
            _ => self.words[reg].set(value),
        }
    }
}

const MODE: Mode = Mode {
    width: 1536,
    height: 2048,
    hfront: 136,
    hsync: 28,
    hback: 28,
    vfront: 14,
    vsync: 8,
    vback: 2,
};

#[test]
fn command_cycle_releases_only_the_panel_supplies() {
    let (mut bus, mut gpio, clock) = (Supplies::default(), Gpio::default(), Clock::default());
    let mut pmic = Palmas::new(&mut bus, &clock, grants());
    let mut lines = panel::Power::from_idle(&mut gpio, &Mux(false), &mut pmic).unwrap();
    let (mut mipi, mut a, mut b) = (Bank::new(true), Bank::new(false), Bank::new(false));
    let timing = prepare::Timing::new(80_559_000, 645_000_000, 60, 0x2000).unwrap();
    let mut lp = prepare::commands(&mut mipi, &mut a, &mut b, &clock, timing).unwrap();
    let mut panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
    panel.wake(&mut lp).unwrap();
    assert_eq!(clock.now(), 376_650);
    video::start(&mut a, &mut b, &clock, MODE).unwrap();
    assert_eq!(a.words[0x54].get(), 0);
    assert_eq!(b.words[0x54].get(), 768);
    // DC is left stopped in this test. The DC model checks the interval
    // between these calls, including the frame-end and shutdown failures.
    video::stop(&mut a, &mut b, &clock, MODE).unwrap();
    let mut lp = Commands::new(&mut a, &mut b, &clock).unwrap();
    panel.sleep(&mut lp).unwrap();
    panel.power_off_after_video_stop().unwrap();
    for host in [a, b] {
        assert_eq!(
            *host.packets.borrow(),
            [0x1105, 0xff5115, 0x015515, 0x2c5315, 0x2905, 0x2805, 0x1005]
        );
    }
    assert_eq!(clock.now(), 667_250);
    assert_eq!(
        *gpio.writes.borrow(),
        [
            (Pi4, true),
            (Ps2, true),
            (Ph3, true),
            (Ph3, false),
            (Ph3, true),
            (Ph3, false),
            (Ps2, false),
            (Pi4, false),
        ]
    );
    assert_eq!(*gpio.output.borrow(), [false; 4]);
    assert!(!bus.avdd && !bus.vio);
    assert_eq!(bus.writes.len(), 4);
}

#[test]
fn no_power_changes_on_live_or_indeterminate_entry() {
    for case in 0..8 {
        let (mut bus, mut gpio, clock) = (Supplies::default(), Gpio::default(), Clock::default());
        let mut access = grants();
        if case < 4 {
            gpio.output.borrow_mut()[case] = true;
        } else if case == 4 {
            access.ldo5 = Grant::Unknown;
        } else if case == 6 {
            access.ldo2 = Grant::Unknown;
        } else if case == 7 {
            access.gpio4 = Grant::Unknown;
        }
        let mut pmic = Palmas::new(&mut bus, &clock, access);
        let mux = Mux(case == 5);
        let power = panel::Power::from_idle(&mut gpio, &mux, &mut pmic);
        if case < 6 {
            assert!(power.is_none());
        } else {
            assert!(lq079l1sx01::power_on(&mut power.unwrap(), &clock).is_err());
        }
        assert!(gpio.writes.borrow().is_empty());
        assert!(bus.writes.is_empty());
    }
}

#[test]
fn shared_io_sources_are_preserved_individually() {
    for (avdd, vio) in [(true, false), (false, true), (true, true)] {
        let mut bus = Supplies {
            avdd,
            vio,
            ..Supplies::default()
        };
        let (mut gpio, clock, mut access) = (Gpio::default(), Clock::default(), grants());
        if avdd {
            access.ldo2 = Grant::SharedActiveHigh;
        }
        if vio {
            access.gpio4 = Grant::SharedActiveHigh;
        }
        let mut pmic = Palmas::new(&mut bus, &clock, access);
        let mut power = panel::Power::from_idle(&mut gpio, &Mux(false), &mut pmic).unwrap();
        let panel = lq079l1sx01::power_on(&mut power, &clock).unwrap();
        panel.power_off_after_video_stop().unwrap();
        assert_eq!((bus.avdd, bus.vio), (avdd, vio));
        assert_eq!(bus.writes.len(), if avdd && vio { 0 } else { 2 });
    }
}

#[test]
fn uncertain_io_write_unwinds_only_acquired_sources_in_reverse() {
    for (write, stuck) in [(1, false), (2, false), (2, true)] {
        let mut bus = Supplies {
            lost_ack: Some(write),
            stuck_vio: stuck,
            ..Supplies::default()
        };
        let (mut gpio, clock) = (Gpio::default(), Clock::default());
        let mut pmic = Palmas::new(&mut bus, &clock, grants());
        let mut power = panel::Power::from_idle(&mut gpio, &Mux(false), &mut pmic).unwrap();
        let err = lq079l1sx01::power_on(&mut power, &clock).err().unwrap();
        assert_eq!(err.rollback.is_some(), stuck);
        assert!(gpio.writes.borrow().is_empty());
        assert_eq!((bus.avdd, bus.vio), (stuck, stuck));
        let registers: Vec<_> = bus.writes.iter().map(|&(_, reg, _)| reg).collect();
        match (write, stuck) {
            (1, _) => assert_eq!(registers, [0x52, 0x52]),
            (2, true) => assert_eq!(registers, [0x52, 0x85, 0x84]),
            _ => assert_eq!(registers, [0x52, 0x85, 0x84, 0x52]),
        }
    }
}
