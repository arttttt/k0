//! Exercise the active DSI head without using the firmware framebuffer address.
use crate::soc::tegra124::{DisplayA, Timer};

// Display register indices are in words.
const ACCESS: usize = 4 * 0x040;
const ACTIVATE: usize = 4 * 0x041;
const HEADER: usize = 4 * 0x042;
const BACKGROUND: usize = 4 * 0x4e4;
const OPTIONS: usize = 4 * 0x700;
const ENABLE: u32 = 1 << 30;

#[derive(Default)]
pub struct Report {
    pub windows: u32,
    pub first: u32,
    pub second: u32,
    pub restored: bool,
    pub stage: u32,
}

fn active(dc: &DisplayA, offset: usize) -> u32 {
    dc.write(ACCESS, 1);
    let value = dc.read(offset);
    dc.write(ACCESS, 0);
    value
}

fn commit(dc: &DisplayA, timer: &Timer, mask: u32) -> bool {
    dc.write(ACTIVATE, mask << 8);
    dc.read(ACTIVATE);
    dc.write(ACTIVATE, mask);
    timer.wait(|| dc.read(ACTIVATE) & mask == 0)
}

pub fn show_colors(dc: &DisplayA, timer: &Timer) -> Report {
    let mut report = Report::default();
    if dc.read(ACCESS) != 0
        || dc.read(ACTIVATE) != 0
        || active(dc, 4 * 0x032) & 0x60 != 0x20
        || active(dc, 4 * 0x402) & (1 << 29) == 0
        || active(dc, 4 * 0x409) != 0x0800_0600
    {
        return report;
    }
    let header = dc.read(HEADER);
    let background = active(dc, BACKGROUND);
    if background != dc.read(BACKGROUND) {
        return report;
    }

    // Reject pending changes before touching the firmware window configuration.
    let mut saved = [0; 3];
    let mut mask = 1;
    for (i, options) in saved.iter_mut().enumerate() {
        dc.write(HEADER, 1 << (i + 4));
        *options = active(dc, OPTIONS);
        if *options != dc.read(OPTIONS) {
            dc.write(HEADER, header);
            return report;
        }
        if *options & ENABLE != 0 {
            mask |= 1 << (i + 1);
        }
    }

    let set_windows = |hidden| {
        for (i, &options) in saved.iter().enumerate() {
            if options & ENABLE != 0 {
                dc.write(HEADER, 1 << (i + 4));
                dc.write(OPTIONS, if hidden { options & !ENABLE } else { options });
            }
        }
    };
    let hold = || (0..200).all(|_| timer.delay(10000));
    report.windows = mask >> 1;
    set_windows(true);
    report.stage = 1;
    dc.write(BACKGROUND, 0xffd0_c020);
    if commit(dc, timer, mask) {
        report.first = active(dc, BACKGROUND);
        if hold() {
            report.stage = 2;
            dc.write(BACKGROUND, 0xffb0_20e0);
            if commit(dc, timer, 1) {
                report.second = active(dc, BACKGROUND);
                if hold() {
                    report.stage = 3;
                }
            }
        }
    }

    // Both failed and successful color changes reach the restore sequence.
    dc.write(BACKGROUND, background);
    set_windows(false);
    report.restored = commit(dc, timer, mask) && active(dc, BACKGROUND) == background;
    for (i, &options) in saved.iter().enumerate() {
        dc.write(HEADER, 1 << (i + 4));
        report.restored &= active(dc, OPTIONS) == options;
    }
    dc.write(HEADER, header);
    report
}
