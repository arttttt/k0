//! Register banks owned by the synthetic APP boot. No physical addresses.
use core::cell::Cell;
use k0::{
    drivers::{Registers, watchdog::tegra124},
    loader::release::{plan::WatchdogState, trial::app::Watchdog},
};

const PTV: usize = 0;
const TIMER_ENABLED: u32 = 1 << 31;
const CFG: usize = 0;
const STATUS: usize = 4;
const COMMAND: usize = 8;
const START: u32 = 1;
const ENABLED: u32 = 1;

#[derive(Default)]
struct Timer5(Cell<u32>);
impl Registers for Timer5 {
    fn read(&self, reg: usize) -> u32 {
        assert_eq!(reg, PTV);
        self.0.get()
    }
    fn write(&self, reg: usize, value: u32) {
        assert_eq!(reg, PTV);
        self.0.set(value);
    }
}

#[derive(Default)]
struct Wdt0 {
    cfg: Cell<u32>,
    status: Cell<u32>,
    reject_config: bool,
    lose_status: bool,
}
impl Registers for Wdt0 {
    fn read(&self, reg: usize) -> u32 {
        match reg {
            CFG => self.cfg.get(),
            STATUS if self.lose_status => 0,
            STATUS => self.status.get(),
            _ => panic!(),
        }
    }
    fn write(&self, reg: usize, value: u32) {
        assert_eq!(self.status.get(), 0);
        match reg {
            CFG if !self.reject_config => self.cfg.set(value),
            CFG => {}
            COMMAND if value == START => {
                assert_ne!(self.cfg.get(), 0);
                self.status.set(ENABLED);
            }
            _ => panic!(),
        }
    }
}

pub struct Pair<'a> {
    timer: Timer5,
    wdt: Wdt0,
    readback: &'a Cell<u8>,
}
impl<'a> Pair<'a> {
    pub fn new(op: u32, readback: &'a Cell<u8>) -> Self {
        let wdt = Wdt0 {
            reject_config: op == super::ARM_FAILED,
            lose_status: op == super::UNCERTAIN,
            ..Wdt0::default()
        };
        let timer = Timer5::default();
        if op == super::NO_WATCHDOG {
            timer.0.set(TIMER_ENABLED);
        }
        Self {
            timer,
            wdt,
            readback,
        }
    }

    pub fn snapshot(&self) -> [u32; 3] {
        [
            self.timer.read(PTV),
            self.wdt.read(CFG),
            self.wdt.read(STATUS),
        ]
    }
}
impl Watchdog for Pair<'_> {
    fn ready(&self, ms: u32) -> bool {
        tegra124::supports_period(ms) && tegra124::available(&self.timer, &self.wdt)
    }

    fn arm(&mut self, ms: u32) -> WatchdogState {
        assert_eq!(self.readback.get(), 3);
        match tegra124::start(&mut self.timer, &mut self.wdt, ms) {
            Ok(()) => WatchdogState::Armed,
            Err(tegra124::Failure::Inactive) => WatchdogState::Off,
            Err(tegra124::Failure::Uncertain) => WatchdogState::Uncertain,
        }
    }
}
