#![no_std]
#![no_main]

use core::panic::PanicInfo;

mod board;
#[expect(unsafe_code, reason = "ARM entry and physical access")]
mod hardware;

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
