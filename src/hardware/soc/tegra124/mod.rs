//! Clock and power ownership during a firmware handoff.
use super::mmio::Mmio;
#[cfg(feature = "display")]
use k0::drivers::display::tegra::{
    car,
    state::{Skip, Translation},
};
#[cfg(any(feature = "sd", feature = "display"))]
use k0::drivers::gpio::tegra::{Pin, Sample};
use k0::drivers::{Registers, Timer, clock::tegra124 as gates};

// t12x/arapbpm.h, offsets relative to the PMC window at 0x7000e400.
const PWRGATE_STATUS: usize = 0x38;
#[cfg(feature = "display")]
const CLAMP_STATUS: usize = 0x2c;
#[cfg(feature = "display")]
const DIS: u32 = 1 << 18;

#[cfg(feature = "storage")]
mod i2c;
#[cfg(feature = "display")]
mod panel;
#[cfg(feature = "storage")]
mod sdmmc;
#[cfg(feature = "storage")]
pub use sdmmc::Sdmmc;

const CAR_BASE: usize = 0x60006000;
const CAR_SIZE: usize = 0x1000;
const GPIO_BASE: usize = 0x6000_d000;
const GPIO_SIZE: usize = 0x1000;
#[cfg(any(feature = "sd", feature = "display"))]
type Gpio = Mmio<GPIO_BASE, GPIO_SIZE>;
type Pinmux = Mmio<0x7000_3000, 0x1000>;
#[cfg(feature = "display")]
type ApbMisc = Mmio<0x7000_0000, 0x1000>;
#[cfg(feature = "display")]
type DsiA = Mmio<0x5430_0000, 0x1000>;
#[cfg(feature = "display")]
type DsiB = Mmio<0x5440_0000, 0x1000>;
#[cfg(any(feature = "display", feature = "verify"))]
type Mc = Mmio<0x7001_9000, 0x1000>;
type Car = Mmio<CAR_BASE, CAR_SIZE>;
type Pmc = Mmio<0x7000e400, 0x400>;
#[cfg(feature = "sd")]
pub type Sdmmc3 = Mmio<{ sdmmc::SD_BASE }, { sdmmc::SIZE }>;
#[cfg(feature = "sd")]
impl k0::drivers::mmc::tegra::Monitor for Sdmmc3 {}
#[cfg(feature = "storage")]
pub type Sdmmc4 = Mmio<{ sdmmc::BASE }, { sdmmc::SIZE }>;
#[cfg(feature = "storage")]
type EmmcHost<'a> =
    k0::drivers::mmc::tegra::Host<'a, Sdmmc4, gates::sdmmc::Source<'a, Car, Counter>, Counter, Gma>;
// APB_MISC_GP_GMACFGPADCTRL, Tegra K1 TRM 18.1.3.24.
#[cfg(feature = "storage")]
type Gma = Mmio<0x7000_0900, 4>;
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
    #[cfg(feature = "icache")]
    sole: Option<super::SoleCpu>,
}

/// The privileged caller has exclusive use of the chip for this boot.
pub fn acquire(_access: crate::hardware::entry::PeripheralAccess) -> (Clocks, Counter) {
    // SAFETY: CAR, PMC and TIMERUS are always accessible on this entry path.
    unsafe {
        (
            Clocks {
                car: Car::take(),
                pmc: Pmc::take(),
                // The entry proof is consumed, so no second one exists.
                #[cfg(feature = "icache")]
                sole: Some(super::SoleCpu(())),
            },
            Counter(Mmio::take()),
        )
    }
}

/// The fast cluster, Tegra K1 TRM 14.1.1. It has no ECC or parity, so L2CTLR
/// needs only its RAM latency before the caches are enabled.
#[cfg(feature = "icache")]
pub mod fast_cluster {
    /// Cortex-A15 r3p3.
    pub const MIDR: u32 = 0x413f_c0f3;
    pub const L2_DATA_CYCLES: u32 = 3;
}

/// Partitions of APBDEV_PMC_PWRGATE_STATUS_0, Tegra K1 TRM 9.2.15. A set bit
/// means that the partition is powered.
#[cfg(feature = "icache")]
mod partition {
    /// CE0 and C0NC, the non-CPU part of the fast cluster with its L2.
    pub const BOOT_CPU: u32 = (1 << 14) | (1 << 15);
    /// CE1 to CE3, the companion core CELP and its cluster part C1NC.
    pub const OTHER_CPUS: u32 = (0b111 << 9) | (1 << 12) | (1 << 16);
}

impl Clocks {
    /// The raw partition status, for a measurement.
    #[cfg(feature = "app-profile")]
    pub fn partitions(&self) -> u32 {
        self.pmc.read(PWRGATE_STATUS)
    }

    /// Hand out the proof once. k0 never powers a CPU on, so the answer stays
    /// valid until Linux.
    #[cfg(feature = "icache")]
    pub fn sole_cpu(&mut self) -> Option<super::SoleCpu> {
        use partition::{BOOT_CPU, OTHER_CPUS};
        let powered = self.pmc.read(PWRGATE_STATUS) & (BOOT_CPU | OTHER_CPUS);
        self.sole.take().filter(|_| powered == BOOT_CPU)
    }

