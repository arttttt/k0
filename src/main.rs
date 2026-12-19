#![no_std]
#![no_main]

use core::panic::PanicInfo;

mod board;
#[expect(unsafe_code, reason = "firmware ABI, physical memory and MMIO boundary")]
mod hardware;

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
