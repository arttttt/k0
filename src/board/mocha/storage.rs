//! The selected release owns the boot decision. Diagnostics can only observe it.
use super::{
    Destination,
    card::{Card, MODES, Measurements},
};
use crate::hardware::EntryMemory;
use k0::{
    config::request::Handoff,
    drivers::{
        Timer,
        mmc::{sdhci::Controller, tegra::Monitor},
    },
    probe::Trace,
};

pub(super) struct Boot<'a> {
    #[cfg(feature = "icache")]
    pub engine: crate::hardware::CachedHash<'a>,
    #[cfg(feature = "app-profile")]
    pub profile: Option<k0::probe::profile::Profile>,
    /// None if the RAM banks are unknown or differ from the memory window.
    #[cfg(feature = "verify")]
    pub arguments: Option<super::args::CheckedArguments<'a>>,
    pub ram: EntryMemory<'a>,
    #[cfg(all(feature = "logo", feature = "split"))]
    pub frame: Option<k0::boot::framebuffer::Framebuffer>,
}

impl Measurements {
    fn publish(self, trace: &mut Trace<'_>) {
        trace.storage(self.samples.host, self.samples.platform, self.sectors);
    }
}

pub(super) fn run<R: Monitor, T: Timer>(
    controller: Controller<'_, R, T>,
    ready: bool,
    _timer: &T,
    inputs: Handoff<'_>,
    boot: Boot<'_>,
    trace: Option<Trace<'_>>,
    #[cfg(feature = "split")] report: &mut k0::loader::release::report::Report,
) -> Destination {
    let _ram = boot.ram;
    let fields = inputs.probe;
    #[cfg(feature = "verify")]
    if let Some(request) = inputs.verification {
        use super::release::{Failure, Job};
        use k0::probe::ReleaseStep;
        let (Some(source), Some(initrd)) = (inputs.source.as_ref(), inputs.initrd) else {
            return Destination::Embedded;
        };
        let mut controller = controller;
        let ram = k0::boot::buffers::Staging::new(_ram);
        let observe = trace.is_some();
        #[cfg(feature = "app-profile")]
        let observe = observe || boot.profile.is_some();
        let mut observation = observe.then(Measurements::default);
        #[cfg(feature = "split")]
        let baseline = report.clone();
        #[cfg(feature = "icache")]
        let mut engine = boot.engine;
        #[cfg(all(feature = "split", not(feature = "icache")))]
        let mut engine = k0::loader::release::hash::Portable;
        let mut attempt = |modes, measurements: &mut Option<Measurements>| {
            let job = Job {
                request: &request,
                arguments: boot.arguments,
                #[cfg(all(feature = "logo", feature = "split"))]
                frame: boot.frame,
                marker: fields.marker,
                source,
                ram: &ram,
                initrd: initrd.clone(),
            };
            #[cfg(feature = "app-profile")]
            if let Some(output) = measurements.as_mut() {
                output.samples.profile = boot.profile.is_some();
            }
            let card = Card {
                device: inputs.device,
                controller: controller.lend(),
                modes,
                ready,
                observer: measurements.as_mut(),
            };
            #[cfg(feature = "split")]
            report.clone_from(&baseline);
            let result = job.check(
                card,
                _timer,
                #[cfg(feature = "split")]
                &mut engine,
                #[cfg(feature = "split")]
                report,
                #[cfg(feature = "app-profile")]
                boot.profile.as_ref(),
            );
            #[cfg(feature = "app-profile")]
            if let (Some(p), Some(t)) = (
                boot.profile.as_ref(),
                measurements
                    .as_ref()
                    .and_then(|m| m.samples.host.transfer.as_ref()),
            ) {
                p.session(t);
            }
            result
        };
        let mut result = attempt(MODES, &mut observation);
        // Retry the entire authenticated read once. Never mix ranges across
        // sessions, retry a signature error, or reuse an unconfirmed controller.
        if let Err(Failure::Read(timing)) = result {
            #[cfg(feature = "app-profile")]
            if let Some(p) = &boot.profile {
                p.begin(k0::probe::profile::Phase::Setup, _timer.now());
            }
            observation = observe.then(Measurements::default);
            result = attempt(super::card::SDR, &mut observation);
            if let Some(t) = observation
                .as_mut()
                .and_then(|m| m.samples.host.transfer.as_mut())
            {
                t.status.rejected = Some((timing, k0::drivers::mmc::emmc::Rejection::Read));
            }
        }
        #[cfg(all(feature = "app-profile", feature = "icache"))]
        if let Some(p) = &boot.profile {
            p.processor.set(describe(engine.usage(), p.processor.get()));
        }
        #[cfg(feature = "split")]
        if let Err(Failure::Stop(error)) = result {
            return Destination::Stop(error);
        }
        if let (Some(mut trace), Some(observation)) = (trace, observation) {
            trace.firmware_args(fields.args_info);
            observation.publish(&mut trace);
            match &result {
                Ok(checked) => {
                    if let Some(out) = fields.verification {
                        trace.verified(
                            out,
                            &checked.info.digest,
                            checked.info.tree,
                            checked.info.length,
                            _timer.now(),
                        );
                    }
                }
                #[cfg(feature = "split")]
                Err(Failure::Stop(_)) => {} // Returned before tracing.
                Err(Failure::Fetch | Failure::Read(_)) => {
                    trace.release_progress(ReleaseStep::Requested)
                }
                Err(Failure::Verify) => trace.release_progress(ReleaseStep::Downloaded),
                Err(Failure::PrepareTree) => trace.release_progress(ReleaseStep::Verified),
            }
            trace.stack_used(crate::hardware::stack_used());
        }
        return result
            .ok()
            .and_then(|checked| {
                checked.into_target(
                    #[cfg(feature = "app-profile")]
                    boot.profile.as_ref().map(|p| (p, _timer)),
                )
            })
            .map_or(Destination::Embedded, Destination::Release);
    }

    let Some(mut trace) = trace else {
        return Destination::Embedded;
    };
    let mut observation = Measurements::<super::card::Samples>::default();
    #[cfg(feature = "stage")]
    if let (Some(out), Some(source)) = (fields.stage, inputs.source.as_ref()) {
        let card = Card {
            device: inputs.device,
            controller,
            modes: MODES,
            ready,
            observer: Some(&mut observation),
        };
        let staged = card.read(|disk| {
            k0::loader::stage::read(disk, source, |sizes| {
                let plan =
                    super::memory::plan(_ram.image(), _ram.tree(), inputs.initrd?, sizes).ok()?;
                _ram.reserve(plan, sizes)
            })
        });
        observation.publish(&mut trace);
        if let Ok(Some(pending)) = staged
            && let Some(parts) = pending.accept()
        {
            let start = _timer.now();
            k0::probe::stage::report(parts, out, || {
                _timer.now().wrapping_sub(start) >= super::memory::VERIFY_TIMEOUT_US
            });
            trace.after_hash(_timer.now());
        }
        trace.stack_used(crate::hardware::stack_used());
        return Destination::Embedded;
    }

    #[cfg(feature = "ext4")]
    let measure = inputs.display == k0::config::request::DisplayRequest::Off
        && fields
            .partition
            .as_ref()
            .and_then(|part| part.file.as_ref())
            .is_some_and(|file| file.stream);
    let active = ready && (fields.sector.is_some() || fields.partition.is_some());
    let card = Card {
        device: inputs.device,
        controller,
        modes: MODES,
        ready: active,
        observer: Some(&mut observation),
    };
    let single_sector = fields.sector.is_some()
        && fields.partition.is_none()
        && inputs.display == k0::config::request::DisplayRequest::Off;
    let _sizes = card
        .read(|disk| k0::probe::storage::read(disk, fields.sector, fields.partition, &mut trace));
    if single_sector && let Some(sample) = observation.samples.platform.adjustment.take() {
        trace.calibration(sample);
    }
    observation.publish(&mut trace);
    #[cfg(all(feature = "ext4", feature = "android"))]
    if let (Some(out), Some(initrd), Ok(Some(sizes))) = (fields.plan, inputs.initrd, _sizes)
        && let Ok(plan) = super::memory::plan(_ram.image(), _ram.tree(), initrd, sizes)
    {
        let ranges = [plan.kernel, plan.ramdisk, plan.tree];
        for (dst, range) in out.as_chunks_mut::<8>().0.iter_mut().zip(ranges) {
            dst[..4].copy_from_slice(&range.start.to_be_bytes());
            dst[4..].copy_from_slice(&range.end.to_be_bytes());
        }
    }
    #[cfg(feature = "ext4")]
    if measure {
        trace.stack_used(crate::hardware::stack_used());
    }
    Destination::Embedded
}

/// Add the use of the caches to the processor state recorded at entry.
#[cfg(all(feature = "app-profile", feature = "icache"))]
fn describe(
    usage: crate::hardware::Usage,
    entry: k0::probe::profile::Processor,
) -> k0::probe::profile::Processor {
    use k0::probe::profile::Processor;
    let flags = [
        (Processor::ICACHE, true),
        (Processor::DCACHE, cfg!(feature = "dcache")),
        (Processor::ADMITTED, usage.admitted),
        (Processor::USABLE, usage.usable),
        (Processor::MMU_ON, usage.mmu),
        (Processor::DCACHE_ON, usage.dcache),
        (Processor::ICACHE_ON, usage.icache),
    ];
    Processor {
        scopes: usage.scopes,
        flags: flags
            .iter()
            .filter(|(_, set)| *set)
            .fold(0, |all, (flag, _)| all | flag),
        ..entry
    }
}
