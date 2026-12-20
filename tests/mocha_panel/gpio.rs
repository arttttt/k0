//! Physical Tegra GPIO expectations independent of the board descriptor.
use super::{Event, Timeline};
use core::cell::RefCell;
use k0::drivers::Registers;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pad {
    Ph3,
    Pi4,
    Ps2,
    Pbb4,
}

use Pad::*;

const CNF: usize = 0;
const OE: usize = 0x10;
const OUT: usize = 0x20;
const INPUT: usize = 0x30;
const FIELD_MASK: usize = 0x30;
const MASKED_OUT: usize = 0xa0;
const WRITE_ENABLE: u32 = 1 << 8;

impl Pad {
    fn port(self) -> usize {
        match self {
            Ph3 => 0x10c,
            Pi4 => 0x200,
            Ps2 => 0x408,
            Pbb4 => 0x60c,
        }
    }

    fn mask(self) -> u32 {
        match self {
            Ph3 => 1 << 3,
            Pi4 | Pbb4 => 1 << 4,
            Ps2 => 1 << 2,
        }
    }

    fn at(port: usize) -> Self {
        [Ph3, Pi4, Ps2, Pbb4]
            .into_iter()
            .find(|pad| pad.port() == port)
            .expect("unexpected GPIO port")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Low,
    High,
}

#[derive(Default)]
pub struct Gpio {
    pub drop_light: core::cell::Cell<Option<Level>>,
    pub high: RefCell<BTreeSet<Pad>>,
    pub events: Timeline,
}

impl Registers for Gpio {
    fn read(&self, offset: usize) -> u32 {
        let pad = Pad::at(offset & !FIELD_MASK);
        match offset & FIELD_MASK {
            CNF | OE => pad.mask(),
            OUT if self.high.borrow().contains(&pad) => pad.mask(),
            OUT | INPUT => 0,
            _ => unreachable!(),
        }
    }

    fn write(&self, offset: usize, value: u32) {
        let port = offset.checked_sub(MASKED_OUT).expect("unmasked GPIO write");
        let pad = Pad::at(port);
        let select = WRITE_ENABLE * pad.mask();
        let requested = if value == select {
            Level::Low
        } else {
            Level::High
        };
        if pad == Pbb4 && self.drop_light.get() == Some(requested) {
            self.drop_light.set(None);
            return;
        }
        let level = if value == select {
            self.high.borrow_mut().remove(&pad);
            Level::Low
        } else {
            assert_eq!(value, select | pad.mask());
            self.high.borrow_mut().insert(pad);
            Level::High
        };
        self.events.push(Event::Pin(pad, level));
    }
}

pub enum Mux {
    Driven,
    Tristate(Pad),
}

impl Registers for Mux {
    fn read(&self, offset: usize) -> u32 {
        const TRISTATE: u32 = 1 << 4;
        // The ARM replay checks the exact mapping to these four pads.
        const PH3: usize = 0x21c;
        const PI4: usize = 0x24c;
        const PS2: usize = 0x2e4;
        const PBB4: usize = 0x29c;
        let pin = match offset {
            PH3 => Ph3,
            PI4 => Pi4,
            PS2 => Ps2,
            PBB4 => Pbb4,
            _ => panic!("unknown pinmux register {offset:#x}"),
        };
        match self {
            Self::Tristate(selected) if *selected == pin => TRISTATE,
            _ => 0,
        }
    }

    fn write(&self, _: usize, _: u32) {
        panic!("no pad changes")
    }
}
