#![no_std]
#![no_main]

use core::arch::global_asm;
use core::panic::PanicInfo;
use k0::boot::Image;

#[cfg(feature = "mocha")]
#[path = "board/mocha/mod.rs"]
mod board;
#[path = "drivers/display/tegra.rs"]
mod display;
#[path = "drivers/mmc/tegra.rs"]
mod sdmmc;
#[path = "soc/tegra124/mod.rs"]
mod soc;

#[cfg(target_arch = "arm")]
global_asm!(include_str!("arch/arm32/entry.S"), options(raw));

#[cfg(embedded_kernel)]
#[used]
#[unsafe(link_section = ".kernel")]
static ZIMAGE: [u8; include_bytes!(env!("K0_ZIMAGE")).len()] =
    *include_bytes!(env!("K0_ZIMAGE"));

// Called once on the private stack, with the image bounds pushed by _start.
#[unsafe(no_mangle)]
unsafe extern "C" fn board_main(kernel: u32, _: u32, dtb: u32, image: &Image) -> u32 {
    // SAFETY: the firmware supplies exclusive access to this RAM and the board.
    match unsafe { board::prepare(image, kernel, dtb) } {
        Ok(()) => 0,
        Err(status) => status as u32,
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
