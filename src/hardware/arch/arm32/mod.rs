use crate::{board, hardware::Firmware};
use k0::boot::Image;

core::arch::global_asm!(include_str!("entry.S"), options(raw));

// _start passes the loaded image bounds on its private stack.
#[unsafe(no_mangle)]
unsafe extern "C" fn board_main(kernel: u32, _: u32, dtb: u32, image: &Image) -> u64 {
    // SAFETY: single privileged entry with exclusive RAM and peripheral access.
    // Mocha provides exclusive staging RAM outside those firmware inputs.
    let entry = unsafe {
        Firmware::new(
            image,
            kernel,
            dtb,
            #[cfg(any(feature = "stage", feature = "logo"))]
            board::STAGING,
        )
    };
    match board::start(entry) {
        Ok(board::Destination::Embedded) => 0,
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

#[cfg(feature = "logo")]
pub(crate) fn physical_access() -> bool {
    let control: u32;
    // SAFETY: the firmware entry runs privileged. Reading SCTLR only
    // observes the current MMU and D-cache state.
    unsafe {
        core::arch::asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack));
    }
    control & 5 == 0
}
