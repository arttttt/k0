use crate::{board, hardware::Firmware};
use k0::boot::Image;

mod barriers;
mod cortex_a15;
#[expect(dead_code, reason = "No boot path controls the caches or MMU yet.")]
mod cp15;
mod dcache;
mod icache;
mod registers;
mod span;
mod transition;
#[expect(dead_code, reason = "No boot path supplies a memory map yet.")]
mod translation;

core::arch::global_asm!(include_str!("entry.S"), options(raw));

// _start passes the loaded image bounds on its private stack.
#[unsafe(no_mangle)]
unsafe extern "C" fn board_main(kernel: u32, _: u32, dtb: u32, image: &Image) -> u64 {
    // SAFETY: single privileged entry with exclusive RAM and peripheral access.
    // The selected port grants exclusive use of the checked staging range.
    let entry = unsafe { Firmware::new(image, kernel, dtb, board::MEMORY, board::RESERVED) };
    match board::start(entry) {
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
