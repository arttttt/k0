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
    formats::k0br::{Medium, SIZE as REPORT_BYTES},
    linux::chosen,
    loader::release::{
        Policy, plan,
        report::Report,
        trial::{
            Kit, StateIo,
            app::{self, AppTail, Tail},
        },
    },
    storage::{Block, ReadBlocks},
};

#[path = "../../src/board/mocha/args.rs"]
mod args;
#[path = "../../src/board/mocha/ram.rs"]
mod ram;
#[path = "../../src/board/mocha/tree.rs"]
mod tree;
mod watchdog;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

const APP: u32 = 2048;
const TWO_GIB: u32 = 2048; // In MiB.
const MOCHA_LABEL: &str = "APP";
const MOCHA_PERIOD_MS: u32 = 30_000;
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
const OTHER_PORT: u32 = 9;
const OTHER_CONFIRM: u32 = 10;
const FRACTIONAL_PERIOD: u32 = 11;
const EXCESSIVE_PERIOD: u32 = 12;
const NO_REPORT: u32 = 13;
const OTHER_BOOT: u32 = 14;
const UNCERTAIN: u32 = 15;
const CLOSE_FAILED: u32 = 16;
const LATE_COMMIT: u32 = 17;
const WORKING_IO: u32 = 18;
const WORKING_ONLY_BUDGET: u32 = 19;
// Faults of the state medium, passed above the operation number.
const WRITE_LOST: u32 = 1;
const WRITE_TORN: u32 = 2;
const WRITE_APPLIED: u32 = 3;
const FLUSH_LOST: u32 = 4;
// Plus the number of the record read that fails.
const READ_RECORD: u32 = 16;
const OTHER_LABEL: &str = "OS-B";
const OTHER_PERIOD_MS: u32 = 12_000;

#[repr(C)]
#[derive(Default)]
struct RecordReads {
    before_write: u32,
    total: u32,
}

