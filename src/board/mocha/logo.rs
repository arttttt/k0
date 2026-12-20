//! Adopt only the linear boot window observed on Mocha's firmware path.
use crate::hardware::{EntryMemory, physical_access};
use k0::{
    drivers::{
        Registers, Timer,
        display::{Band, Frame, tegra::Display},
    },
    probe::Trace,
};

const WIDTH: u16 = 512;
const HEIGHT: u16 = super::RESOLUTION.height;
const LOGO_HEIGHT: u16 = 256;
const VERSION_HEIGHT: u16 = 64;
const BOTTOM_MARGIN: u16 = 64;
const VERSION: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/version.rle"));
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
        let bands = [
            Band {
                top: (HEIGHT - LOGO_HEIGHT) / 2,
                height: LOGO_HEIGHT,
                runs: LOGO,
            },
            Band {
                top: HEIGHT - BOTTOM_MARGIN - VERSION_HEIGHT,
                height: VERSION_HEIGHT,
                runs: VERSION,
            },
        ];
        Frame::compose(WIDTH, HEIGHT, &bands, ram.scratch(BYTES)?)
    });
    trace.presentation(&report);
    report.stage == 0 || report.restored
}
