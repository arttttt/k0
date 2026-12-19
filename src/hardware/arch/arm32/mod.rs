use crate::{board, hardware::Firmware};
use k0::boot::Image;

core::arch::global_asm!(include_str!("entry.S"), options(raw));

// _start passes the loaded image bounds on its private stack.
#[unsafe(no_mangle)]
unsafe extern "C" fn board_main(kernel: u32, _: u32, dtb: u32, image: &Image) -> u32 {
    // SAFETY: single privileged entry with exclusive RAM and peripheral access.
    // Mocha provides exclusive staging RAM outside those firmware inputs.
    let entry = unsafe {
        Firmware::new(
            image,
            kernel,
            dtb,
            #[cfg(feature = "stage")]
            board::STAGING,
        )
    };
    match board::start(entry) {
        Ok(()) => 0,
        Err(status) => status as u32,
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
