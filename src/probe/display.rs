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