struct Disk<'a> {
    data: &'a mut [Block; VOLUME + 4],
    op: u32,
    fault: u32,
    record_reads: &'a mut RecordReads,
    undo: Option<(usize, Block)>,
    reads: usize,
    flushed: &'a Cell<bool>,
    readback: &'a Cell<u8>,
}
impl k0::storage::Session for Disk<'_> {
    fn window(&self) -> k0::storage::Window {
        k0::storage::Window {
            remaining_us: if self.op == WORKING_ONLY_BUDGET
                || (self.op == LATE_COMMIT && self.reads >= 2048)
            {
                28_000_000
            } else {
                58_000_000
            },
            bits_per_second: 51_000_000 / 8,
        }
    }
}
impl ReadBlocks for Disk<'_> {
    type Error = ();
    fn sectors(&self) -> u32 {
        LAST + 1
    }
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), ()> {
        self.reads += 1;
        let index = match lba {
            1 => VOLUME,
            2 => VOLUME + 1,
            LAST => VOLUME + 2,
            n if n == LAST - 32 => VOLUME + 3,
            _ => lba.checked_sub(APP).ok_or(())? as usize,
        };
        if index == VOLUME - 2048 || index == VOLUME - 1024 {
            let number = self.record_reads.total;
            self.record_reads.total += 1;
            if self.fault == READ_RECORD + number {
                return Err(());
            }
        }
        *out = *self.data.get(index).ok_or(())?;
        if self.flushed.get() {
            if self.op == READBACK_FAILED || (self.op == WORKING_IO && self.readback.get() == 3) {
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
    fn write_record(&mut self, op: k0::loader::release::trial::Write<'_>) -> Result<(), ()> {
        let (lba, data) = (op.sector(), op.bytes());
        let index = lba.checked_sub(APP).ok_or(())? as usize;
        assert!(index == VOLUME - 2048 || index == VOLUME - 1024);
        assert!(!self.flushed.get());
        self.record_reads.before_write = self.record_reads.total;
        self.undo = Some((index, self.data[index]));
        if self.fault == WRITE_LOST {
            return Err(());
        }
        if matches!(self.op, TORN_WRITE | WORKING_IO) || self.fault == WRITE_TORN {
            self.data[index][..256].copy_from_slice(&data[..256]);
        } else {
            self.data[index] = *data
        }
        if matches!(self.fault, WRITE_TORN | WRITE_APPLIED) {
            Err(())
        } else {
            Ok(())
        }
    }
    fn flush(&mut self) -> Result<(), ()> {
        self.flushed.set(true);
        if let Some((index, old)) = self.undo.filter(|_| self.fault == FLUSH_LOST) {
            self.data[index] = old;
            return Err(());
        }
        if self.op == FLUSH_FAILED {
            Err(())
        } else {
            Ok(())
        }
    }
}

#[repr(C)]
pub struct Exchange {
    data: [u8; 32 + REPORT_BYTES],
    watchdog: [u32; 3],
    signed: [u8; plan::SIZE],
    record_reads: RecordReads,
}

#[inline(never)]
pub extern "C" fn simulate_trial(
    data: &mut [Block; VOLUME + 4],
    config: &mut Exchange,
    scratch: &mut [u8; STAGING],
    op: u32,
) -> u32 {
    let (op, fault) = (op & 0xff, op >> 8);
    let (key, output) = config.data.split_first_chunk_mut::<32>().unwrap();
    let policy = Policy {
        key,
        device: "mocha",
        system: "smokemainline-armhf-v1",
        archive_sha256: None,
        kernel_version: None,
    };
    let readback = Cell::new(0);
    config.record_reads = RecordReads::default();
    let mut disk = Disk {
        data,
        op,
        fault,
        record_reads: &mut config.record_reads,
        undo: None,
        reads: 0,
        flushed: &Cell::new(false),
        readback: &readback,
    };
    let state = (op != MISSING_OPT_IN).then_some(TrialState::AppTailV1);
    let other = matches!(op, OTHER_PORT | OTHER_CONFIRM | NO_REPORT | OTHER_BOOT);
    let (label, path) = if other {
        (OTHER_LABEL, "/boot/next")
    } else {
        (MOCHA_LABEL, "/kernels/boot-plan.bin")
    };
    let ms = match op {
        OTHER_PORT | OTHER_CONFIRM | NO_REPORT | OTHER_BOOT => OTHER_PERIOD_MS,
        FRACTIONAL_PERIOD => 12_500,
        EXCESSIVE_PERIOD => 300_000,
        _ => MOCHA_PERIOD_MS,
    };
    let period = core::num::NonZeroU32::new(ms).unwrap();
    let source = BootSource::new(label, path, None).unwrap();
    let tail = Tail::requested(state, label, period);
    if matches!(op, CONFIRM | LATE | OTHER_CONFIRM) {
        let kit = Kit {
            archive: output[41..73].try_into().unwrap(),
            descriptor: output[73..105].try_into().unwrap(),
        };
        return match app::confirm(
            &mut disk,
            tail.unwrap(),
            &source,
            &policy,
            &output[..41],
            kit,
            op != LATE,
        ) {
            Ok(accepted) => u32::from(accepted),
            Err(()) => 2,
        };
    }
    let mut report = if op == NO_REPORT {
        Report::disabled(Profile::Dev)
    } else {
        // A report for a different GPT label must fail before disk access.
        let mismatched = BootSource::new(MOCHA_LABEL, "/kernels/boot-plan.bin", None).unwrap();
        let origin = if op == OTHER_PORT {
            &mismatched
        } else {
            &source
        };
        Report::for_source(Profile::Dev, Medium::Emmc, origin)
    };
    let mut control = AppTail {
        tail,
        watchdog: watchdog::Pair::new(op, &readback),
    };
    if op == OTHER_PORT {
        use plan::{Admission, Control};
        // An incompatible report must stop selection before any disk I/O.
        assert!(
            plan::load(
                &mut disk,
                &source,
                &policy.reader(),
                &mut report,
                &mut plan::Exit::default(),
                &mut control,
                |_, _, _| -> Result<Option<()>, ()> { panic!() }
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(disk.reads, 0);
        // Exercise the state protocol in isolation. No report is emitted.
        let Some(verified) = plan::verify(&config.signed, &policy, label) else {
            return 0;
        };
        control.tail = Tail::requested(state, MOCHA_LABEL, period);
        assert!(matches!(
            control.inspect(&mut disk, &source, &verified),
            Ok(Admission::Skip(_))
        ));
        control.tail = tail;
        return match control.inspect(&mut disk, &source, &verified) {
            Ok(Admission::Pending { token, watchdog_ms }) => {
                let ms = watchdog_ms.get();
                assert_eq!(
                    control.commit(&mut disk, token, ms),
                    Ok(plan::Commit::Armed)
                );
                config.watchdog = control.watchdog.snapshot();
                ms
            }
            Ok(Admission::Skip(_)) => 0,
            _ => panic!(),
        };
    }
    let mut checks = 0;
    let mut exit = plan::Exit::default();
    let result = plan::load(
        &mut disk,
        &source,
        &policy.reader(),
        &mut report,
        &mut exit,
        &mut control,
        |disk, slot, result| {
            checks += 1;
            let mut record = [0; 512];
            let downloaded = plan::fetch(
                slot,
                disk,
                &source,
                &policy.reader(),
                &mut record,
                |[k, r, t]| {
                    let (kernel, other) = scratch.split_at_mut_checked(k as usize)?;
                    let (rd, other) = other.split_at_mut_checked(r as usize)?;
                    let tree = other.get_mut(..t as usize + 16384)?;
                    Some(Buffers {
                        starts: [0, k, k + r],
                        parts: [kernel, rd, tree],
                    })
                },
            )?;
            let Some(prepared) = downloaded.and_then(|d| d.prepare(|| false)) else {
                return Ok(None);
            };
            let stdout = Some(c"serial0:115200n8");
            let mut line = [0; 512];
            let args = args::CheckedArguments::new(
                "mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=TEST",
                &ram::layout(TWO_GIB).unwrap(),
            );
            let platform = args.and_then(|checked| checked.platform()).unwrap();
            let args = args::compose(Profile::Dev, prepared.command, &platform, &mut line);
            let rd = prepared.buffers.ramdisk().unwrap();
            let tree = &mut *prepared.buffers.parts[2];
            if !tree::compatible(tree, stdout)
                || args.is_none_or(|s| {
                    chosen::prepare_with(
                        tree,
                        s,
                        rd,
                        None,
                        stdout,
                        result
                            .as_deref()
                            .map(|bytes| (k0::formats::k0br::PROPERTY, bytes)),
                    )
                    .is_err()
                })
            {
                return Ok(None);
            }
            Ok(Some((result, prepared.digest)))
        },
    );
    if matches!(
        op,
        WORKING_IO | READBACK_FAILED | FLUSH_FAILED | CLOSE_FAILED | UNCERTAIN
    ) {
        assert!(!exit.may_retry());
    }
    if op == WORKING_ONLY_BUDGET {
        assert_eq!(checks, 1);
        assert!(exit.may_retry() && !disk.flushed.get());
        assert_eq!(control.watchdog.snapshot(), [0; 3]);
    }
    let closed = if op == CLOSE_FAILED { Err(()) } else { result };
    let result = match exit.finish(closed) {
        Ok(outcome) => outcome,
        Err(error) => {
            assert_eq!(checks, 1);
            config.watchdog = control.watchdog.snapshot();
            return error as u32;
        }
    };
    if op == LATE_COMMIT {
        assert_eq!(checks, 2);
        assert!(matches!(result, Ok(Some(_))) && !disk.flushed.get());
        assert_eq!(control.watchdog.snapshot(), [0; 3]);
    }
    if op == NO_REPORT {
        // With no ticket channel only the working kit may be checked.
        let (bytes, archive) = result.unwrap().unwrap();
        assert_eq!(checks, 1);
        assert!(bytes.is_none() && !disk.flushed.get());
        assert_eq!(control.watchdog.snapshot(), [0; 3]);
        output[..archive.len()].copy_from_slice(&archive);
        return 0;
    }
    let bytes = match result {
        Ok(Some((Some(bytes), _))) => bytes,
        other => {
            if other.is_err() {
                report.transport_error();
            }
            report.embedded(b"model")
        }
    };
    output[..bytes.len()].copy_from_slice(&bytes);
    config.watchdog = control.watchdog.snapshot();
    config.watchdog[2]
}
