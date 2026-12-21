//! Tegra display controller and optional DSI host protocols.
use crate::drivers::{Registers, Timer};

pub mod car;
mod dsi;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Host {
    A,
    B,
}

#[cfg(feature = "panel")]
pub mod calibration;
#[cfg(feature = "panel")]
pub mod clocks;
#[cfg(feature = "panel")]
pub mod cold;
#[cfg(feature = "panel")]
pub mod command;
#[cfg(feature = "panel")]
mod pattern;
#[cfg(feature = "panel")]
pub mod prepare;
#[cfg(feature = "panel")]
pub mod startup;
pub mod state;
#[cfg(feature = "panel")]
pub mod video;
#[cfg(feature = "panel")]
pub use pattern::pattern;

#[cfg(feature = "panel")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub width: u16,
    pub height: u16,
    pub hfront: u16,
    pub hsync: u16,
    pub hback: u16,
    pub vfront: u16,
    pub vsync: u16,
    pub vback: u16,
}

#[cfg(feature = "logo")]
mod scanout;
#[cfg(feature = "logo")]
pub use scanout::{Presentation, Scanout};

// DC_WIN and DC_WINBUF word indices from ardisplay.h.
mod window {
    pub const OPTIONS: usize = 0x700;
    const BYTE_SWAP: usize = 0x701;
    const COLOR_DEPTH: usize = 0x703;
    pub const POSITION: usize = 0x704;
    pub const SIZE: usize = 0x705;
    pub const PRESCALED_SIZE: usize = 0x706;
    const H_INITIAL_DDA: usize = 0x707;
    const V_INITIAL_DDA: usize = 0x708;
    const DDA_INCREMENT: usize = 0x709;
    pub const LINE_STRIDE: usize = 0x70a;
    const BLEND_LAYER_CONTROL: usize = 0x716;
    pub const START_ADDR: usize = 0x800;
    const H_OFFSET: usize = 0x806;
    const V_OFFSET: usize = 0x808;
    const SURFACE_KIND: usize = 0x80b;
    const START_ADDR_HI: usize = 0x80d;
    pub const REGISTERS: [usize; 16] = [
        OPTIONS,
        BYTE_SWAP,
        COLOR_DEPTH,
        POSITION,
        SIZE,
        PRESCALED_SIZE,
        H_INITIAL_DDA,
        V_INITIAL_DDA,
        DDA_INCREMENT,
        LINE_STRIDE,
        BLEND_LAYER_CONTROL,
        START_ADDR,
        H_OFFSET,
        V_OFFSET,
        SURFACE_KIND,
        START_ADDR_HI,
    ];
    pub const SELECT_A: u32 = 1 << 4;
    pub const SELECT_B: u32 = 1 << 5;
    pub const SELECT_C: u32 = 1 << 6;
    pub const SELECTORS: [u32; 3] = [SELECT_A, SELECT_B, SELECT_C];
}
use window::REGISTERS as WINDOW_A;

// Display register indices are in words.
const CMD: usize = 4 * 0x032;
const POWER: usize = 4 * 0x036;
const OUT: usize = 4 * 0x402;
const ACTIVE_SIZE: usize = 4 * 0x409;
const DSI: u32 = 1 << 29;
const ACCESS: usize = 4 * 0x040;
const ACTIVATE: usize = 4 * 0x041;
const HEADER: usize = 4 * 0x042;
const BACKGROUND: usize = 4 * 0x4e4;
const OPTIONS: usize = 4 * window::OPTIONS;
const ENABLE: u32 = 1 << 30;

#[derive(Default)]
pub struct Report {
    pub windows: u32,
    pub first: u32,
    pub second: u32,
    pub restored: bool,
    pub stage: u32,
}

fn active(dc: &impl Registers, offset: usize) -> u32 {
    dc.write(ACCESS, 1);
    let value = dc.read(offset);
    dc.write(ACCESS, 0);
    value
}

fn commit(dc: &impl Registers, timer: &impl Timer, mask: u32) -> bool {
    // UPDATE latches the assembly bank. Drain the posted write with a
    // readback before ACT_REQ asks for activation at the frame boundary.
    const UPDATE_SHIFT: u32 = 8;
    dc.write(ACTIVATE, mask << UPDATE_SHIFT);
    dc.read(ACTIVATE);
    dc.write(ACTIVATE, mask);
    timer.wait(|| dc.read(ACTIVATE) & mask == 0)
}

#[derive(Clone, Copy)]
pub struct Resolution {
    pub width: u16,
    pub height: u16,
}

pub struct Display<'a, R, T> {
    io: &'a mut R,
    timer: &'a T,
    mode: u32,
}

impl<'a, R: Registers, T: Timer> Display<'a, R, T> {
    pub fn new(io: &'a mut R, timer: &'a T, resolution: Resolution) -> Self {
        Self {
            io,
            timer,
            mode: u32::from(resolution.height) << 16 | u32::from(resolution.width),
        }
    }

    /// Read the bank selected on entry, without changing its selector.
    pub fn snapshot(&self) -> state::DcState {
        let dc = &*self.io;
        state::DcState {
            scan: state::Scan {
                command: dc.read(CMD),
                outputs: dc.read(OUT),
                size: dc.read(ACTIVE_SIZE),
            },
            power: dc.read(POWER),
            access: dc.read(ACCESS),
            activation: dc.read(ACTIVATE),
            header: dc.read(HEADER),
            background: dc.read(BACKGROUND),
        }
    }

    pub fn check_video(&self, bank: &state::DcState) -> Result<(), state::Skip> {
        if bank.access != 0 || bank.activation != 0 || !bank.scan.matches(self.mode) {
            return Err(state::Skip::EntryBank);
        }
        if !self.continuous() {
            return Err(state::Skip::ActiveBank);
        }
        Ok(())
    }

    /// Read window A without committing any display state.
    pub fn window_a(&mut self) -> Option<[u32; 16]> {
        let dc = &*self.io;
        if dc.read(ACCESS) != 0 || dc.read(ACTIVATE) != 0 {
            return None;
        }
        let header = dc.read(HEADER);
        dc.write(HEADER, window::SELECT_A);
        let state = WINDOW_A.map(|reg| active(dc, 4 * reg));
        dc.write(HEADER, header);
        Some(state)
    }

    pub fn continuous(&self) -> bool {
        let dc = &*self.io;
        dc.read(ACCESS) == 0
            && dc.read(ACTIVATE) == 0
            && state::Scan {
                command: active(dc, CMD),
                outputs: active(dc, OUT),
                size: active(dc, ACTIVE_SIZE),
            }
            .matches(self.mode)
    }

    pub fn show_colors(&mut self) -> Report {
        let dc = &*self.io;
        let timer = self.timer;
        let mut report = Report::default();
        if !self.continuous() {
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
            dc.write(HEADER, window::SELECTORS[i]);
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
                    dc.write(HEADER, window::SELECTORS[i]);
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
            dc.write(HEADER, window::SELECTORS[i]);
            report.restored &= active(dc, OPTIONS) == options;
        }
        dc.write(HEADER, header);
        report
    }
}
