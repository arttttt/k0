//! Mocha composes the firmware path with optional diagnostics.
use crate::hardware::Firmware;
use k0::boot::{Error, MemoryMap};

#[cfg(feature = "logo")]
mod logo;
#[cfg(any(feature = "logo", all(feature = "ext4", feature = "android")))]
pub(crate) mod memory;
#[cfg(feature = "display")]
mod pins;

#[cfg(feature = "verify")]
mod args;
#[cfg(feature = "verify")]
mod release;
#[cfg(feature = "verify")]
mod tree;

#[cfg(feature = "display")]
use k0::drivers::display::tegra::{Host, Resolution};
#[cfg(feature = "display")]
mod display;
#[cfg(feature = "storage")]
mod emmc;
#[cfg(feature = "storage")]
mod storage;
#[cfg(feature = "display")]
const RESOLUTION: Resolution = Resolution {
    width: 1536,
    height: 2048,
};
#[cfg(feature = "display")]
const LEFT_HOST: Host = Host::A;

const MEMORY: MemoryMap = MemoryMap {
    ram_start: 0x8000_0000,
    image_limit: 0x8800_0000,
    firmware_start: 0xfd00_0000,
};

pub(crate) enum Destination {
    Embedded,
    #[cfg(feature = "verify")]
    Release(release::Target),
}

pub(crate) fn start(entry: Firmware<'_>) -> Result<Destination, Error> {
    #[cfg(feature = "storage")]
    let describe = crate::hardware::soc::tegra124::Sdmmc::emmc;
    #[cfg(not(feature = "storage"))]
    let describe = |_: &[u8]| ();
    entry.prepare(MEMORY, describe, |_inputs, _access, _ram, _emmc| {
        #[cfg(any(feature = "storage", feature = "display"))]
        {
            use k0::{drivers::Timer, probe::Trace};

            let mut inputs = _inputs;
            if inputs.verification.is_none() && inputs.probe.trace.is_none() {
                return Ok(Destination::Embedded);
            }
            let (mut clocks, timer) = crate::hardware::soc::tegra124::acquire(_access);
            let mut trace = inputs
                .probe
                .trace
                .take()
                .map(|buffer| Trace::start(buffer, clocks.snapshot(), timer.now()));

            #[cfg(feature = "display")]
            let mut _ram = _ram;
            #[cfg(feature = "display")]
            display::run(
                &mut clocks,
                &timer,
                &mut _ram,
                inputs.display,
                inputs.verification.is_some(),
                trace.as_mut(),
            )?;
            if let Some(t) = trace.as_mut() {
                t.after_display(timer.now());
            }
            #[cfg(feature = "storage")]
            if let Some(emmc) = _emmc
                && (inputs.verification.is_some() || !inputs.display.standalone())
            {
                return Ok(clocks
                    .with_sdmmc(emmc, |io, ready| {
                        let controller = k0::drivers::mmc::tegra::Controller::new(io, &timer);
                        storage::run(controller, ready, &timer, inputs, _ram, trace)
                    })
                    .unwrap_or(Destination::Embedded));
            }
        }
        Ok(Destination::Embedded)
    })
}
