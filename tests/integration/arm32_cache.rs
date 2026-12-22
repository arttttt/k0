//! Run the privileged cache and MMU operations of the firmware on an ARM CPU model.
//! The caller observes every instruction and owns the marker word.
#![no_std]
use core::sync::atomic::{AtomicU32, Ordering};

#[path = "../../src/hardware/arch/arm32/barriers.rs"]
mod barriers;
#[path = "../../src/hardware/arch/arm32/cortex_a15.rs"]
mod cortex_a15;
#[path = "../../src/hardware/arch/arm32/cp15.rs"]
#[expect(dead_code, reason = "The model does not qualify the L2 cache.")]
mod cp15;
#[path = "../../src/hardware/arch/arm32/dcache.rs"]
mod dcache;
#[path = "../../src/hardware/arch/arm32/icache.rs"]
mod icache;
#[path = "../../src/hardware/arch/arm32/registers.rs"]
mod registers;
#[path = "../../src/hardware/arch/arm32/span.rs"]
mod span;
#[path = "../../src/hardware/arch/arm32/transition.rs"]
mod transition;
#[path = "../../src/hardware/arch/arm32/translation.rs"]
#[expect(dead_code, reason = "The model has no devices to map.")]
mod translation;

use span::Span;
use translation::{Error, Memory, Region};

const REFUSED: u32 = 0;
const COMPLETED: u32 = 1;
const NOT_ENABLED: u32 = 2;
const NOT_RESTORED: u32 = 3;
const SHARED_GRANULE: u32 = 4;
const BAD_STATE: u32 = 5;
const BAD_REGIONS: u32 = 6;
const BAD_TABLES: u32 = 7;
/// The test passed an unknown operation or an invalid range.
const BAD_REQUEST: u32 = 8;

const ICACHE: u32 = 0;
const CLEAN_INVALIDATE: u32 = 1;
const DEVICE_WRITE: u32 = 2;
const PUBLISH_CODE: u32 = 3;
const CLEAN_INVALIDATE_ALL: u32 = 4;
const DATA_CACHE: u32 = 5;

/// The memory of the model. The marker is the first word of the data.
const CODE_START: u32 = 0x10_0000;
const CODE_BYTES: u32 = 0x10_0000;
const DATA_BYTES: u32 = 0x2000;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop()
    }
}

#[inline(never)]
pub extern "C" fn exercise_cache(
    operation: u32,
    marker: &AtomicU32,
    start: u32,
    bytes: u32,
) -> u32 {
    // SAFETY: the model has one CPU, no interrupts and no hypervisor. All
    // of its mapped memory tolerates speculative reads. It has no caches
    // and stores no code.
    let Some(mut cpu) = (unsafe { cp15::Cpu::take() }) else {
        return REFUSED;
    };
    if operation == ICACHE {
        return match cpu.with_icache(|| marker.store(COMPLETED, Ordering::Relaxed)) {
            Ok(((), icache::Restoration::Confirmed)) => COMPLETED,
            Ok(((), icache::Restoration::Unconfirmed)) => NOT_RESTORED,
            Err(_) => NOT_ENABLED,
        };
    }
    if operation == DATA_CACHE {
        // SAFETY: the test maps this memory and gives it to nobody else.
        let tables = unsafe {
            core::slice::from_raw_parts_mut(
                core::ptr::with_exposed_provenance_mut(start as usize),
                bytes as usize / size_of::<u32>(),
            )
        };
        return exercise_map(&mut cpu, marker, tables);
    }
    let Some(span) = Span::new(start, bytes) else {
        return BAD_REQUEST;
    };
    // SAFETY: the MMU is off and the model has no caches or devices, so no
    // operation can change or lose data.
    unsafe {
        match operation {
            CLEAN_INVALIDATE => cpu.clean_invalidate(span),
            DEVICE_WRITE => match cpu.give_to_device(span) {
                Ok(buffer) => cpu.take_from_device(buffer),
                Err(dcache::SharedGranule) => return SHARED_GRANULE,
            },
            PUBLISH_CODE => cpu.publish_code(span),
            CLEAN_INVALIDATE_ALL => cpu.clean_invalidate_all(),
            _ => return BAD_REQUEST,
        }
    }
    COMPLETED
}

fn exercise_map(cpu: &mut cp15::Cpu, marker: &AtomicU32, tables: &mut [u32]) -> u32 {
    let data = core::ptr::from_ref(marker).addr() as u32;
    let (Some(code), Some(data)) = (
        Span::new(CODE_START, CODE_BYTES),
        Span::new(data, DATA_BYTES),
    ) else {
        return BAD_REQUEST;
    };
    let regions = [
        Region {
            span: code,
            memory: Memory::Code,
        },
        Region {
            span: data,
            memory: Memory::Data,
        },
    ];
    let run = |_: &mut cp15::Cpu| marker.store(COMPLETED, Ordering::Relaxed);
    // SAFETY: the regions hold the whole program, its stack and the marker.
    // The model has no caches, devices or exceptions.
    match unsafe { cpu.with_data_cache(tables, &regions, run) } {
        Ok(((), icache::Restoration::Confirmed)) => COMPLETED,
        Ok(((), icache::Restoration::Unconfirmed)) | Err((Error::NotRestored, _)) => NOT_RESTORED,
        Err((Error::NotEnabled, _)) => NOT_ENABLED,
        Err((Error::State, _)) => BAD_STATE,
        Err((Error::Unmapped | Error::Unaligned | Error::Overlap, _)) => BAD_REGIONS,
        Err((Error::Tables, _)) => BAD_TABLES,
    }
}
