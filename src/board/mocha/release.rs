//! Select Linux inputs only after authenticating the complete release.
use super::{args, card::Card, memory, tree};
use crate::hardware::EntryMemory;
use core::ops::Range;
#[cfg(feature = "app-profile")]
use k0::probe::profile::{self, Phase};
use k0::{
    boot::buffers::{Buffers, Lease, Staging},
    config::{
        request::{MARKER, Profile, ReleaseMode, Verification},
        source::BootSource,
    },
    drivers::{
        Timer,
        mmc::sdhci::{Observer, Port},
    },
    linux::chosen,
    loader::release::{Policy, Prepared, fetch},
};

#[cfg(feature = "app-profile")]
fn phase(step: k0::loader::release::split::Step) -> Phase {
    use k0::loader::release::split::Step;
    match step {
        Step::Partition => Phase::Partition,
        Step::PlanFile => Phase::PlanFile,
        Step::PlanCheck => Phase::PlanCheck,
        Step::ManifestFile => Phase::ManifestFile,
        Step::ManifestCheck => Phase::ManifestCheck,
        Step::Reserve => Phase::Reserve,
        Step::Components => Phase::Components,
    }
}

/// Only this module can construct a checked entry.
pub(crate) struct Target {
    kernel: u32,
    tree: u32,
    #[cfg(all(feature = "logo", feature = "split"))]
    pub(super) keeps_frame: bool,
}

impl Target {
    pub(crate) fn addresses(self) -> (u32, u32) {
        (self.kernel, self.tree)
    }
}

/// A successful inspection need not authorize transfer of control.
pub(super) struct Checked<'a, 'b> {
    lease: Option<Lease<'a, EntryMemory<'b>>>,
    pub info: Details,
}

impl Drop for Checked<'_, '_> {
    fn drop(&mut self) {
        // A session deadline or failed restoration can discard this value
        // after Linux preparation. No section borrow outlives that step.
        if let Some(lease) = &mut self.lease
            && let Some(grant) = lease.grant()
        {
            grant.reclaim(&self.info.regions);
        }
    }
}

impl Checked<'_, '_> {
    pub fn into_target(
        mut self,
        #[cfg(feature = "app-profile")] measurement: Option<(&profile::Profile, &impl Timer)>,
    ) -> Option<Target> {
        // A completed inspection also retains the bytes for diagnostics.
        let _consumed = self.lease.take()?.seal()?;
        let kernel = self.info.kernel?;
        #[cfg(feature = "app-profile")]
        if let (Some((p, timer)), Some(slot)) = (measurement, &self.info.slot)
            && let Some(range) = slot.range(self.info.tree, self.info.length)
            && let Some(out) = _consumed.into_output(range)
        {
            p.write(
                out,
                timer.now(),
                crate::hardware::system_control(),
                crate::hardware::stack_used(),
            );
        }
        Some(Target {
            kernel,
            tree: self.info.tree,
            #[cfg(all(feature = "logo", feature = "split"))]
            keeps_frame: self.info.keeps_frame,
        })
    }
}

pub(super) struct Details {
    #[cfg(feature = "app-profile")]
    slot: Option<profile::Slot>,
    regions: k0::boot::placement::Placement,
    kernel: Option<u32>,
    pub digest: [u8; 32],
    pub tree: u32,
    pub length: u32,
    #[cfg(all(feature = "logo", feature = "split"))]
    keeps_frame: bool,
}

pub(super) enum Failure {
    #[cfg(feature = "split")]
    Stop(k0::boot::Error),
    Fetch,
    Read(k0::drivers::mmc::emmc::Timing),
    Verify,
    PrepareTree,
}

impl From<k0::drivers::mmc::sdhci::SessionError> for Failure {
    fn from(error: k0::drivers::mmc::sdhci::SessionError) -> Self {
        match (error.failed_read, error.cleanup) {
            (Some(timing), None) if timing.advanced() => Self::Read(timing),
            _ => Self::Fetch,
        }
    }
}

pub(super) struct Job<'a, 'b, 'ram> {
    pub request: &'b Verification<'a>,
    pub arguments: Option<args::CheckedArguments<'a>>,
    #[cfg(all(feature = "logo", feature = "split"))]
    pub frame: Option<k0::boot::framebuffer::Framebuffer>,
    pub marker: Option<&'a str>,
    pub source: &'b BootSource<'a>,
    pub ram: &'b Staging<EntryMemory<'ram>>,
    pub initrd: Range<u32>,
}

