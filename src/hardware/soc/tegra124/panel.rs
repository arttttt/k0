//! Sample the board's display signals without taking over any pins or links.
use super::{Clocks, Mmio, Registers, Timer};
use k0::drivers::display::tegra::Display;
use k0::drivers::display::tegra::state::{HeadState, Inputs, Link};

impl Clocks {
    pub fn panel_state(
        &mut self,
        timer: &impl Timer,
        pins: [(u8, u16); 4],
        mode: (u16, u16),
    ) -> (Inputs, Option<HeadState>) {
        let inputs = self.panel_inputs(pins);
        let mut head = None;
        self.with_display(timer, |io, ready, soc| {
            let display = Display::new(io, timer, mode.0, mode.1);
            let links = soc.dsi_state(ready, &inputs);
            let registers = display.snapshot();
            let size = u32::from(mode.1) << 16 | u32::from(mode.0);
            head = Some(HeadState {
                registers,
                continuous: registers[6] == size && display.continuous(),
                links,
            });
        });
        (inputs, head)
    }

    fn panel_inputs(&self, pins: [(u8, u16); 4]) -> Inputs {
        // SAFETY: the firmware entry keeps GPIO and APB_MISC accessible.
        // Sample only GPIO state, pinmux and the MIPI pad selector.
        let (gpio, misc, mux) = unsafe {
            (
                Mmio::<0x6000_d000, 0x1000>::take(),
                Mmio::<0x7000_0000, 0x1000>::take(),
                Mmio::<0x7000_3000, 0x1000>::take(),
            )
        };
        Inputs {
            reset_h: self.car.read(0x08),
            reset_u: self.car.read(0x0c),
            gates_w: self.car.read(0x364),
            lp_sources: [self.car.read(0x620), self.car.read(0x624)],
            plld: self.car.read(0xd0),
            plld_misc: self.car.read(0xdc),
            pad: misc.read(0x820),
            pins: pins.map(|(pin, offset)| {
                let pad = mux.read(usize::from(offset));
                (pad << 8) | k0::drivers::gpio::tegra::Pin(pin).sample(&gpio)
            }),
        }
    }

    fn dsi_state(&self, ready: bool, inputs: &Inputs) -> Option<[Link; 2]> {
        // The display callback holds HOST1X and checks DIS and both DSI
        // gates/resets. Also require SOR, both LP clocks and PLLD output.
        if !ready || self.pmc.read(0x38) & (1 << 17) == 0 || !inputs.links_accessible() {
            return None;
        }
        // SAFETY: both hosts are accessible for this synchronous snapshot.
        let (a, b) = unsafe {
            (
                Mmio::<0x5430_0000, 0x1000>::take(),
                Mmio::<0x5440_0000, 0x1000>::take(),
            )
        };
        Some([Link::read(&a), Link::read(&b)])
    }
}
