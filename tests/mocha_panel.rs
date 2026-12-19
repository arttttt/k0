#![cfg(feature = "panel")]
#![forbid(unsafe_code)]

use core::cell::{Cell, RefCell};
use k0::drivers::{
    Registers, Timer,
    display::panel::{Dcs, sharp},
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

#[derive(Default)]
struct Gpio {
    output: RefCell<[bool; 4]>,
    writes: Cell<usize>,
}

impl Registers for Gpio {
    fn read(&self, offset: usize) -> u32 {
        let (index, bit) = match offset & !0x30 {
            0x10c => (0, 3),
            0x200 => (1, 4),
            0x408 => (2, 2),
            0x60c => (3, 4),
            _ => panic!("unexpected pin"),
        };
        match offset & 0x30 {
            0x00 | 0x10 => 1 << bit,
            0x20 => u32::from(self.output.borrow()[index]) << bit,
            _ => 0,
        }
    }

    fn write(&self, offset: usize, value: u32) {
        let (index, bit) = match offset {
            0x1ac => (0, 3),
            0x2a0 => (1, 4),
            0x4a8 => (2, 2),
            _ => panic!("only the three masked GPIO latches may change"),
        };
        assert!(value == 0x100 << bit || value == 0x101 << bit);
        self.output.borrow_mut()[index] = value & (1 << bit) != 0;
        self.writes.set(self.writes.get() + 1);
    }
}

struct Mux(bool);
impl Registers for Mux {
    fn read(&self, offset: usize) -> u32 {
        assert!(matches!(offset, 0x21c | 0x24c | 0x2e4 | 0x29c));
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
            (0x59, 0x84, 16) => self.vio = false,
            _ => panic!("unexpected PMIC write"),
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

#[derive(Default)]
struct Pair(Vec<u8>);
impl Dcs for Pair {
    type Error = ();

    fn write(&mut self, command: u8, _: Option<u8>) -> Result<(), ()> {
        self.0.push(command);
        Ok(())
    }
}

#[test]
fn command_cycle_releases_only_the_panel_supplies() {
    let (mut bus, mut gpio, clock) = (Supplies::default(), Gpio::default(), Clock::default());
    let mut pmic = Palmas::new(&mut bus, &clock, grants());
    let mut lines = panel::Power::from_idle(&mut gpio, &Mux(false), &mut pmic).unwrap();
    let mut panel = sharp::power_on(&mut lines, &clock).unwrap();
    let mut commands = Pair::default();
    panel.wake(&mut commands).unwrap();
    assert_eq!(clock.now(), 366_500);
    panel.sleep(&mut commands).unwrap();
    panel.power_off_after_video_stop().unwrap();
    assert_eq!(commands.0, [0x11, 0x51, 0x55, 0x53, 0x29, 0x28, 0x10]);
    assert_eq!(clock.now(), 646_500);
    assert_eq!(gpio.writes.get(), 8);
    assert_eq!(*gpio.output.borrow(), [false; 4]);
    assert!(!bus.avdd && !bus.vio);
    assert_eq!(bus.writes.len(), 4);
}

#[test]
fn no_power_changes_on_live_or_indeterminate_entry() {
    for case in 0..6 {
        let (mut bus, mut gpio, clock) = (Supplies::default(), Gpio::default(), Clock::default());
        let mut access = grants();
        if case < 4 {
            gpio.output.borrow_mut()[case] = true;
        } else if case == 4 {
            access.ldo5 = Grant::Unknown;
        }
        let mut pmic = Palmas::new(&mut bus, &clock, access);
        assert!(panel::Power::from_idle(&mut gpio, &Mux(case == 5), &mut pmic).is_none());
        assert_eq!(gpio.writes.get(), 0);
        assert!(bus.writes.is_empty());
    }
}
