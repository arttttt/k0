//! Read-only GPIO samples and display evidence during firmware handoff.
use super::{Clocks, DIS, Mmio, Registers, Timer};
use k0::drivers::display::tegra::{
    Display, Resolution,
    car::{self, PllD},
    state::{HeadState, Inputs, Link, Links, Skip},
};
use k0::drivers::gpio::tegra::{Pin, Sample};

const SOR: u32 = 1 << 17;
const MIPI_PAD_CTRL: usize = 0x820;

impl Clocks {
    pub fn sample_pin(&self, pin: Pin) -> Sample {
        // SAFETY: GPIO and pinmux stay accessible on this entry. No
        // register capability escapes the synchronous sample.
        let (gpio, mux) = unsafe {
            (
                Mmio::<0x6000_d000, 0x1000>::take(),
                Mmio::<0x7000_3000, 0x1000>::take(),
            )
        };
        pin.sample(&gpio, &mux)
    }

    pub fn panel_state(
        &mut self,
        timer: &impl Timer,
        mode: Resolution,
    ) -> (Inputs, Result<HeadState, Skip>) {
        // SAFETY: the firmware entry keeps APB_MISC accessible.
        let misc = unsafe { Mmio::<0x7000_0000, 0x1000>::take() };
        let inputs = Inputs {
            reset_h: self.car.read(car::RESET_H),
            reset_u: self.car.read(car::RESET_U),
            gates_w: self.car.read(car::GATES_W),
            display_source: car::display_source(&self.car),
            lp_sources: [car::LP_SOURCE_A, car::LP_SOURCE_B].map(|reg| self.car.read(reg)),
            plld: PllD::read(&self.car),
            pad: misc.read(MIPI_PAD_CTRL),
        };
        let head = self.with_display(timer, |io, ready, soc| {
            let display = Display::new(io, timer, mode);
            let dc = display.snapshot();
            let links = if !ready {
                Err(Skip::LinkClock)
            } else if !inputs.dsib_routed() {
                Err(Skip::Routing)
            } else {
                display.check_video(&dc).and_then(|()| soc.video_links())
            };
            HeadState { dc, links }
        });
        (inputs, head)
    }

    fn video_links(&self) -> Result<Links, Skip> {
        // Recheck hardware after DC inspection. No cached trace or board
        // value can grant access. LP receive clocks are needed separately
        // for panel transactions, never issued by this six-register probe.
        if !self.display_parents()?.feeds_dsi() {
            return Err(Skip::Source);
        }
        self.check_power(DIS | SOR)?;
        if !car::live(
            &self.car,
            car::GATES_L,
            car::RESET_L,
            car::DISP1 | car::HOST1X,
        ) {
            return Err(Skip::HostClock);
        }
        if !self.dsi_clocks_live() {
            return Err(Skip::LinkClock);
        }
        // SAFETY: both hosts are accessible under the exclusive, stable
        // firmware clock tree. The HOST1X borrow spans both reads.
        let (a, b) = unsafe {
            (
                Mmio::<0x5430_0000, 0x1000>::take(),
                Mmio::<0x5440_0000, 0x1000>::take(),
            )
        };
        Ok(Links {
            a: Link::read(&a),
            b: Link::read(&b),
        })
    }
}
