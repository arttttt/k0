//! Independent reset and clock model for a cold, powered domain.
use super::*;
use k0::drivers::{
    Registers,
    display::tegra::{
        Host,
        startup::{Error, Exclusive, Resources},
    },
};
pub struct Owner(pub bool);
impl Exclusive for Owner {
    fn cold_and_isolated(&self) -> bool {
        self.0
    }
}
#[derive(Default)]
pub struct Bank {
    words: RefCell<std::collections::BTreeMap<usize, u32>>,
    lost: Option<usize>,
    writes: Cell<usize>,
}
impl Bank {
    pub fn cold() -> Self {
        const ENABLED_LOCKED: u32 = (1 << 30) | (1 << 27);
        const OSC_12MHZ: u32 = 8 << 28;
        const PLLD_645MHZ: u32 = ENABLED_LOCKED | (645 << 8) | 12;
        const HOST_AND_DC: u32 = (1 << 28) | (1 << 27);
        const DSIA_CAL: u32 = (1 << 16) | (1 << 24);
        const DSIB: u32 = 1 << 18;
        let bank = Self::default();
        bank.words.borrow_mut().extend([
            (0x10, HOST_AND_DC),
            (0x14, DSIA_CAL),
            (0x18, DSIB),
            (0x50, OSC_12MHZ),
            (0xa0, ENABLED_LOCKED),
            (0xac, 1 << 18),
            (0xd0, PLLD_645MHZ),
            (0xdc, (1 << 30) | (1 << 22)),
            (0x138, 2 << 29),
            (0x364, 1 << 20),
            (0x624, 10),
        ]);
        bank
    }
}
impl Registers for Bank {
    fn read(&self, reg: usize) -> u32 {
        self.words.borrow().get(&reg).copied().unwrap_or_default()
    }
    fn write(&self, reg: usize, value: u32) {
        self.writes.set(self.writes.get() + 1);
        if self.lost == Some(reg) {
            return;
        }
        let (dst, word) = match reg {
            0x308 => (8, self.read(8) | value),
            0x30c => (8, self.read(8) & !value),
            0x310 => (12, self.read(12) | value),
            0x314 => (12, self.read(12) & !value),
            0x448 => (0x364, self.read(0x364) | value),
            _ => (reg, value),
        };
        self.words.borrow_mut().insert(dst, word);
    }
}
#[test]
fn preparation_checks_ownership_and_each_reset_before_host_writes() {
    for lost in [
        None,
        Some(0x308),
        Some(0x310),
        Some(0x30c),
        Some(0x314),
        Some(0x620),
        Some(0x448),
        Some(0x820),
    ] {
        let mut clocks = Bank::cold();
        let mut misc = Bank::default();
        let head = Bank::default();
        let mut owner = Owner(false);
        clocks.lost = lost;
        misc.lost = lost;
        let clock = Clock::default();
        let a = DsiHost::reset();
        let b = DsiHost::reset();
        let mut resources = Resources {
            clocks: &mut clocks,
            misc: &mut misc,
            owner: &mut owner,
        };
        let run = |r: &mut Resources<'_, Bank, Bank, Owner>, b: &DsiHost| {
            r.prepare(&head, &a, b, &clock, 214_824_000, TIMING).err()
        };
        assert_eq!(run(&mut resources, &b), Some(Error::Ownership));
        resources.owner.0 = true;
        assert_eq!(
            run(&mut resources, &DsiHost::streaming()),
            Some(Error::Busy(Host::B))
        );
        assert_eq!(
            resources.clocks.writes.get() + resources.misc.writes.get(),
            0
        );
        let expected = match lost {
            Some(0x308 | 0x30c) => Some(Error::Reset(Host::A)),
            Some(0x310 | 0x314) => Some(Error::Reset(Host::B)),
            Some(0x820) => Some(Error::Pad),
            Some(_) => Some(Error::Clock(Host::A)),
            None => None,
        };
        assert_eq!(run(&mut resources, &b), expected);
        if lost.is_none() {
            assert_eq!(misc.read(0x820), 2);
            assert_eq!(clocks.read(0x364), 3 << 19);
        }
    }
}
