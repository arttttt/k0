//! Select Linux inputs only after authenticating the complete release.
use super::{args, card::Card, memory, tree};
use crate::hardware::EntryMemory;
use core::ops::Range;
use k0::{
    boot::buffers::{Buffers, Lease, Staging},
    config::{
        request::{MARKER, Profile, ReleaseMode, Verification},
        source::BootSource,
    },
    drivers::{Timer, mmc::sdhci::Port},
    linux::chosen,
    loader::release::{Policy, Prepared, fetch},
};

/// Only this module can construct a checked entry.
pub(crate) struct Target {
    kernel: u32,
    tree: u32,
    #[cfg(all(feature = "logo", feature = "split"))]
    scanout_tree: Option<u32>,
}

impl Target {
    #[cfg(all(feature = "logo", feature = "split"))]
    pub(super) fn keep_frame(&mut self, confirmed: impl FnOnce() -> bool) -> bool {
        if let Some(tree) = self.scanout_tree
            && confirmed()
        {
            self.tree = tree;
            return true;
        }
        false
    }

    pub(crate) fn addresses(self) -> (u32, u32) {
        (self.kernel, self.tree)
    }
}

/// A successful inspection need not authorize transfer of control.
pub(super) struct Checked<'a, 'b> {
    lease: Lease<'a, EntryMemory<'b>>,
    pub info: Details,
}

impl Checked<'_, '_> {
    pub fn into_target(self) -> Option<Target> {
        let kernel = self.info.kernel?;
        let _consumed = self.lease.seal()?;
        Some(Target {
            kernel,
            tree: self.info.tree,
            #[cfg(all(feature = "logo", feature = "split"))]
            scanout_tree: self.info.scanout_tree,
        })
    }
}

pub(super) struct Details {
    kernel: Option<u32>,
    pub digest: [u8; 32],
    pub tree: u32,
    pub length: u32,
    #[cfg(all(feature = "logo", feature = "split"))]
    scanout_tree: Option<u32>,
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
    #[cfg(all(feature = "logo", feature = "split"))]
    pub fullscreen: bool,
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
    pub fn check<R: Port, T: Timer>(
        self,
        card: Card<'_, '_, R, T>,
        timer: &T,
        #[cfg(feature = "split")] report: &mut k0::loader::release::report::Report,
    ) -> Result<Checked<'b, 'ram>, Failure> {
        #[cfg(feature = "split")]
        if self.request.signed_plan && self.request.bootargs.and_then(args::platform).is_none() {
            report.reason(k0::loader::release::report::Reason::Plan);
            return Err(Failure::Fetch);
        }
        let firmware = self.request.bootargs.ok_or(Failure::Fetch)?;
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
            firmware,
            request: self.request,
            #[cfg(all(feature = "logo", feature = "split"))]
            fullscreen: self.fullscreen,
            initrd: self.initrd.clone(),
            marker: self.marker,
        };
        #[cfg(feature = "split")]
        if self.request.signed_plan {
            use k0::loader::release::plan;
            let mut exit = plan::Exit::default();
            let checked = card
                .read(|disk| {
                    plan::load(
                        disk,
                        self.source,
                        &policy,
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
                                policy,
                                &mut record,
                                |sizes| {
                                    #[cfg(feature = "logo")]
                                    let sizes = if self.fullscreen {
                                        // Two independent trees. The first is always usable if
                                        // late display checks fail after closing storage.
                                        let [k, r, dt] = sizes;
                                        [k, r, dt.checked_add(secondary_offset(dt)?)?]
                                    } else {
                                        sizes
                                    };
                                    reserve(lease.grant()?.lend(), self.initrd.clone(), sizes)
                                },
                            )?
                            else {
                                return Ok(None);
                            };
                            // Both candidates share a single storage lease. This
                            // read-only port can never arm a trial watchdog.
                            let target = download.prepare(|| disk.expired()).and_then(|prepared| {
                                linux
                                    .prepare(prepared, result.as_deref(), || disk.expired())
                                    .ok()
                            });
                            if disk.expired() {
                                return Err(k0::drivers::mmc::Error::Timeout);
                            }
                            Ok(target
                                .filter(|info| info.kernel.is_some())
                                .map(|info| Checked { lease, info }))
                        },
                    )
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
                            policy,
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
        Ok(Checked { lease, info })
    }
}

#[cfg(all(feature = "logo", feature = "split"))]
fn secondary_offset(len: u32) -> Option<u32> {
    len.checked_add(memory::TREE_EXTRA)?
        .checked_next_multiple_of(4096)
}

struct Linux<'a> {
    #[cfg(all(feature = "logo", feature = "split"))]
    fullscreen: bool,
    firmware: &'a str,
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
        #[cfg(all(feature = "logo", feature = "split"))]
        let scanout = self
            .fullscreen
            .then(|| {
                let display = tree::display(buffers.parts[2], stdout)?;
                let len = k0::linux::tree_size(buffers.parts[2], u32::MAX).ok()?;
                Some((display, secondary_offset(len as u32)?))
            })
            .flatten();
        let edited = args::compose(
            self.request.profile,
            prepared.command,
            self.firmware,
            &mut command,
        )
        .filter(|_| tree::compatible(buffers.parts[2], stdout))
        .and_then(|line| {
            let extra = self.marker.map(|value| (MARKER, value));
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
        let scanout_tree = scanout.and_then(|(display, offset)| {
            let (plain, alternative) = buffers.parts[2].split_at_mut_checked(offset as usize)?;
            super::logo::SCREEN.publish(plain, display, alternative)?;
            dt.checked_add(offset)
        });
        Ok(Details {
            #[cfg(all(feature = "logo", feature = "split"))]
            scanout_tree,
            kernel: (self.request.mode != ReleaseMode::Inspect).then_some(kernel),
            digest: prepared.digest,
            tree: dt,
            length: len as u32,
        })
    }
}
