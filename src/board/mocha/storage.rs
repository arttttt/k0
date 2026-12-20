//! The selected release owns the boot decision. Diagnostics can only observe it.
use super::{
    Destination,
    card::{Card, Measurements},
};
use crate::hardware::EntryMemory;
use k0::{
    config::request::Handoff,
    drivers::{
        Timer,
        mmc::sdhci::{Controller, Port},
    },
    probe::Trace,
};

pub(super) fn run<R: Port, T: Timer>(
    controller: Controller<'_, R, T>,
    ready: bool,
    _timer: &T,
    inputs: Handoff<'_>,
    _ram: EntryMemory<'_>,
    trace: Option<Trace<'_>>,
    #[cfg(feature = "split")] report: &mut k0::loader::release::report::Report,
) -> Result<Destination, k0::boot::Error> {
    let fields = inputs.probe;
    #[cfg(feature = "verify")]
    if let Some(request) = inputs.verification {
        use super::release::{Failure, Job};
        use k0::probe::ReleaseStep;
        let (Some(source), Some(initrd)) = (inputs.source.as_ref(), inputs.initrd) else {
            return Ok(Destination::Embedded);
        };
        let job = Job {
            request,
            marker: fields.marker,
            source,
            ram: _ram,
            initrd,
        };
        let mut observation = trace.as_ref().map(|_| Measurements::default());
        let card = Card {
            device: inputs.device,
            controller,
            ready,
            observer: observation.as_mut(),
        };
        let result = job.check(
            card,
            _timer,
            #[cfg(feature = "split")]
            report,
        );
        if let (Some(mut trace), Some(observation)) = (trace, observation) {
            trace.firmware_args(fields.args_info);
            trace.storage(observation.host, observation.sectors);
            match &result {
                Ok(checked) => {
                    if let Some(out) = fields.verification {
                        trace.verified(
                            out,
                            &checked.digest,
                            checked.tree,
                            checked.length,
                            _timer.now(),
                        );
                    }
                }
                Err(Failure::Fetch | Failure::Restore) => {
                    trace.release_progress(ReleaseStep::Requested)
                }
                Err(Failure::Verify) => trace.release_progress(ReleaseStep::Downloaded),
                Err(Failure::PrepareTree) => trace.release_progress(ReleaseStep::Verified),
            }
            trace.stack_used(crate::hardware::stack_used());
        }
        if matches!(result, Err(Failure::Restore)) {
            return Err(k0::boot::Error::Storage);
        }
        return Ok(result
            .ok()
            .and_then(|checked| checked.target)
            .map_or(Destination::Embedded, Destination::Release));
    }

    let Some(mut trace) = trace else {
        return Ok(Destination::Embedded);
    };
    let mut observation = Measurements::default();
    #[cfg(feature = "stage")]
    if let (Some(out), Some(source)) = (fields.stage, inputs.source.as_ref()) {
        let card = Card {
            device: inputs.device,
            controller,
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
        trace.storage(observation.host, observation.sectors);
        if matches!(&staged, Err(e) if e.cleanup.is_some()) {
            return Err(k0::boot::Error::Storage);
        }
        if let Ok(Some(parts)) = staged {
            let start = _timer.now();
            k0::probe::stage::report(parts, out, || {
                _timer.now().wrapping_sub(start) >= super::memory::VERIFY_TIMEOUT_US
            });
            trace.after_hash(_timer.now());
        }
        trace.stack_used(crate::hardware::stack_used());
        return Ok(Destination::Embedded);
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
        ready: active,
        observer: Some(&mut observation),
    };
    let _sizes = card
        .read(|disk| k0::probe::storage::read(disk, fields.sector, fields.partition, &mut trace));
    trace.storage(observation.host, observation.sectors);
    if matches!(&_sizes, Err(e) if e.cleanup.is_some()) {
        return Err(k0::boot::Error::Storage);
    }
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
    Ok(Destination::Embedded)
}
