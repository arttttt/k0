//! Only a verified release may replace the embedded kernel and tree.
use super::{args, memory, tree};
use crate::hardware::EntryMemory;
use core::ops::Range;
use k0::{
    boot::buffers::Buffers,
    config::{request::Verification, source::BootSource},
    drivers::{
        Timer,
        mmc::tegra::{Controller, Observation, Port},
    },
    linux::chosen,
    loader::release::{Policy, fetch},
};

/// Only this module can construct a checked entry.
pub(crate) struct Target {
    kernel: u32,
    tree: u32,
}

impl Target {
    pub(crate) fn addresses(self) -> (u32, u32) {
        (self.kernel, self.tree)
    }
}

/// A successful inspection need not authorize transfer of control.
pub(super) struct Checked {
    pub target: Option<Target>,
    pub digest: [u8; 32],
    pub tree: u32,
    pub length: u32,
}

pub(super) enum Failure {
    Fetch,
    Verify,
    PrepareTree,
}

pub(super) struct Job<'a, 'b> {
    pub request: Verification<'a>,
    pub marker: Option<&'a str>,
    pub source: &'b BootSource<'a>,
    pub ram: EntryMemory<'b>,
    pub initrd: Range<u32>,
}

fn reserve(ram: EntryMemory<'_>, initrd: Range<u32>, mut sizes: [u32; 3]) -> Option<Buffers<'_>> {
    let plan = memory::plan(ram.image(), ram.tree(), initrd, sizes).ok()?;
    sizes[2] = plan.tree.end - plan.tree.start;
    ram.reserve(plan, sizes)
}

impl Job<'_, '_> {
    pub fn check<R: Port, T: Timer>(
        mut self,
        controller: Controller<'_, R, T>,
        ready: bool,
        timer: &T,
        observer: Option<&mut Observation>,
    ) -> Result<Checked, Failure> {
        let firmware = self.request.bootargs.ok_or(Failure::Fetch)?;
        let policy = Policy {
            key: include_bytes!(env!("K0_PUBLIC_KEY")),
            device: "mocha",
            system: "smokemainline-armhf-v1",
            archive_sha256: self.request.archive_sha256,
        };
        let start;
        let expired = |since| timer.now().wrapping_sub(since) >= 120_000_000;
        #[cfg(feature = "split")]
        let mut record = [0; 512];
        let mut prepared = if self.source.member().is_none() {
            #[cfg(not(feature = "split"))]
            return Err(Failure::Fetch);
            #[cfg(feature = "split")]
            {
                let kit_sha256 = self.request.kit_sha256.as_ref().ok_or(Failure::Fetch)?;
                let downloaded = controller
                    .with_disk(ready, observer, |disk| {
                        k0::loader::release::split::fetch(
                            disk,
                            self.source,
                            self.request.manifest,
                            policy,
                            kit_sha256,
                            &mut record,
                            |sizes| reserve(self.ram, self.initrd.clone(), sizes),
                        )
                    })
                    .map_err(|_| Failure::Fetch)?
                    .ok_or(Failure::Fetch)?;
                start = timer.now();
                downloaded
                    .prepare(|| expired(start))
                    .ok_or(Failure::Verify)?
            }
        } else {
            let downloaded = controller
                .with_disk(ready, observer, |disk| {
                    fetch(disk, self.source, self.request.manifest, policy, |size| {
                        self.ram.archive(size)
                    })
                })
                .map_err(|_| Failure::Fetch)?
                .ok_or(Failure::Fetch)?;
            start = timer.now();
            downloaded
                .prepare(
                    |sizes| reserve(self.ram, self.initrd.clone(), sizes),
                    || expired(start),
                )
                .ok_or(Failure::Verify)?
        };
        let buffers = &mut prepared.buffers;
        let [_, rd, dt] = buffers.starts;
        // The current handoff profile keeps the trusted firmware initramfs.
        let initrd = if self.request.handoff {
            (self.initrd.start == 0x8200_0000 && self.initrd.end <= 0x8340_0000)
                .then_some(self.initrd)
        } else {
            rd.checked_add(buffers.parts[1].len() as u32)
                .map(|end| rd..end)
        };
        let mut command = [0; 512];
        let edited = args::compose(prepared.command, firmware, &mut command)
            .filter(|_| tree::compatible(buffers.parts[2]))
            .and_then(|line| {
                let extra = self.marker.map(|value| (c"k0,probe", value));
                chosen::prepare(buffers.parts[2], line, initrd?, extra).ok()
            })
            .filter(|_| !expired(start));
        let Some(len) = edited else {
            buffers.clear();
            return Err(Failure::PrepareTree);
        };
        Ok(Checked {
            target: self.request.handoff.then_some(Target {
                kernel: buffers.starts[0],
                tree: dt,
            }),
            digest: prepared.digest,
            tree: dt,
            length: len as u32,
        })
    }
}
