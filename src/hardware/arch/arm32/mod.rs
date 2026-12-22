use crate::{board, hardware::Firmware};
use k0::boot::Image;

mod barriers;
#[cfg(feature = "icache")]
mod cached_hash;
mod cortex_a15;
#[expect(dead_code, reason = "No boot path uses device buffers or stored code.")]
mod cp15;
mod dcache;
mod icache;
#[cfg(feature = "icache")]
mod qualified;
mod registers;
mod span;
mod transition;
#[expect(dead_code, reason = "No boot path maps device memory.")]
mod translation;

#[cfg(all(feature = "icache", feature = "app-profile"))]
pub(crate) use self::cached_hash::Usage;
#[cfg(feature = "icache")]
pub(crate) use self::{cached_hash::CachedHash, cortex_a15::Midr, qualified::QualifiedEntry};

core::arch::global_asm!(include_str!("entry.S"), options(raw));

// _start passes the loaded image bounds on its private stack.
#[unsafe(no_mangle)]
unsafe extern "C" fn board_main(kernel: u32, _: u32, dtb: u32, image: &Image) -> u64 {
    #[cfg(feature = "icache")]
    let inherited = cp15::system_control();
    // SAFETY: single privileged entry with exclusive RAM and peripheral access.
    // The selected port grants exclusive use of the checked staging range. A
    // build with icache is only for an entry that the port has qualified.
    let entry = unsafe { Firmware::new(image, kernel, dtb, board::MEMORY, board::RESERVED) };
    let result = board::start(entry);
    // Linux must not inherit an SCTLR that k0 could not restore. ACTLR.SMP
    // stays set on purpose.
    #[cfg(feature = "icache")]
    if cp15::system_control() != inherited {
        return k0::boot::Error::Processor as u64;
    }
    match result {
        Ok(board::Destination::Embedded) => 0,
        #[cfg(feature = "storage")]
        Ok(board::Destination::Stop(error)) => error as u64,
        #[cfg(feature = "verify")]
        Ok(board::Destination::Release(target)) => {
            // AAPCS32 returns the low word in r0 and the high word in r1.
            let (kernel, tree) = target.addresses();
            (u64::from(tree) << 32) | u64::from(kernel)
        }
        Err(status) => status as u64,
    }
}

#[cfg(feature = "ext4")]
pub(crate) fn stack_used() -> u32 {
    unsafe extern "C" {
        fn k0_stack_used() -> u32;
    }
    // SAFETY: this entry owns the private stack. The leaf routine reads
    // only the aligned words between its link-time bottom and SP.
    unsafe { k0_stack_used() }
}

#[cfg(feature = "app-profile")]
pub(crate) fn system_control() -> u32 {
    cp15::system_control().0
}

/// MIDR, ACTLR, NSACR and L2CTLR, or zeros without a Cortex-A15 in SVC mode.
#[cfg(feature = "app-profile")]
pub(crate) fn processor() -> [u32; 4] {
    cp15::processor().map_or([0; 4], |cpu| {
        [cpu.midr.0, cpu.actlr.0, cpu.nsacr.0, cpu.l2ctlr]
    })
}

#[cfg(feature = "logo")]
pub(crate) fn fill_words(
    words: &mut [core::mem::MaybeUninit<u32>],
    value: u32,
) -> Option<&mut [u32]> {
    // One STM writes eight pixels. Refuse partial blocks before writing.
    let (blocks, tail) = words.as_chunks_mut::<8>();
    if blocks.is_empty() || !tail.is_empty() {
        return None;
    }
    // SAFETY: each iteration initializes exactly one aligned eight-word
    // block. The nonzero counter spans the entire exclusive slice.
    unsafe {
        core::arch::asm!(
            "2:",
            "stmia {dst}!, {{r0-r5, r8, r12}}",
            "subs {count}, {count}, #1",
            "bne 2b",
            dst = inout(reg) blocks.as_mut_ptr() => _,
            count = inout(reg) blocks.len() => _,
            in("r0") value, in("r1") value, in("r2") value, in("r3") value,
            in("r4") value, in("r5") value, in("r8") value, in("r12") value,
            options(nostack)
        );
        Some(words.assume_init_mut())
    }
}
