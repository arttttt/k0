//! Adopt only the linear boot window observed on Mocha's firmware path.
use crate::{board::logo::Area, hardware::EntryMemory};
use k0::{
    boot::Error,
    drivers::{
        Registers, Timer,
        display::tegra::{Display, Scanout},
    },
    probe::Trace,
};

#[cfg(feature = "split")]
pub(super) fn framebuffer(live: &Scanout<'_>) -> Option<k0::linux::framebuffer::Framebuffer> {
    use k0::linux::framebuffer::{Controller, Framebuffer};
    let mode = super::RESOLUTION;
    Some(Framebuffer {
        controller: Controller {
            path: "/host1x@50000000/dc@54200000",
            compatible: "nvidia,tegra124-dc",
        },
        address: live.fullscreen_address()?,
        width: mode.width,
        height: mode.height,
    })
}

pub(super) enum Mode<'call, 'trace, 'ram> {
    Probe(&'call mut Trace<'trace>),
    Boot(&'call mut Option<Scanout<'ram>>, Area),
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
    let area = match mode {
        Mode::Probe(_) => Area::Compact,
        Mode::Boot(_, area) => area,
    };
    let Some(layout) = area.layout(super::RESOLUTION.width, super::RESOLUTION.height) else {
        return Ok(0);
    };
    let (mut report, live) = display.present(super::memory::FRAMEBUFFER.start, layout.top, || {
        layout.render(|count, fill| ram.scanout_words(count, fill))
    });
    if let Some(live) = live {
        match mode {
            Mode::Probe(_) => display.probe(live, &mut report),
            Mode::Boot(held, _) => {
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
