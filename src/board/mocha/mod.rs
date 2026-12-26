//! Mocha composes the firmware path with optional diagnostics.
use crate::hardware::Firmware;
use k0::boot::Error;
#[cfg(feature = "sd")]
use k0::drivers::gpio::tegra::tegra124::{PR0 as SLOT_POWER, PV2 as CARD_DETECT_N};

#[cfg(feature = "logo")]
mod logo;
pub(crate) mod memory;
#[cfg(feature = "display")]
mod pins;
#[cfg(any(feature = "verify", feature = "ram-info"))]
mod ram;
#[cfg(feature = "ram-info")]
pub(crate) mod ram_info;

#[cfg(feature = "verify")]
mod args;
#[cfg(feature = "verify")]
mod release;
#[cfg(feature = "split")]
mod reporting;
#[cfg(feature = "verify")]
mod tree;

#[cfg(feature = "display")]
use k0::drivers::display::tegra::{Host, Resolution};
#[cfg(feature = "storage")]
mod card;
#[cfg(feature = "display")]
mod display;
#[cfg(feature = "storage")]
mod storage;
#[cfg(feature = "display")]
const RESOLUTION: Resolution = Resolution {
    width: 1536,
    height: 2048,
};
#[cfg(all(feature = "logo", feature = "split"))]
struct Dc0;

#[cfg(all(feature = "logo", feature = "split"))]
impl k0::formats::fdt::Device for Dc0 {
    const PATH: &'static str = "/host1x@50000000/dc@54200000";
    const COMPATIBLE: &'static str = "nvidia,tegra124-dc";
}

/// EBT V9.2.4.0 cleans all cache levels, clears ACTLR.SMP and enters k0 with
/// the caches off. See docs/mocha.md for the check of the installed firmware.
#[cfg(feature = "icache")]
const QUALIFIED_ENTRY: crate::hardware::QualifiedEntry = {
    use crate::hardware::{Midr, QualifiedEntry, soc::tegra124::fast_cluster};
    QualifiedEntry {
        midr: Midr(fast_cluster::MIDR),
        smp: false,
        l2_data_cycles: fast_cluster::L2_DATA_CYCLES,
    }
};

#[cfg(feature = "display")]
const LEFT_HOST: Host = Host::A;

pub(crate) enum Destination {
    Embedded,
    #[cfg(feature = "storage")]
    Stop(Error),
    #[cfg(feature = "verify")]
    Release(release::Target),
}

