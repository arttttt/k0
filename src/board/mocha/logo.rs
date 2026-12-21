//! Adopt only the linear boot window observed on Mocha's firmware path.
use crate::hardware::EntryMemory;
use k0::{
    boot::Error,
    drivers::{
        Registers, Timer,
        display::{
            Band, Frame,
            tegra::{Display, Scanout},
        },
    },
    probe::Trace,
};

const WIDTH: u16 = 512;
#[cfg(feature = "split")]
pub(super) fn framebuffer(live: &Scanout<'_>) -> Option<k0::linux::framebuffer::Framebuffer> {
    use k0::linux::framebuffer::{Controller, Framebuffer};
    let mode = super::RESOLUTION;
    Some(Framebuffer {
        controller: Controller {
            path: "/host1x@50000000/dc@54200000",
            compatible: "nvidia,tegra124-dc",
        },
        address: live.fullscreen_address(mode)?,
        width: mode.width,
        height: mode.height,
    })
}
const SCREEN_HEIGHT: u16 = super::RESOLUTION.height;
const LOGO_HEIGHT: u16 = 256;
const VERSION_HEIGHT: u16 = 64;
const BOTTOM_MARGIN: u16 = 64;
const VERSION: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/version.rle"));
const TOP: u16 = (SCREEN_HEIGHT - LOGO_HEIGHT) / 2;
const HEIGHT: u16 = SCREEN_HEIGHT - BOTTOM_MARGIN - TOP;
const BLACK: u32 = u32::from_ne_bytes([0, 0, 0, 255]);
const LOGO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo.rle"));

pub(super) enum Mode<'call, 'trace, 'ram> {
    Probe(&'call mut Trace<'trace>),
    Boot {
        held: &'call mut Option<Scanout<'ram>>,
        fullscreen: bool,
    },
}

pub(super) fn show<'a, R: Registers, T: Timer>(
    mut display: Display<'_, R, T>,
    translation: [u32; 3],
    ram: &mut EntryMemory<'a>,
    mut mode: Mode<'_, '_, 'a>,
) -> Result<u32, Error> {
    if let Mode::Probe(t) = &mut mode {
        t.display_state(display.snapshot(), translation);
    }
    // Global MC fields can read as all ones on this entry. Require the
    // observed disabled DC ASID, and identity addressing from the CPU.
    if translation[2] != 0 {
        return Ok(0);
    }
    let (width, height, top) = if matches!(
        mode,
        Mode::Boot {
            fullscreen: true,
            ..
        }
    ) {
        (super::RESOLUTION.width, SCREEN_HEIGHT, 0)
    } else {
        (WIDTH, HEIGHT, TOP)
    };
    let (mut report, live) = display.present(super::memory::FRAMEBUFFER.start, top, || {
        let bands = [
            Band {
                top: TOP - top,
                height: LOGO_HEIGHT,
                runs: LOGO,
            },
            Band {
                top: SCREEN_HEIGHT - BOTTOM_MARGIN - VERSION_HEIGHT - top,
                height: VERSION_HEIGHT,
                runs: VERSION,
            },
        ];
        let surface = ram.scanout_words(u32::from(width) * u32::from(height), BLACK)?;
        Frame::centered(width, height, WIDTH, &bands, BLACK, surface)
    });
    if let Some(live) = live {
        match mode {
            Mode::Probe(_) => display.probe(live, &mut report),
            Mode::Boot { held, .. } => {
                *held = Some(live);
                return Ok(report.stage);
            }
        }
    }
    if let Mode::Probe(t) = mode {
        t.presentation(&report);
    }
    if report.stage != 0 && !report.restored {
        return Err(Error::Scanout);
    }
    Ok(report.stage)
}
