//! Sample the board's display signals without taking over any pins or links.
use super::{Clocks, Mmio, Registers, Timer};
use k0::drivers::display::tegra::Display;
use k0::drivers::display::tegra::state::{HeadState, Inputs, Link};

impl Clocks {
    pub fn panel_state(
        &mut self,
        timer: &impl Timer,
        pins: [u8; 4],
        mode: (u16, u16),
    ) -> (Inputs, Option<HeadState>) {
        let inputs = self.panel_inputs(pins);
        let mut head = None;
        self.with_display(timer, |io, ready, soc| {
            let display = Display::new(io, timer, mode.0, mode.1);
            let links = soc.dsi_state(ready, &inputs);
            head = Some(HeadState {
                registers: display.snapshot(),
                continuous: display.continuous(),
                links,
            });
        });
        (inputs, head)
    }

    fn panel_inputs(&self, pins: [u8; 4]) -> Inputs {
        // SAFETY: the firmware entry keeps GPIO and APB_MISC accessible.
        // Sample only the input/output latches and the MIPI pad selector.
        let (gpio, misc) = unsafe {
            (
                Mmio::<0x6000_d000, 0x1000>::take(),
                Mmio::<0x7000_0000, 0x1000>::take(),
            )
        };
        Inputs {
            reset_h: self.car.read(0x08),
            reset_u: self.car.read(0x0c),
            gates_w: self.car.read(0x364),
            reset_w: self.car.read(0x35c),
            plld: self.car.read(0xd0),
            plld_misc: self.car.read(0xdc),
            pad: misc.read(0x820),
            pins: pins.map(|pin| {
                let pin = usize::from(pin);
                let port = (pin / 32) * 0x100 + (pin / 8 % 4) * 4;
                (0..4).fold(0, |value, field| {
                    let bit = gpio.read(port + 0x10 * field) >> (pin % 8) & 1;
                    value | (bit << field)
                })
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