#[cfg_attr(
    feature = "ram-info",
    expect(dead_code, reason = "The diagnostic replaces the boot path.")
)]
pub(crate) fn start(entry: Firmware<'_>) -> Result<Destination, Error> {
    #[cfg(feature = "storage")]
    let describe = |tree: &[u8]| {
        crate::hardware::soc::tegra124::Sdmmc::discover(
            include_bytes!(concat!(env!("OUT_DIR"), "/board.dtb")),
            tree,
            #[cfg(feature = "sd")]
            [CARD_DETECT_N.number(), SLOT_POWER.number()],
        )
    };
    #[cfg(not(feature = "storage"))]
    let describe = |_: &[u8]| ();
    entry.prepare(describe, |_inputs, _access, _ram, _hosts| {
        #[cfg(any(feature = "storage", feature = "display"))]
        {
            use k0::{drivers::Timer, probe::Trace};

            let mut inputs = _inputs;
            #[cfg(feature = "split")]
            let mut report = reporting::for_request(&inputs)?;
            if inputs.verification.is_none() && inputs.probe.trace.is_none() {
                return Ok(Destination::Embedded);
            }
            let (mut clocks, timer) = crate::hardware::soc::tegra124::acquire(_access);
            #[cfg(feature = "app-profile")]
            let profile = inputs
                .verification
                .as_ref()
                .filter(|v| v.signed_plan && v.profile == k0::config::request::Profile::Dev)
                .map(|_| k0::probe::profile::Profile::new(timer.now()));
            #[cfg(feature = "app-profile")]
            if let Some(p) = &profile {
                p.processor.set(k0::probe::profile::Processor {
                    registers: crate::hardware::processor(),
                    partitions: clocks.partitions(),
                    ..Default::default()
                });
            }
            let mut trace = inputs
                .probe
                .trace
                .take()
                .map(|buffer| Trace::start(buffer, clocks.snapshot(), timer.now()));

            #[cfg(any(feature = "display", feature = "icache"))]
            let mut _ram = _ram;
            #[cfg(feature = "logo")]
            let mut held = None;
            #[cfg(feature = "display")]
            if inputs.display != k0::config::request::DisplayRequest::Off
                || (inputs.probe.stage.is_none()
                    && inputs.probe.sector.is_none()
                    && inputs.probe.partition.is_none())
            {
                display::run(
                    &mut clocks,
                    &timer,
                    &mut _ram,
                    #[cfg(feature = "logo")]
                    &mut held,
                    inputs.display,
                    inputs.verification.as_ref(),
                    trace.as_mut(),
                )?;
            }
            if let Some(t) = trace.as_mut() {
                t.after_display(timer.now());
            }
            #[cfg(feature = "storage")]
            {
                #[cfg(feature = "handoff")]
                let recovery = inputs.recovery;
                #[cfg(feature = "split")]
                let (output, embedded) = (inputs.boot_result.take(), _ram.embedded);
                #[cfg(feature = "app-profile")]
                if let Some(p) = &profile {
                    p.begin(k0::probe::profile::Phase::Setup, timer.now());
                }
                // After the display has taken its frame from staging.
                #[cfg(feature = "icache")]
                let engine = crate::hardware::CachedHash::new(
                    &mut _ram,
                    inputs
                        .verification
                        .as_ref()
                        .filter(|v| v.signed_plan)
                        .and_then(|_| clocks.sole_cpu()),
                    &QUALIFIED_ENTRY,
                );
                // Read the controller only for a release with usable arguments.
                #[cfg(feature = "verify")]
                let arguments = inputs
                    .verification
                    .as_ref()
                    .and_then(|v| v.bootargs)
                    .and_then(|firmware| {
                        let banks = ram::layout(clocks.memory_aperture().size_mib()?)?;
                        args::CheckedArguments::new(firmware, &banks)
                    });
                let boot = storage::Boot {
                    #[cfg(feature = "verify")]
                    arguments,
                    #[cfg(feature = "icache")]
                    engine,
                    #[cfg(feature = "app-profile")]
                    profile,
                    ram: _ram,
                    #[cfg(all(feature = "logo", feature = "split"))]
                    frame: held.as_ref().and_then(|live| live.framebuffer()),
                };
                let destination = (|| {
                    #[cfg(feature = "split")]
                    if inputs.verification.as_ref().is_some_and(|v| v.signed_plan)
                        && (!boot.ram.staging_available()
                            || inputs.initrd.as_ref().is_none_or(|rd| {
                                memory::live_ranges(boot.ram.image(), boot.ram.tree(), rd.clone())
                                    .is_err()
                            }))
                    {
                        report.reason(k0::loader::release::report::Reason::Plan);
                        return Destination::Embedded;
                    }
                    #[cfg(feature = "sd")]
                    if inputs.device == k0::config::request::BootDevice::Sd {
                        let Some(host) = _hosts.sd else {
                            return Destination::Embedded;
                        };
                        // Active-low card detect, driven active-high socket power.
                        // Neither the GPIOs nor shared regulators are changed here.
                        if clocks.sample_pin(CARD_DETECT_N).input() != Some(false)
                            || clocks.sample_pin(SLOT_POWER).output() != Some(true)
                        {
                            return Destination::Embedded;
                        }
                        return clocks
                            .with_sd(host, |io| {
                                let slot = card::sd_slot(&host);
                                let controller =
                                    k0::drivers::mmc::sdhci::Controller::new(io, &timer, slot);
                                storage::run(
                                    controller,
                                    true,
                                    &timer,
                                    inputs,
                                    boot,
                                    trace,
                                    #[cfg(feature = "split")]
                                    &mut report,
                                )
                            })
                            .unwrap_or(Destination::Embedded);
                    }
                    #[cfg(feature = "storage")]
                    if inputs.device == k0::config::request::BootDevice::Emmc
                        && let Some(mut emmc) = _hosts.emmc
                        && (inputs.verification.is_some() || !inputs.display.standalone())
                    {
                        if (inputs.source.is_some()
                            || inputs.probe.sector.is_some()
                            || inputs.probe.partition.is_some())
                            && let Err(error) = card::qualify(&mut emmc, &mut clocks, &timer)
                        {
                            return Destination::Stop(error);
                        }
                        return clocks
                            .with_sdmmc(emmc, &timer, card::routed, |io, ready, signals| {
                                if inputs.source.is_none()
                                    && inputs.probe.sector.is_none()
                                    && inputs.probe.partition.is_none()
                                    && inputs.display == k0::config::request::DisplayRequest::Off
                                    && let (Some(t), Some(signals)) = (trace.as_mut(), signals)
                                {
                                    t.emmc_signals(signals);
                                }
                                let slot = card::emmc_slot(io, &emmc);
                                let controller =
                                    k0::drivers::mmc::sdhci::Controller::new(io, &timer, slot);
                                storage::run(
                                    controller,
                                    ready,
                                    &timer,
                                    inputs,
                                    boot,
                                    trace,
                                    #[cfg(feature = "split")]
                                    &mut report,
                                )
                            })
                            .unwrap_or(Destination::Embedded);
                    }
                    Destination::Embedded
                })();
                #[cfg(feature = "handoff")]
                if recovery
                    && matches!(
                        destination,
                        Destination::Embedded | Destination::Stop(Error::PowerBus)
                    )
                {
                    // A reset never lends staging to Linux. Display access may
                    // already be lost and cannot be a prerequisite for recovery.
                    clocks.request_bootloader();
                    return Err(Error::Recovery);
                }
                #[cfg(feature = "logo")]
                if let Some(live) = held {
                    #[cfg(feature = "split")]
                    let published =
                        matches!(&destination, Destination::Release(target) if target.keeps_frame);
                    #[cfg(not(feature = "split"))]
                    let published = false;
                    if !published {
                        display::retire(&mut clocks, &timer, live)?;
                    }
                }
                #[cfg(feature = "split")]
                if let (Destination::Embedded, Some(out)) = (&destination, output) {
                    out.copy_from_slice(&report.embedded(embedded));
                }
                Ok(destination)
            }
        }
        #[cfg(not(feature = "storage"))]
        Ok(Destination::Embedded)
    })
}