fn reserve(ram: EntryMemory<'_>, initrd: Range<u32>, mut sizes: [u32; 3]) -> Option<Buffers<'_>> {
    let plan = memory::plan(ram.image(), ram.tree(), initrd, sizes).ok()?;
    sizes[2] = plan.tree.end - plan.tree.start;
    ram.reserve(plan, sizes)
}

impl<'b, 'ram> Job<'_, 'b, 'ram> {
    pub fn check<R: Port, T: Timer, M: Observer<R>>(
        self,
        card: Card<'_, '_, R, T, M>,
        timer: &T,
        #[cfg(feature = "split")] engine: &mut impl k0::loader::release::hash::HashEngine,
        #[cfg(feature = "split")] report: &mut k0::loader::release::report::Report,
        #[cfg(feature = "app-profile")] measurement: Option<&profile::Profile>,
    ) -> Result<Checked<'b, 'ram>, Failure> {
        let platform = self.arguments.and_then(|checked| checked.platform());
        #[cfg(feature = "split")]
        if self.request.signed_plan && platform.is_none() {
            report.reason(k0::loader::release::report::Reason::Plan);
            return Err(Failure::Fetch);
        }
        // A direct request reports other bad arguments after verification.
        if self.arguments.is_none() {
            return Err(Failure::Fetch);
        }
        let policy = Policy {
            key: include_bytes!(env!("K0_PUBLIC_KEY")),
            device: "mocha",
            system: "smokemainline-armhf-v1",
            archive_sha256: self.request.archive_sha256,
            kernel_version: self.request.kernel_version,
        };
        let start;
        let expired = |since| timer.now().wrapping_sub(since) >= memory::VERIFY_TIMEOUT_US;
        #[cfg(feature = "split")]
        let mut record = [0; 512];
        let linux = Linux {
            platform,
            request: self.request,
            #[cfg(all(feature = "logo", feature = "split"))]
            frame: self.frame,
            initrd: self.initrd.clone(),
            marker: self.marker,
        };
        #[cfg(feature = "split")]
        if self.request.signed_plan {
            use k0::loader::release::plan;
            let mut exit = plan::Exit::default();
            #[cfg(feature = "app-profile")]
            let mark = |phase| {
                if let Some(p) = measurement {
                    p.begin(phase, timer.now());
                }
            };
            #[cfg(feature = "app-profile")]
            let reader = k0::loader::release::split::Reader {
                policy,
                begin: |step: k0::loader::release::split::Step| mark(phase(step)),
            };
            #[cfg(not(feature = "app-profile"))]
            let reader = policy.reader();
            let checked = card
                .read(|disk| {
                    let result = plan::load(
                        disk,
                        self.source,
                        &reader,
                        report,
                        &mut exit,
                        &mut plan::ReadOnly,
                        |disk, slot, result| {
                            let mut lease = self
                                .ram
                                .acquire()
                                .ok_or(k0::drivers::mmc::Error::NotReady)?;
                            let Some(download) = plan::fetch(
                                slot,
                                disk,
                                self.source,
                                &reader,
                                &mut record,
                                |sizes| {
                                    let grant = lease.grant()?;
                                    #[cfg(feature = "ram-bench")]
                                    let input = grant.embedded;
                                    let buffers =
                                        reserve(grant.lend(), self.initrd.clone(), sizes)?;
                                    #[cfg(feature = "ram-bench")]
                                    if let Some(p) = measurement {
                                        p.ram.set(k0::probe::ram::sample(
                                            timer,
                                            input,
                                            buffers.parts[0],
                                        ));
                                    }
                                    Some(buffers)
                                },
                            )?
                            else {
                                return Ok(None);
                            };
                            // Both candidates share a single storage lease. This
                            // read-only port can never arm a trial watchdog.
                            #[cfg(feature = "app-profile")]
                            mark(Phase::Verify);
                            let target = download
                                .prepare_with(
                                    engine,
                                    || disk.expired(),
                                    || {
                                        #[cfg(feature = "app-profile")]
                                        mark(Phase::Tree);
                                    },
                                )
                                .and_then(|prepared| {
                                    linux
                                        .prepare(prepared, result.as_deref(), || disk.expired())
                                        .ok()
                                });
                            let checked = target.map(|info| Checked {
                                lease: Some(lease),
                                info,
                            });
                            if disk.expired() {
                                return Err(k0::drivers::mmc::Error::Timeout);
                            }
                            Ok(checked.filter(|candidate| candidate.info.kernel.is_some()))
                        },
                    );
                    #[cfg(feature = "app-profile")]
                    mark(Phase::Close);
                    result
                })
                .inspect_err(|_| report.transport_error());
            let checked = checked.map_err(|error| {
                if exit.may_retry() {
                    Failure::from(error)
                } else {
                    Failure::Fetch
                }
            });
            return exit
                .finish(checked)
                .map_err(Failure::Stop)??
                .ok_or(Failure::Fetch);
        }
        let mut lease = self.ram.acquire().ok_or(Failure::Fetch)?;
        let mut ram = lease.grant().ok_or(Failure::Fetch)?.lend();
        let prepared = if self.source.member().is_none() {
            #[cfg(not(feature = "split"))]
            return Err(Failure::Fetch);
            #[cfg(feature = "split")]
            {
                let kit_sha256 = self.request.kit_sha256.as_ref();
                let downloaded = card
                    .read(|disk| {
                        let Some(kit_sha256) = kit_sha256 else {
                            return Ok(None);
                        };
                        k0::loader::release::split::fetch(
                            disk,
                            self.source,
                            self.request.manifest,
                            &policy.reader(),
                            kit_sha256,
                            &mut record,
                            |sizes| reserve(ram, self.initrd.clone(), sizes),
                        )
                    })?
                    .ok_or(Failure::Fetch)?;
                start = timer.now();
                downloaded
                    .prepare(|| expired(start))
                    .ok_or(Failure::Verify)?
            }
        } else {
            let downloaded = card
                .read(|disk| {
                    fetch(disk, self.source, self.request.manifest, policy, |size| {
                        ram.archive(size)
                    })
                })?
                .ok_or(Failure::Fetch)?;
            start = timer.now();
            downloaded
                .prepare(
                    |sizes| reserve(ram, self.initrd.clone(), sizes),
                    || expired(start),
                )
                .ok_or(Failure::Verify)?
        };
        let info = linux.prepare(prepared, None, || expired(start))?;
        Ok(Checked {
            lease: Some(lease),
            info,
        })
    }
}

