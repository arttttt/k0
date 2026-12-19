//! Clock and power ownership during a firmware handoff.
use super::mmio::Mmio;
use k0::drivers::{Registers, Timer};

type Car = Mmio<0x60006000, 0x1000>;
type Pmc = Mmio<0x7000e400, 0x400>;
#[cfg(feature = "storage")]
pub type Sdmmc4 = Mmio<0x700b0600, 0x200>;
#[cfg(feature = "display")]
type DisplayA = Mmio<0x54200000, 0x4000>;

pub struct Counter(Mmio<0x60005010, 4>);

impl Timer for Counter {
    fn now(&self) -> u32 {
        self.0.read(0)
    }
}

pub struct Clocks {
    car: Car,
    pmc: Pmc,
}

/// The privileged caller has exclusive use of the chip for this boot.
pub fn acquire(_access: crate::entry::PeripheralAccess) -> (Clocks, Counter) {
    #[expect(
        unsafe_code,
        reason = "consume the entry proof for always-on registers"
    )]
    // SAFETY: CAR, PMC and TIMERUS are always accessible on this entry path.
    unsafe {
        (
            Clocks {
                car: Car::take(),
                pmc: Pmc::take(),
            },
            Counter(Mmio::take()),
        )
    }
}

impl Clocks {
    pub fn snapshot(&self) -> [u32; 6] {
        [
            self.car.read(0x10),
            self.car.read(0x04),
            self.car.read(0x14),
            self.car.read(0x18),
            self.pmc.read(0x38),
            self.car.read(0x164),
        ]
    }

    fn live(&self, mask: u32) -> bool {
        self.car.read(0x10) & !self.car.read(0x04) & mask == mask
    }

    #[cfg(feature = "storage")]
    pub fn with_sdmmc4(&mut self, run: impl FnOnce(&mut Sdmmc4, bool)) {
        if self.live(1 << 15) {
            // SAFETY: SDMMC4 is clocked and out of reset. Active reads
            // additionally require the 51 MHz source assumed by the divider.
            #[expect(unsafe_code, reason = "SDMMC4 clock and reset checked above")]
            let mut io = unsafe { Sdmmc4::take() };
            run(&mut io, self.car.read(0x164) == 14);
        }
    }

    #[cfg(feature = "display")]
    pub fn with_display(&mut self, timer: &impl Timer, run: impl FnOnce(&mut DisplayA, bool)) {
        const HOST1X: u32 = 1 << 28;
        if !self.live(1 << 27)
            || self.car.read(0x04) & HOST1X != 0
            || self.pmc.read(0x38) & (1 << 18) == 0
        {
            return;
        }
        let gated = !self.live(HOST1X);
        if gated {
            self.car.write(0x320, HOST1X);
        }
        if !gated || (self.live(HOST1X) && timer.delay(10)) {
            let dsi = self.car.read(0x14) & (1 << 16) != 0 && self.car.read(0x18) & (1 << 18) != 0;
            // SAFETY: the display domain and its clocks are accessible until return.
            #[expect(unsafe_code, reason = "display clocks and power checked above")]
            let mut io = unsafe { DisplayA::take() };
            run(&mut io, dsi);
        }
        if gated {
            self.car.write(0x324, HOST1X);
        }
    }
}
