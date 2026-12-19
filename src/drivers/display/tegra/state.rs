//! Read-only evidence about a firmware display. No observation here grants
//! exclusive ownership of the panel supplies.
use crate::drivers::{Registers, gpio::tegra::Sample};

/// Named signals keep the board wiring and its sampled state in sync.
#[derive(Clone, Copy)]
pub struct PanelSignals<T> {
    pub reset: T,
    pub vsp: T,
    pub vsn: T,
    pub backlight_io: T,
}

impl<T> PanelSignals<T> {
    pub fn map<U>(self, mut read: impl FnMut(T) -> U) -> PanelSignals<U> {
        PanelSignals {
            reset: read(self.reset),
            vsp: read(self.vsp),
            vsn: read(self.vsn),
            backlight_io: read(self.backlight_io),
        }
    }
}

pub struct Inputs {
    pub reset_h: u32,
    pub reset_u: u32,
    pub gates_w: u32,
    pub lp_sources: [u32; 2],
    pub plld: u32,
    pub plld_misc: u32,
    pub pad: u32,
    pub pins: PanelSignals<Sample>,
}

impl Inputs {
    pub fn links_accessible(&self) -> bool {
        const LP: u32 = (1 << 19) | (1 << 20);
        // Reject bypass, missing reference, alternate DSI source and
        // a missing lock when lock detection is enabled.
        self.gates_w != u32::MAX
            && self.gates_w & LP == LP
            && self.lp_sources.iter().all(|v| matches!(v >> 29, 0 | 2 | 6))
            && self.plld & 0xe200_0000 == 1 << 30
            && self.plld_misc & (1 << 30) != 0
            && (self.plld_misc & (1 << 22) == 0 || self.plld & (1 << 27) != 0)
            && self.pad != u32::MAX
            && self.pad & 2 != 0
    }

    pub fn panel_requested(&self) -> bool {
        // A running panel can have its backlight turned off.
        self.pins.reset.output() == Some(true)
            && self.pins.vsp.output() == Some(true)
            && self.pins.vsn.output() == Some(true)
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
            && control & 0x3_333f == 0x3032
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
            && inputs.panel_requested()
            && width > 0
            && width.is_multiple_of(2)
            && self.registers[0] & 0x60 == 0x20
            && self.registers[5] & (1 << 29) != 0
            && self.links.as_ref().is_some_and(|[left, right]| {
                left.video(0, width / 2) && right.video(width / 2, width / 2)
            })
    }
}
