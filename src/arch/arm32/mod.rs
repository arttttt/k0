use crate::{board, entry::Firmware};
use k0::boot::Image;

core::arch::global_asm!(include_str!("entry.S"), options(raw));

// _start passes the loaded image bounds on its private stack.
#[unsafe(no_mangle)]
unsafe extern "C" fn board_main(kernel: u32, _: u32, dtb: u32, image: &Image) -> u32 {
    // SAFETY: single privileged entry with exclusive RAM and peripheral access.
    let entry = unsafe { Firmware::new(image, kernel, dtb) };
    match unsafe { board::start(entry) } {
        Ok(()) => 0,
        Err(status) => status as u32,
    }
}
