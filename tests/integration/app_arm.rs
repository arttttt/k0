//! Exercise the real split reader, DT editor and state protocol on an ARM CPU.
//! The caller owns a sparse GPT disk and a separate staging area.
#![no_std]
#![forbid(unsafe_code)]
use core::cell::Cell;
use k0::{
    boot::buffers::Buffers,
    config::{
        request::{Profile, TrialState},
        source::BootSource,
    },
    linux::chosen,
    loader::release::{
        Policy, plan,
        report::Report,
        trial::{
            Kit, StateIo,
            app::{self, AppTail, Watchdog},
        },
    },
    storage::{Block, ReadBlocks},
};

#[path = "../../src/board/mocha/args.rs"]
mod args;
#[path = "../../src/board/mocha/tree.rs"]
mod tree;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

const APP: u32 = 2048;
const LAST: u32 = 0x0747bfff;
const VOLUME: usize = 64 * 2048;
const STAGING: usize = 16 * 1024 * 1024;
const CONFIRM: u32 = 1;
const NO_WATCHDOG: u32 = 2;
const ARM_FAILED: u32 = 3;
const TORN_WRITE: u32 = 4;
const FLUSH_FAILED: u32 = 5;
const MISSING_OPT_IN: u32 = 6;
const LATE: u32 = 7;
const READBACK_FAILED: u32 = 8;

struct Disk<'a> {
    data: &'a mut [Block; VOLUME + 4],
    op: u32,
    flushed: &'a Cell<bool>,
    readback: &'a Cell<u8>,
}
impl ReadBlocks for Disk<'_> {
    type Error = ();
    fn sectors(&self) -> u32 {
        LAST + 1
    }
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
        let index = match lba {
            1 => VOLUME,
            2 => VOLUME + 1,
            LAST => VOLUME + 2,
            n if n == LAST - 32 => VOLUME + 3,
            _ => lba.checked_sub(APP).ok_or(())? as usize,
        };
        *out = *self.data.get(index).ok_or(())?;
        if self.flushed.get() {
            if self.op == READBACK_FAILED {
                return Err(());
            }
            self.readback.set(
                self.readback.get()
                    | if index == VOLUME - 2048 {
                        1
                    } else if index == VOLUME - 1024 {
                        2
                    } else {
                        0
                    },
            );
        }
        Ok(())
    }
}
impl StateIo for Disk<'_> {
    fn write_record(&mut self, lba: u32, data: &Block) -> Result<(), ()> {
        let index = lba.checked_sub(APP).ok_or(())? as usize;
        assert!(index == VOLUME - 2048 || index == VOLUME - 1024);
        assert!(!self.flushed.get());
        if self.op == TORN_WRITE {
            self.data[index][..256].copy_from_slice(&data[..256]);
        } else {
            self.data[index] = *data
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), ()> {
        self.flushed.set(true);
        if self.op == FLUSH_FAILED {
            Err(())
        } else {
            Ok(())
        }
    }
}
struct Timer<'a> {
    op: u32,
    readback: &'a Cell<u8>,
    armed: bool,
}
impl Watchdog for Timer<'_> {
    fn ready(&self) -> bool {
        self.op != NO_WATCHDOG
    }
    fn arm(&mut self, ms: u32) -> bool {
        assert_eq!(self.readback.get(), 3);
        assert_eq!(ms, 30_000);
        self.armed = self.op != ARM_FAILED;
        self.armed
    }
}

#[inline(never)]
pub extern "C" fn simulate_trial(
    data: &mut [Block; VOLUME + 4],
    config: &mut [u8; 160],
    scratch: &mut [u8; STAGING],
    op: u32,
) -> u32 {
    let (key, output) = config.split_first_chunk_mut::<32>().unwrap();
    let policy = Policy {
        key,
        device: "mocha",
        system: "smokemainline-armhf-v1",
        archive_sha256: None,
        kernel_version: None,
    };
    let readback = Cell::new(0);
    let mut disk = Disk {
        data,
        op,
        flushed: &Cell::new(false),
        readback: &readback,
    };
    let source = BootSource::new("APP", "/kernels/plan.bin", None).unwrap();
    if matches!(op, CONFIRM | LATE) {
        let kit = Kit {
            archive: output[41..73].try_into().unwrap(),
            descriptor: output[73..105].try_into().unwrap(),
        };
        return u32::from(
            app::confirm(&mut disk, &source, &policy, &output[..41], kit, op != LATE).unwrap(),
        );
    }
    let mut report = Report::new(Profile::Dev, true);
    let mut control = AppTail(Timer {
        op,
        readback: &readback,
        armed: false,
    });
    let state = (op != MISSING_OPT_IN).then_some(TrialState::AppTailV1);
    let result = plan::load(
        &mut disk,
        &source,
        &policy,
        &mut report,
        state,
        &mut control,
        |disk, slot, result| {
            let mut record = [0; 512];
            let downloaded = plan::fetch(slot, disk, &source, policy, &mut record, |[k, r, t]| {
                let (kernel, other) = scratch.split_at_mut_checked(k as usize)?;
                let (rd, other) = other.split_at_mut_checked(r as usize)?;
                let tree = other.get_mut(..t as usize + 16384)?;
                Some(Buffers {
                    starts: [0, k, k + r],
                    parts: [kernel, rd, tree],
                })
            })?;
            let Some(prepared) = downloaded.and_then(|d| d.prepare(|| false)) else {
                return Ok(None);
            };
            let stdout = Some(c"serial0:115200n8");
            let mut line = [0; 512];
            let args = args::compose(
                Profile::Dev,
                prepared.command,
                "mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=TEST",
                &mut line,
            );
            let rd = prepared.buffers.ramdisk().unwrap();
            let tree = &mut *prepared.buffers.parts[2];
            if !tree::compatible(tree, stdout)
                || args.is_none_or(|s| {
                    chosen::prepare_with(tree, s, rd, None, stdout, result.as_ref()).is_err()
                })
            {
                return Ok(None);
            }
            Ok(result)
        },
    );
    let bytes = match result {
        Ok(Some(bytes)) => bytes,
        other => {
            if other.is_err() {
                report.transport_error();
            }
            report.embedded(b"model")
        }
    };
    output.copy_from_slice(&bytes);
    u32::from(control.0.armed)
}
