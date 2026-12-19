//! Only a verified release may replace the embedded kernel and tree.
use super::{args, memory, tree};
use crate::hardware::EntryMemory;
use core::ops::Range;
use k0::{
    drivers::{
        Timer,
        mmc::tegra::{Controller, Port},
    },
    linux::{Verification, chosen},
    probe::{Trace, storage::with_disk},
    release::{Policy, fetch},
    source::BootSource,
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

pub(super) struct Job<'a, 'b> {
    pub request: Verification<'a>,
    pub source: &'b BootSource<'a>,
    pub ram: EntryMemory<'b>,
    pub initrd: Range<u32>,
}

impl Job<'_, '_> {
    pub fn check<R: Port, T: Timer>(
        mut self,
        controller: Controller<'_, R, T>,
        ready: bool,
        timer: &T,
        trace: &mut Trace<'_>,
    ) -> Option<Target> {
        trace.firmware_args(self.request.args_info);
        trace.release_progress(1);
        let firmware = self.request.bootargs?;
        let policy = Policy {
            key: include_bytes!(env!("K0_PUBLIC_KEY")),
            device: "mocha",
            system: "smokemainline-armhf-v1",
            archive_sha256: self.request.archive_sha256,
        };
        let downloaded = with_disk(controller, ready, trace, |disk, _| {
            fetch(disk, self.source, self.request.manifest, policy, |size| {
                self.ram.archive(size)
            })
        })??;
        trace.release_progress(2);
        let start = timer.now();
        let expired = || timer.now().wrapping_sub(start) >= 120_000_000;
        let mut prepared = downloaded.prepare(
            |mut sizes| {
                let plan = memory::plan(
                    self.ram.image(),
                    self.ram.tree(),
                    self.initrd.clone(),
                    sizes,
                )
                .ok()?;
                sizes[2] = plan.tree.end - plan.tree.start;
                self.ram.reserve(plan, sizes)
            },
            expired,
        )?;
        trace.release_progress(3);
        let buffers = &mut prepared.buffers;
        let [_, rd, dt] = buffers.starts;
        let initrd = if self.request.handoff {
            // The one-shot diagnostic always keeps the trusted USB initramfs.
            // Its location is inherited from firmware, never from the kit.
            if self.initrd.start != 0x8200_0000 || self.initrd.end > 0x8340_0000 {
                buffers.clear();
                return None;
            }
            self.initrd
        } else {
            rd..rd.checked_add(buffers.parts[1].len() as u32)?
        };
        let mut command = [0; 512];
        let edited = args::compose(prepared.command, firmware, &mut command)
            .filter(|_| tree::compatible(buffers.parts[2]))
            .and_then(|line| {
                chosen::prepare(buffers.parts[2], line, initrd, self.request.marker).ok()
            })
            .filter(|_| !expired());
        let Some(len) = edited else {
            buffers.clear();
            return None;
        };
        trace.release_progress(4);
        let out = self.request.result;
        out[..32].copy_from_slice(&prepared.digest);
        out[32..36].copy_from_slice(&dt.to_be_bytes());
        out[36..].copy_from_slice(&(len as u32).to_be_bytes());
        trace.after_hash(timer.now());
        self.request.handoff.then_some(Target {
            kernel: buffers.starts[0],
            tree: dt,
        })
    }
}
