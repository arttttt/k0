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
    trace.record_many(12, display.snapshot());
    trace.record_many(21, translation);
    if let Some(state) = display.window_a() {
        trace.record_many(24, state);
    }
}
