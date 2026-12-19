use super::Trace;
use crate::drivers::display::tegra::state::{HeadState, Inputs};
use crate::drivers::{Registers, Timer, display::tegra::Display};

pub fn inspect<R: Registers, T: Timer>(
    mut display: Display<'_, R, T>,
    active: bool,
    trace: &mut Trace<'_>,
) {
    trace.record_many(12, display.snapshot());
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

impl Trace<'_> {
    pub fn panel_state(&mut self, inputs: Inputs, head: Option<HeadState>) {
        self.record_many(
            7,
            [
                inputs.reset_h,
                inputs.reset_u,
                inputs.gates_w,
                inputs.plld,
                inputs.pad,
            ],
        );
        // Slots 21–24 are part of the panel-state trace format.
        let pins = inputs.pins.map(|sample| (sample.mux << 8) | sample.gpio);
        self.record_many(21, [pins.reset, pins.vsp, pins.vsn, pins.backlight_io]);
        let running = head.as_ref().is_some_and(|h| h.streaming(&inputs));
        self.record(37, u32::from(running));
        let [a, b] = inputs.lp_sources.map(|v| ((v >> 29) << 8) | (v & 255));
        self.record_many(38, [inputs.plld_misc, a | b << 16]);
        if let Some(head) = head {
            self.record_many(12, head.registers);
            if let Some([a, b]) = head.links {
                self.record_many(25, a.0);
                self.record_many(31, b.0);
            }
        }
    }

    pub fn display_state(&mut self, snapshot: [u32; 8], translation: [u32; 3]) {
        self.record_many(12, snapshot);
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
