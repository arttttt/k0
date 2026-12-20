use super::Trace;
use crate::drivers::display::tegra::{
    car,
    state::{DcState, HeadState, Inputs, Link},
};
use crate::drivers::gpio::tegra::Sample;

/// Optional raw samples in the Mocha diagnostic format. Absence leaves a
/// blank slot. Logical interpretation belongs to the board.
pub struct PanelPins {
    pub reset: Option<Sample>,
    pub vsp: Option<Sample>,
    pub vsn: Option<Sample>,
    pub backlight_io: Option<Sample>,
}

pub enum Stream {
    Running,
    Unknown,
}
use crate::drivers::{Registers, Timer, display::tegra::Display};

pub fn inspect<R: Registers, T: Timer>(
    mut display: Display<'_, R, T>,
    active: bool,
    trace: &mut Trace<'_>,
) {
    trace.dc_state(display.snapshot());
    if active {
        let r = display.show_colors();
        trace.record_many(
            30,
            [r.windows, r.first, r.second, u32::from(r.restored), r.stage],
        );
    }
}

pub fn window<R: Registers, T: Timer>(
    mut display: Display<'_, R, T>,
    translation: [u32; 3],
    trace: &mut Trace<'_>,
) {
    trace.display_state(display.snapshot(), translation);
    if let Some(state) = display.window_a() {
        trace.record_many(24, state);
    }
}

// The slot layout is shared with tools/mocha/README.md and the USB init.
const DC_BANK: usize = 12;
const PANEL_CLOCKS: usize = 7;
const PANEL_GPIO: usize = 21;
const LINK_A: usize = 25;
const LINK_B: usize = 31;
const STREAM_STATE: usize = 37;
const LINK_CLOCKS: usize = 38;

impl Trace<'_> {
    fn dc_state(&mut self, dc: DcState) {
        self.record_many(
            DC_BANK,
            [
                dc.scan.command,
                dc.power,
                dc.access,
                dc.activation,
                dc.header,
                dc.scan.outputs,
                dc.scan.size,
                dc.background,
            ],
        );
    }

    fn link_state(&mut self, slot: usize, link: Link) {
        self.record_many(
            slot,
            [
                link.power,
                link.control,
                link.status,
                link.ganged,
                link.start,
                link.size,
            ],
        );
    }

    pub fn panel_state(
        &mut self,
        inputs: Inputs,
        head: Option<HeadState>,
        pins: PanelPins,
        stream: Stream,
    ) {
        self.record_many(
            PANEL_CLOCKS,
            [
                inputs.reset_h,
                inputs.reset_u,
                inputs.gates_w,
                inputs.plld.base,
                inputs.pad,
            ],
        );
        for (index, sample) in [pins.reset, pins.vsp, pins.vsn, pins.backlight_io]
            .into_iter()
            .enumerate()
        {
            if let Some(sample) = sample {
                self.record(PANEL_GPIO + index, (sample.mux << 8) | sample.gpio);
            }
        }
        self.record(STREAM_STATE, u32::from(matches!(stream, Stream::Running)));
        let [a, b] = inputs
            .lp_sources
            .map(|v| ((v >> car::SOURCE_SHIFT) << 8) | (v & car::LP_DIVISOR));
        self.record_many(LINK_CLOCKS, [inputs.plld.misc, a | b << 16]);
        if let Some(head) = head {
            self.dc_state(head.dc);
            if let Some(links) = head.links {
                self.link_state(LINK_A, links.a);
                self.link_state(LINK_B, links.b);
            }
        }
    }

    pub fn display_state(&mut self, snapshot: DcState, translation: [u32; 3]) {
        self.dc_state(snapshot);
        self.record_many(21, translation);
    }

    #[cfg(feature = "logo")]
    pub fn presentation(&mut self, result: &crate::drivers::display::tegra::Presentation) {
        self.record_many(
            30,
            [
                result.address,
                result.position,
                result.size,
                u32::from(result.restored),
                result.stage,
            ],
        );
    }
}
