//! Adopt only the linear boot window observed on Mocha's firmware path.
use crate::hardware::{EntryMemory, physical_access};
use k0::{
    drivers::{
        Registers, Timer,
        display::{Frame, tegra::Display},
    },
    probe::Trace,
};

const WIDTH: u16 = 512;
const HEIGHT: u16 = 256;
const BYTES: u32 = WIDTH as u32 * HEIGHT as u32 * 4;
const LOGO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rle"));

pub(super) fn show<R: Registers, T: Timer>(
    mut display: Display<'_, R, T>,
    translation: [u32; 3],
    ram: &mut EntryMemory<'_>,
    trace: &mut Trace<'_>,
) -> bool {
    trace.display_state(display.snapshot(), translation);
    // Global MC fields can read as all ones on this entry. Require the
    // observed disabled DC ASID, and identity addressing from the CPU.
    if translation[2] != 0 || !physical_access() {
        return true;
    }
    let report = display.show(0xad01_2000, || {
        Frame::decode(WIDTH, HEIGHT, LOGO, ram.scratch(BYTES)?)
    });
    trace.presentation(&report);
    report.stage == 0 || report.restored
}
