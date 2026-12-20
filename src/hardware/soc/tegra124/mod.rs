//! Clock and power ownership during a firmware handoff.
use super::mmio::Mmio;
#[cfg(feature = "display")]
use k0::drivers::display::tegra::{car, state::Skip};
use k0::drivers::{Registers, Timer};

// t12x/arapbpm.h, offsets relative to the PMC window at 0x7000e400.
const PWRGATE_STATUS: usize = 0x38;
#[cfg(feature = "display")]
const CLAMP_STATUS: usize = 0x2c;
#[cfg(feature = "display")]
const DIS: u32 = 1 << 18;

#[cfg(feature = "display")]
mod panel;
#[cfg(feature = "storage")]
mod sdmmc;
#[cfg(feature = "storage")]
pub use sdmmc::Sdmmc;

const CAR_BASE: usize = 0x60006000;
const CAR_SIZE: usize = 0x1000;
type Car = Mmio<CAR_BASE, CAR_SIZE>;
type Pmc = Mmio<0x7000e400, 0x400>;
#[cfg(feature = "storage")]
pub type Sdmmc4 = Mmio<{ sdmmc::BASE }, { sdmmc::SIZE }>;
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
pub fn acquire(_access: crate::hardware::entry::PeripheralAccess) -> (Clocks, Counter) {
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
            self.pmc.read(PWRGATE_STATUS),
            self.car.read(0x164),
        ]
    }

    #[cfg(feature = "storage")]
    fn live(&self, mask: u32) -> bool {
        self.car.read(0x10) & !self.car.read(0x04) & mask == mask
    }

    #[cfg(feature = "storage")]
    pub fn with_sdmmc<O>(
        &mut self,
        host: Sdmmc,
        run: impl FnOnce(&mut Sdmmc4, bool) -> O,
    ) -> Option<O> {
        if self.live(1 << host.gate()) {
            // SAFETY: SDMMC4 is clocked and out of reset. Active reads
            // additionally require the 51 MHz source assumed by the divider.
            let mut io = unsafe { Sdmmc4::take() };
            Some(run(&mut io, self.car.read(0x164) == 14))
        } else {
            None
        }
    }

    #[cfg(feature = "display")]
    pub fn display_translation(&self) -> [u32; 3] {
        // SAFETY: the Tegra124 memory controller is live while executing
        // from DRAM. Only read the SMMU config, client gates and DC ASID.
        let mc = unsafe { Mmio::<0x7001_9000, 0x1000>::take() };
        [0x010, 0x228, 0x240].map(|reg| mc.read(reg))
    }

    #[cfg(feature = "display")]
    fn check_power(&self, mask: u32) -> Result<(), Skip> {
        let status = self.pmc.read(PWRGATE_STATUS);
        if status == u32::MAX || status & mask != mask {
            return Err(Skip::Power);
        }
        if self.pmc.read(CLAMP_STATUS) & mask != 0 {
            return Err(Skip::Isolation);
        }
        Ok(())
    }

    #[cfg(feature = "display")]
    fn display_parents(&self) -> Result<car::PllD, Skip> {
        let host_source = car::host1x_source(&self.car);
        if host_source != car::HOST1X_PLLP_OUT0 {
            return Err(Skip::HostSource(host_source));
        }
        car::PllP::read(&self.car).check().map_err(Skip::HostPll)?;
        if !car::display_uses_plld(&self.car) {
            return Err(Skip::Source);
        }
        let pll = car::PllD::read(&self.car);
        if !pll.running() {
            return Err(Skip::Pll);
        }
        Ok(pll)
    }

    #[cfg(feature = "display")]
    fn dsi_clocks_live(&self) -> bool {
        car::live(&self.car, car::GATES_H, car::RESET_H, car::DSIA)
            && car::live(&self.car, car::GATES_U, car::RESET_U, car::DSIB)
    }

    #[cfg(feature = "display")]
    pub fn with_display<T>(
        &mut self,
        timer: &impl Timer,
        run: impl FnOnce(&mut DisplayA, bool, &Self) -> T,
    ) -> Result<T, Skip> {
        const HOST1X_SETTLE_US: u32 = 10;
        let gates = self.car.read(car::GATES_L);
        if gates == u32::MAX
            || gates & car::DISP1 == 0
            || self.car.read(car::RESET_L) & (car::HOST1X | car::DISP1) != 0
        {
            return Err(Skip::HeadClock);
        }
        self.check_power(DIS)?;
        self.display_parents()?;
        let gated = gates & car::HOST1X == 0;
        if gated {
            self.car.write(car::SET_L, car::HOST1X);
        }
        // Every early return from the borrow still restores the original gate.
        let result = (|| {
            if !car::live(
                &self.car,
                car::GATES_L,
                car::RESET_L,
                car::HOST1X | car::DISP1,
            ) {
                return Err(Skip::HostClock);
            }
            if gated && !timer.delay(HOST1X_SETTLE_US) {
                return Err(Skip::HostDelay);
            }
            self.check_power(DIS)?;
            self.display_parents()?;
            // SAFETY: the display domain and its clocks are accessible until return.
            let mut io = unsafe { DisplayA::take() };
            Ok(run(&mut io, self.dsi_clocks_live(), self))
        })();
        if gated {
            self.car.write(car::CLEAR_L, car::HOST1X);
        }
        result
    }
}