    #[cfg(feature = "storage")]
    pub fn sku(&self) -> Option<u8> {
        const FUSE: u32 = 1 << (39 - 32);
        const SKU_INFO: usize = 0x110;
        if !gates::live(&self.car, gates::GATES_H, gates::RESET_H, FUSE) {
            return None;
        }
        // SAFETY: the fuse shadow bank is clocked and out of reset.
        let fuses = unsafe { Mmio::<0x7000_f800, 0x400>::take() };
        Some(fuses.read(SKU_INFO) as u8)
    }

    #[cfg(feature = "handoff")]
    pub fn request_bootloader(&mut self) {
        k0::drivers::reset::tegra124::bootloader(&mut self.pmc);
    }

    #[cfg(any(feature = "sd", feature = "display"))]
    pub fn sample_pin(&self, pin: Pin) -> Sample {
        // SAFETY: GPIO and pinmux stay accessible on this entry. No
        // register capability escapes the synchronous sample.
        let (gpio, mux) = unsafe { (Gpio::take(), Pinmux::take()) };
        pin.sample(&gpio, &mux)
    }

    #[cfg(feature = "sd")]
    pub fn with_sd<O>(&mut self, host: Sdmmc, run: impl FnOnce(&mut Sdmmc3) -> O) -> Option<O> {
        const BANK_U: u32 = 64;
        if host.gate() != gates::SDMMC3_GATE
            || !gates::live(
                &self.car,
                gates::GATES_U,
                gates::RESET_U,
                1 << (gates::SDMMC3_GATE - BANK_U),
            )
            || self.car.read(gates::SDMMC3_SOURCE) != gates::SDMMC_PLLP_51MHZ
        {
            return None;
        }
        // SAFETY: the CAR gate and reset of the fixed SDMMC3 window are live.
        let mut io = unsafe { Sdmmc3::take() };
        k0::drivers::mmc::sdhci::sd_ready(&io).then(|| run(&mut io))
    }

    pub fn snapshot(&self) -> [u32; 6] {
        [
            self.car.read(gates::GATES_L),
            self.car.read(gates::RESET_L),
            self.car.read(gates::GATES_H),
            self.car.read(gates::GATES_U),
            self.pmc.read(PWRGATE_STATUS),
            self.car.read(gates::SDMMC4_SOURCE),
        ]
    }

    #[cfg(feature = "storage")]
    pub fn with_sdmmc<O>(
        &mut self,
        host: Sdmmc,
        timer: &Counter,
        routed: impl FnOnce(k0::drivers::mmc::tegra::Signals) -> bool,
        run: impl FnOnce(&mut EmmcHost<'_>, bool, Option<k0::drivers::mmc::tegra::Signals>) -> O,
    ) -> Option<O> {
        if host.gate() == gates::SDMMC4_GATE
            && gates::live(&self.car, gates::GATES_L, gates::RESET_L, 1 << host.gate())
        {
            // SAFETY: SDMMC4 is clocked and out of reset. Active reads
            // additionally require the 51 MHz source assumed by the divider.
            let mut io = unsafe { Sdmmc4::take() };
            use k0::drivers::clock::SdmmcClock;
            let source = gates::sdmmc::Source::sdmmc4(&mut self.car, timer);
            let ready = source.entry_selected();
            // SAFETY: this exclusive lease covers only SDMMC4's drive
            // register. The display's APB_MISC borrow has already ended.
            let drive = k0::drivers::mmc::tegra::DriveGroup::new(unsafe { Gma::take() });
            let signals = source.ready().then(|| {
                // SAFETY: always-on pinmux, sampled read-only for routing.
                let mux = unsafe { Pinmux::take() };
                sdmmc::sdmmc4_signals(drive.read(), &mux)
            });
            let mut wiring = host.wiring;
            if !signals.is_some_and(routed) {
                wiring.hs200_hz = 0;
                wiring.ddr_hz = 0;
            }
            let mut port = k0::drivers::mmc::tegra::Host::new(
                &mut io, source, timer, host.width, wiring, drive,
            );
            Some(run(&mut port, ready, signals))
        } else {
            None
        }
    }

    #[cfg(feature = "display")]
    pub fn display_translation(&self) -> Translation {
        const SMMU_CONFIG: usize = 0x010;
        const SMMU_TRANSLATION_ENABLE_0: usize = 0x228;
        const SMMU_DC_ASID: usize = 0x240;
        // SAFETY: the Tegra124 memory controller is live while executing
        // from DRAM. Only read the SMMU config, client gates and DC ASID.
        let mc = unsafe { Mc::take() };
        Translation {
            smmu_config: mc.read(SMMU_CONFIG),
            client_gates: mc.read(SMMU_TRANSLATION_ENABLE_0),
            dc_asid: mc.read(SMMU_DC_ASID),
        }
    }

    /// Read the external memory window once. The value can be all ones.
    #[cfg(any(feature = "verify", feature = "ram-info"))]
    pub fn memory_aperture(&self) -> k0::drivers::memory::tegra124::Aperture {
        use k0::drivers::memory::tegra124::{Aperture, EMEM_CFG};
        // SAFETY: the Tegra124 memory controller is live while executing
        // from DRAM. This is one aligned read of a register without side
        // effects.
        let mc = unsafe { Mc::take() };
        Aperture(mc.read(EMEM_CFG))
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
