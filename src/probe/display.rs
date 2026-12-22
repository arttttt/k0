use super::Trace;
use crate::drivers::display::tegra::{
    car,
    state::{DcState, HeadState, Inputs, Link, Skip, Translation},
};
use crate::drivers::gpio::tegra::Sample;
use crate::drivers::{Registers, Timer, display::tegra::Display};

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
    translation: Translation,
    trace: &mut Trace<'_>,
) {
    trace.display_state(display.snapshot(), translation);
    if let Some(state) = display.window_a() {
        trace.record_many(
            WINDOW_A,
            [
                state.options,
                state.byte_swap,
                state.color_depth,
                state.position,
                state.size,
                state.prescaled_size,
                state.h_initial_dda,
                state.v_initial_dda,
                state.dda_increment,
                state.line_stride,
                state.blend_layer_control,
                state.start_addr,
                state.h_offset,
                state.v_offset,
                state.surface_kind,
                state.start_addr_hi,
            ],
        );
    }
}

// The slot layout is shared with tools/mocha/README.md and the USB init.
const MC_TRANSLATION: usize = 21;
const WINDOW_A: usize = 24;
const DC_BANK: usize = 12;
const PANEL_CLOCKS: usize = 7;
const PANEL_GPIO: usize = 21;
const LINK_A: usize = 25;
const LINK_B: usize = 31;
const STREAM_STATE: usize = 37;
const LINK_CLOCKS: usize = 38;

fn skip_code(reason: Option<&Skip>) -> u32 {
    const HOST_SOURCE_FLAG: u32 = 1 << 4;
    match reason {
        None => 0u32,
        Some(Skip::HeadClock) => 1,
        Some(Skip::Power) => 2,
        Some(Skip::Isolation) => 3,
        Some(Skip::Source) => 4,
        Some(Skip::Pll) => 5,
        Some(Skip::HostClock) => 6,
        Some(Skip::HostDelay) => 7,
        Some(Skip::LinkClock) => 8,
        Some(Skip::Routing) => 9,
        Some(Skip::EntryBank) => 10,
        Some(Skip::ActiveBank) => 11,
        Some(Skip::HostSource(source)) => HOST_SOURCE_FLAG | source,
        Some(Skip::HostPll(fault)) => match fault {
            car::PllPFault::Unreadable => 24,
            car::PllPFault::Bypass => 25,
            car::PllPFault::Disabled => 26,
            car::PllPFault::Reference => 27,
            car::PllPFault::Detection => 28,
            car::PllPFault::Unlocked => 29,
        },
    }
}

impl Trace<'_> {
    /// Release verification owns the other slots of a combined boot.
    pub fn boot_logo(&mut self, stage: u32) {
        self.record(38, stage);
    }

    /// Standalone inspect and logo requests leave the storage slots unused.
    pub fn display_skipped(&mut self, reason: Skip) {
        self.record(PANEL_CLOCKS, skip_code(Some(&reason)));
    }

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
        head: Result<HeadState, Skip>,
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
        let reason = match &head {
            Err(skip) => Some(skip),
            Ok(head) => head.links.as_ref().err(),
        };
        const DISP1_SHIFT: u32 = 11;
        let source = inputs.display_source << DISP1_SHIFT;
        const SKIP_SHIFT: u32 = 27;
        self.record_many(
            LINK_CLOCKS,
            [
                inputs.plld.misc,
                a | source | b << 16 | skip_code(reason) << SKIP_SHIFT,
            ],
        );
        if let Ok(head) = head {
            self.dc_state(head.dc);
            if let Ok(links) = head.links {
                self.link_state(LINK_A, links.a);
                self.link_state(LINK_B, links.b);
            }
        }
    }

    pub fn display_state(&mut self, snapshot: DcState, translation: Translation) {
        self.dc_state(snapshot);
        self.record_many(
            MC_TRANSLATION,
            [
                translation.smmu_config,
                translation.client_gates,
                translation.dc_asid,
            ],
        );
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
                result.render_us,
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::display::tegra::car::PllD;

    #[test]
    fn unavailable_supply_sample_stays_blank_without_shifting_other_pins() {
        let inputs = Inputs {
            reset_h: 0,
            reset_u: 0,
            gates_w: 0,
            display_source: 0,
            lp_sources: [0; 2],
            plld: PllD { base: 0, misc: 0 },
            pad: 0,
        };
        let pins = PanelPins {
            reset: Some(Sample { gpio: 3, mux: 0 }),
            vsp: None,
            vsn: Some(Sample { gpio: 7, mux: 0 }),
            backlight_io: None,
        };
        use crate::config::request::{SLOT_BYTES, TRACE_BYTES};
        let mut bytes = [b'-'; TRACE_BYTES];
        let mut trace = Trace::start(&mut bytes, [0; 6], 0);
        trace.panel_state(inputs, Err(Skip::Power), pins, Stream::Unknown);
        let slot = |index: usize| &bytes[index * SLOT_BYTES..(index + 1) * SLOT_BYTES - 1];
        assert_eq!(slot(21), b"00000003");
        assert_eq!(slot(22), b"--------");
        assert_eq!(slot(23), b"00000007");
        assert_eq!(slot(24), b"--------");
        assert_eq!(slot(37), b"00000000");
    }
}
