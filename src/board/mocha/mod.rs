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
use k0::drivers::display::tegra::{Display, Host, Resolution};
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
    #[cfg(feature = "verify")]
    let mut target = Destination::Embedded;
    #[cfg(not(feature = "verify"))]
    let target = Destination::Embedded;
    #[cfg(feature = "storage")]
    let describe = crate::hardware::soc::tegra124::Sdmmc::emmc;
    #[cfg(not(feature = "storage"))]
    let describe = |_: &[u8]| ();
    #[cfg(feature = "logo")]
    let mut scanout_released = true;
    entry.prepare(MEMORY, describe, |inputs, _access, _ram, _emmc| {
        // All diagnostic paths return to the embedded kernel.
        let _fields = inputs.probe;
        #[cfg(any(feature = "storage", feature = "display"))]
        if let Some(buffer) = _fields.trace {
            use k0::drivers::Timer;
            #[cfg(feature = "display")]
            use k0::linux::DisplayRequest;
            use k0::probe::Trace;
            let (mut clocks, timer) = crate::hardware::soc::tegra124::acquire(_access);
            let mut trace = Trace::start(buffer, clocks.snapshot(), timer.now());

            #[cfg(feature = "display")]
            if _fields.display == DisplayRequest::PanelState {
                use k0::probe::display::Stream;
                let (samples, requests) = pins::PANEL.observe(|pin| clocks.sample_pin(pin));
                let (inputs, head) = clocks.panel_state(&timer, RESOLUTION);
                let stream = if requests.panel_requested()
                    && head.as_ref().is_ok_and(|h| h.streaming(LEFT_HOST))
                {
                    Stream::Running
                } else {
                    Stream::Unknown
                };
                let pins = k0::probe::display::PanelPins {
                    reset: Some(samples.reset),
                    vsp: Some(samples.vsp),
                    vsn: Some(samples.vsn),
                    backlight_io: Some(samples.backlight_io),
                };
                trace.panel_state(inputs, head, pins, stream);
                trace.after_display(timer.now());
                return;
            }

            #[cfg(feature = "logo")]
            let mut _ram = _ram;
            #[cfg(feature = "display")]
            if let Err(reason) = clocks.with_display(&timer, |io, dsi, soc| {
                let display = Display::new(io, &timer, RESOLUTION);
                match _fields.display {
                    DisplayRequest::Inspect => {
                        k0::probe::display::window(display, soc.display_translation(), &mut trace);
                    }
                    #[cfg(feature = "logo")]
                    DisplayRequest::Logo if dsi => {
                        let state = soc.display_translation();
                        scanout_released = logo::show(display, state, &mut _ram, &mut trace);
                    }
                    request => {
                        let colors = dsi && request == DisplayRequest::Colors;
                        k0::probe::display::inspect(display, colors, &mut trace);
                    }
                }
            }) && _fields.display.standalone()
            {
                trace.display_skipped(reason);
            }

            trace.after_display(timer.now());
            #[cfg(all(feature = "display", feature = "storage"))]
            if _fields.display.standalone() {
                return;
            }
            #[cfg(feature = "ext4")]
            let measure = _fields.display == k0::linux::DisplayRequest::Off
                && _fields
                    .partition
                    .as_ref()
                    .and_then(|part| part.file.as_ref())
                    .is_some_and(|file| file.stream);
            #[cfg(feature = "storage")]
            let Some(emmc) = _emmc else { return };
            #[cfg(feature = "storage")]
            clocks.with_sdmmc(emmc, |io, ready| {
                let controller = k0::drivers::mmc::tegra::Controller::new(io, &timer);
                #[cfg(feature = "verify")]
                if let (Some(request), Some(source)) = (inputs.verification, inputs.source.as_ref())
                {
                    if let Some(initrd) = inputs.initrd {
                        let job = release::Job {
                            request,
                            source,
                            ram: _ram,
                            initrd,
                        };
                        if let Some(checked) = job.check(controller, ready, &timer, &mut trace) {
                            target = Destination::Release(checked);
                        }
                        trace.stack_used(crate::hardware::stack_used());
                    }
                    return;
                }
                #[cfg(feature = "stage")]
                if let (Some(out), Some(source)) = (_fields.stage, inputs.source.as_ref()) {
                    let staged =
                        k0::probe::storage::with_disk(controller, ready, &mut trace, |disk, _| {
                            k0::loader::stage::read(disk, source, |sizes| {
                                let plan =
                                    memory::plan(_ram.image(), _ram.tree(), inputs.initrd?, sizes)
                                        .ok()?;
                                _ram.reserve(plan, sizes)
                            })
                        });
                    if let Some(Some(parts)) = staged {
                        let start = timer.now();
                        k0::probe::stage::report(parts, out, || {
                            timer.now().wrapping_sub(start) >= 120_000_000
                        });
                        trace.after_hash(timer.now());
                    }
                    trace.stack_used(crate::hardware::stack_used());
                    return;
                }
                let _sizes = k0::probe::storage::inspect(
                    controller,
                    ready,
                    _fields.sector,
                    _fields.partition,
                    &mut trace,
                );
                #[cfg(all(feature = "ext4", feature = "android"))]
                if let (Some(out), Some(initrd), Some(sizes)) =
                    (_fields.plan, inputs.initrd, _sizes)
                    && let Ok(plan) = memory::plan(_ram.image(), _ram.tree(), initrd, sizes)
                {
                    let ranges = [plan.kernel, plan.ramdisk, plan.tree];
                    for (dst, range) in out.as_chunks_mut::<8>().0.iter_mut().zip(ranges) {
                        dst[..4].copy_from_slice(&range.start.to_be_bytes());
                        dst[4..].copy_from_slice(&range.end.to_be_bytes());
                    }
                }
            });
            #[cfg(feature = "ext4")]
            if measure {
                trace.stack_used(crate::hardware::stack_used());
            }
        }
    })?;
    #[cfg(feature = "logo")]
    if !scanout_released {
        // Linux could reuse the buffer while DC still fetches from it.
        return Err(Error::Scanout);
    }
    Ok(target)
}