struct Linux<'a> {
    #[cfg(all(feature = "logo", feature = "split"))]
    frame: Option<k0::boot::framebuffer::Framebuffer>,
    platform: Option<args::Platform<'a>>,
    request: &'a Verification<'a>,
    initrd: Range<u32>,
    marker: Option<&'a str>,
}

impl Linux<'_> {
    fn prepare(
        &self,
        mut prepared: Prepared<'_>,
        report: Option<&[u8]>,
        expired: impl FnOnce() -> bool,
    ) -> Result<Details, Failure> {
        let buffers = &mut prepared.buffers;
        let Some(regions) = buffers.placement() else {
            buffers.clear();
            return Err(Failure::PrepareTree);
        };
        let [kernel, _, dt] = buffers.starts;
        let initrd = match self.request.mode {
            ReleaseMode::Inspect | ReleaseMode::Kit => buffers.ramdisk(),
            ReleaseMode::UsbControl => (self.initrd.start == memory::USB_INITRD.start
                && self.initrd.end <= memory::USB_INITRD.end)
                .then_some(self.initrd.clone()),
        };
        let mut command = [0; 512];
        let stdout = match self.request.profile {
            Profile::Public => None,
            Profile::Dev => Some(c"serial0:115200n8"),
        };
        let line = self.platform.as_ref().and_then(|platform| {
            args::compose(
                self.request.profile,
                prepared.command,
                platform,
                &mut command,
            )
        });
        let edited = line
            .filter(|_| tree::compatible(buffers.parts[2], stdout))
            .and_then(|line| {
                let extra = self.marker.map(|value| (MARKER, value));
                #[cfg(feature = "app-profile")]
                let extra = if self.request.signed_plan && self.request.profile == Profile::Dev {
                    Some((profile::PROPERTY, profile::EMPTY))
                } else {
                    extra
                };
                chosen::prepare_with(
                    buffers.parts[2],
                    line,
                    initrd?,
                    extra,
                    stdout,
                    report.map(|bytes| (k0::formats::k0br::PROPERTY, bytes)),
                )
                .ok()
            })
            .filter(|_| !expired());
        let Some(len) = edited else {
            buffers.clear();
            return Err(Failure::PrepareTree);
        };
        #[cfg(all(feature = "logo", feature = "split"))]
        let published = self
            .frame
            .filter(|_| self.request.signed_plan)
            .and_then(|frame| k0::linux::handoff::publish::<super::Dc0>(buffers.parts[2], frame));
        #[cfg(all(feature = "logo", feature = "split"))]
        let len = published.unwrap_or(len);
        Ok(Details {
            #[cfg(feature = "app-profile")]
            slot: profile::Slot::locate(&buffers.parts[2][..len]),
            regions,
            #[cfg(all(feature = "logo", feature = "split"))]
            keeps_frame: published.is_some(),
            kernel: (self.request.mode != ReleaseMode::Inspect).then_some(kernel),
            digest: prepared.digest,
            tree: dt,
            length: len as u32,
        })
    }
}
