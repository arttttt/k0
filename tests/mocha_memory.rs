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
