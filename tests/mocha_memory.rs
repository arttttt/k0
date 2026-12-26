#![forbid(unsafe_code)]

use core::ops::Range;
use k0::boot::placement::Error;

#[path = "../src/board/mocha/memory.rs"]
mod memory;

// Firmware entry ranges and the three section sizes of the first APP kit.
const IMAGE: Range<u32> = 0x80a0_0000..0x8119_e770;
const TREE: Range<u32> = 0x8340_0000..0x8341_1bd5;
const INITRD: Range<u32> = 0x8200_0000..0x820b_b424;
const SIZES: [u32; 3] = [7_944_712, 1_784_193, 84_727];

#[test]
fn stages_the_measured_kit_above_the_decompressor() {
    let p = memory::plan(IMAGE, TREE, INITRD, SIZES).unwrap();
    assert_eq!(p.kernel, 0x8400_0000..0x8479_3a08);
    assert_eq!(p.ramdisk, 0x847b_4000..0x8496_7981);
    assert_eq!(p.tree, 0x8496_8000..0x8498_0af7);
    assert_eq!(p.span(), 0x8400_0000..0x8498_0af7);
}

#[test]
fn rejects_aliases_even_outside_the_staging_window() {
    for (image, tree, initrd) in [
        (IMAGE, IMAGE, INITRD),
        (IMAGE, TREE, IMAGE),
        (IMAGE, TREE, TREE),
        (IMAGE, TREE, 0xad01_1fff..0xad01_2001),
        (IMAGE, 0xae83_1fff..0xae83_2001, INITRD),
    ] {
        assert_eq!(
            memory::plan(image, tree, initrd, SIZES),
            Err(Error::Overlap)
        );
    }
}

#[test]
fn rejects_missing_inputs_and_ranges_outside_ram() {
    for range in [0..0, 0x7fff_ffff..0x8000_0001, 0xfcff_ffff..0xfd00_0001] {
        let result = memory::plan(IMAGE, TREE, range, SIZES);
        assert_eq!(result, Err(Error::InvalidRange));
    }
    let adjacent = 0xae83_2000..0xfd00_0000;
    assert!(memory::plan(IMAGE, TREE, adjacent, SIZES).is_ok());
}

#[test]
fn protects_the_full_staged_span_and_limits_its_size() {
    for range in [0x8400_0000..0x8400_0001, 0x8498_0af6..0x8498_0af7] {
        assert_eq!(
            memory::plan(IMAGE, range, INITRD, SIZES),
            Err(Error::Overlap)
        );
    }
    let oversized = [0x0400_0000, 4096, 4096];
    let result = memory::plan(IMAGE, TREE, INITRD, oversized);
    assert_eq!(result, Err(Error::NoSpace));
}

#[path = "../src/board/mocha/args.rs"]
mod args;
#[path = "../src/board/mocha/ram.rs"]
mod ram;

const TWO_GIB: u32 = 2048; // In MiB.

#[test]
fn firmware_arguments_and_package_match_the_physical_profile() {
    #[cfg(feature = "stage")]
    assert_eq!(memory::VERIFY_TIMEOUT_US, 120_000_000);
    let map = memory::MEMORY;
    let fb = memory::FRAMEBUFFER;
    let banks = ram::layout(TWO_GIB).unwrap();
    let args = format!(
        "mem=2006M@{}M lp0_vec=2896@0xfdfff000 androidboot.serialno=Test tegra_fbmem={}@{:#x}",
        map.ram_start >> 20,
        fb.end - fb.start,
        fb.start
    );
    let command = "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet";
    let platform = args::CheckedArguments::new(&args, &banks)
        .and_then(|checked| checked.platform())
        .unwrap();
    let profile = k0::config::request::Profile::Public;
    assert!(args::compose(profile, command, &platform, &mut [0; 512]).is_some());
    let board = include_str!("../src/board/mocha/board.mk");
    assert!(board.contains(&format!("INITRD_BASE := {:#x}", memory::USB_INITRD.start)));
    assert!(board.contains(&format!("PAYLOAD_BASE := {:#x}", IMAGE.start)));
    assert_eq!(memory::USB_INITRD.end, TREE.start);
    assert!(board.contains(&format!("ZIMAGE_WORKSPACE := {}", memory::ZIMAGE_WORKSPACE)));
}

