//! A standalone RAM diagnostic in place of the boot path. It shows two frames
//! and ends in the wait loop of the entry. It has no way to Linux or storage.
mod report;

use super::{Destination, RESOLUTION, memory::FRAMEBUFFER, ram};
use crate::hardware::{
    EntryMemory, Firmware,
    soc::tegra124::{Clocks, acquire},
};
use core::convert::Infallible;
use k0::{
    boot::Error,
    config::memory::MemoryArguments,
    drivers::{
        Timer,
        display::{tegra::Display, text::Page},
    },
};

#[cfg(any(feature = "storage", embedded_kernel))]
compile_error!("Build ram-info without storage modules and without ZIMAGE");

const BLACK: u32 = u32::from_ne_bytes([0, 0, 0, 255]);
const WHITE: u32 = u32::from_ne_bytes([255, 255, 255, 255]);
const FULL_SCREEN: u16 = 0;

pub(crate) fn start(entry: Firmware<'_>) -> Result<Destination, Error> {
    // The callback has no success value, so the entry can only stop.
    let stopped: Result<Infallible, Error> = entry.prepare(
        |tree| MemoryArguments::read(tree, ram::COMMAND_LINE_BYTES),
        |_, access, ram, arguments| {
            let (clocks, timer) = acquire(access);
            Err(show(clocks, &timer, ram, &arguments))
        },
    );
    stopped.map(|never| match never {})
}

fn show(
    mut clocks: Clocks,
    timer: &impl Timer,
    mut ram: EntryMemory<'_>,
    arguments: &MemoryArguments,
) -> Error {
    // Every call takes new memory, so no frame is changed during its scanout.
    let mut frame = |aperture| {
        let words = u32::from(RESOLUTION.width) * u32::from(RESOLUTION.height);
        let pixels = ram.scanout_words(words, BLACK)?;
        let mut page = Page::new(
            RESOLUTION.width,
            RESOLUTION.height,
            report::SCALE,
            WHITE,
            pixels,
        );
        report::write(&mut page, arguments, aperture);
        page.finish()
    };
    let shown = clocks.with_display(timer, |io, dsi, soc| {
        if !dsi || !soc.display_translation().dc_asid_disabled() {
            return None;
        }
        let mut display = Display::new(io, timer, RESOLUTION);
        let (_, first) = display.present(FRAMEBUFFER.start, FULL_SCREEN, || frame(None));
        let first = first?;
        // The second switch starts from the confirmed first frame, not from
        // the firmware's. A failed switch returns to the first frame.
        let visible = first.framebuffer()?.address;
        // This read can hang the bus. The arguments are on the screen by now.
        let aperture = soc.memory_aperture();
        let (_, second) = display.present(visible, FULL_SCREEN, || frame(Some(aperture)));
        Some((first, second))
    });
    // Neither frame is retired. The controller reads one until power-off.
    match shown {
        Ok(Some((_first, Some(_second)))) => Error::Diagnostic,
        _ => Error::Scanout,
    }
}
