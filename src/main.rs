#![no_std]
#![no_main]

use core::panic::PanicInfo;

mod arch;
mod board;
mod entry;
mod soc;

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
