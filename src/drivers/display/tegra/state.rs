//! Read-only evidence about a firmware display. No observation here grants
//! exclusive ownership of the panel supplies.
use crate::drivers::Registers;

pub struct Inputs {
    pub reset_h: u32,
    pub reset_u: u32,
    pub gates_w: u32,
    pub reset_w: u32,
    pub plld: u32,
    pub plld_misc: u32,
    pub pad: u32,
    /// Reset, positive bias, negative bias and backlight enable.
    pub pins: [u32; 4],
}

impl Inputs {
    pub fn links_accessible(&self) -> bool {
        const LP: u32 = (1 << 19) | (1 << 20);
        self.gates_w & !self.reset_w & LP == LP
            && self.plld & self.plld_misc & (1 << 30) != 0
            && self.pad & 2 != 0
    }

    pub fn panel_enabled(&self) -> bool {
        // CNF + OE + OUT indicate a driven high pin. IN may be disabled.
        self.pins[..3].iter().all(|pin| pin & 7 == 7)
    }
}

pub struct Link(pub [u32; 6]);

impl Link {
    pub fn read(io: &impl Registers) -> Self {
        Self([0x0b, 0x10, 0x15, 0x53, 0x54, 0x55].map(|reg| io.read(4 * reg)))
    }

    fn video(&self, start: u32, columns: u32) -> bool {
        let [power, control, status, ganged, offset, size] = self.0;
        // RGB888, four lanes, DC A, video enabled, host mode disabled.
        power & 1 != 0
            && control & 0x3037 == 0x3032
            && status & 0x300 == 0
            && ganged & 1 != 0
            && offset == start
            && size == columns << 16 | columns
    }
}

pub struct HeadState {
    pub registers: [u32; 8],
    pub continuous: bool,
    pub links: Option<[Link; 2]>,
}

impl HeadState {
    pub fn streaming(&self, inputs: &Inputs) -> bool {
        let width = self.registers[6] & 0xffff;
        self.continuous
            && inputs.panel_enabled()
            && width > 0
            && width.is_multiple_of(2)
            && self.links.as_ref().is_some_and(|[left, right]| {
                left.video(0, width / 2) && right.video(width / 2, width / 2)
            })
    }
}
