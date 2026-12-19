use super::Trace;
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