#[test]
fn both_ram_layouts_keep_the_staging_window_and_the_firmware_areas() {
    // nvdumper_reserved, tzram and lp0_vec as the firmware reports them.
    const FIRMWARE: [u32; 3] = [0xfd70_0000, 4058 << 20, 0xfdff_f000];
    for size in ram::WINDOWS_MIB {
        let banks = ram::layout(size).unwrap();
        let end = (banks.low.start_mib + banks.low.size_mib) << 20;
        assert_eq!(banks.low.start_mib << 20, memory::MEMORY.ram_start);
        assert!(end >= memory::MEMORY.firmware_start);
        assert!(FIRMWARE.iter().all(|&start| end <= start));
        let high = banks.high.map_or(0, |bank| bank.size_mib);
        assert_eq!(high, size - TWO_GIB);
    }
}

#[test]
fn invalid_window_cannot_grant_physical_memory() {
    let image = k0::boot::Image {
        start: IMAGE.start,
        end: IMAGE.end,
    };
    let check =
        |m: &k0::boot::MemoryMap| m.check(&image, IMAGE.start + 8192, TREE.start, memory::RESERVED);
    assert!(check(&memory::MEMORY).is_ok());
    let mut m = memory::MEMORY;
    for window in [
        0..8,
        m.ram_start..m.ram_start,
        m.image_limit..m.image_limit + 8,
        m.staging.start + 1..m.staging.end,
        m.staging.start..m.staging.end - 1,
    ] {
        m.staging = window;
        assert!(check(&m).is_err());
    }
    let mut m = memory::MEMORY;
    assert!(
        m.check(
            &image,
            IMAGE.start + 8192,
            TREE.start,
            &[0x83ff_fff8..0x8400_0008, 0x9000_0000..0x9000_1000]
        )
        .is_err()
    );
    assert!(
        m.check(
            &image,
            IMAGE.start + 8192,
            TREE.start,
            &[memory::MEMORY.staging]
        )
        .is_err()
    );
    assert!(
        m.check(
            &image,
            IMAGE.start + 8192,
            TREE.start,
            &[memory::FRAMEBUFFER, 0x8000_0000..0x8000_0000]
        )
        .is_err()
    );
    assert!(
        m.check(
            &image,
            IMAGE.start + 8192,
            TREE.start,
            &[memory::FRAMEBUFFER, 0x7fff_0000..0x8000_0000]
        )
        .is_err()
    );
    assert!(
        m.check(
            &image,
            IMAGE.start + 8192,
            TREE.start,
            &[memory::FRAMEBUFFER, 0xfcff_0000..0xff00_0000]
        )
        .is_err()
    );
    assert!(check(&m).is_ok());
    m.firmware_start = m.image_limit - 1;
    assert!(check(&m).is_err());
    m = memory::MEMORY;
    m.ram_start = 0;
    m.staging = 0..0x8000_0000;
    assert!(check(&m).is_err());
    m.staging.end -= 8;
    assert!(check(&m).is_ok());
    m.ram_start = m.image_limit;
    assert!(check(&m).is_err());
}

#[test]
fn firmware_ram_limit_is_stricter_than_linux_and_excludes_lp0() {
    const MIB: u32 = 1 << 20;
    let base = memory::MEMORY.ram_start;
    let linux_end = base + 2006 * MIB;
    assert_eq!(memory::MEMORY.firmware_start + 6 * MIB, linux_end);
    let lp0 = 0xfdff_f000..0xfdff_f000 + 2896;
    assert!(linux_end <= lp0.start && lp0.end < 0xfe00_0000);
}
