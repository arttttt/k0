#![cfg(feature = "ram-info")]
#![forbid(unsafe_code)]

use core::num::NonZeroU8;
use k0::{
    boot::banks::Bank,
    config::memory::{Fault, MemoryArguments},
    drivers::{display::text::Page, memory::tegra124::Aperture},
};

#[path = "../src/board/mocha/ram.rs"]
mod ram;
#[path = "../src/board/mocha/ram_info/report.rs"]
mod report;

use report::Verdict::{self, Match, Mismatch, Unknown};

const ONE: &str = "mem=2006M@2048M";
const TWO: &str = "mem=2006M@2048M mem=1024M@4096M";

/// A tree with one /chosen node and the given values of `bootargs`.
fn tree(values: &[&[u8]]) -> Vec<u8> {
    const HEADER: usize = 40;
    const STRUCTURE: usize = HEADER + 16;
    let mut blob = vec![0; STRUCTURE];
    let word = |blob: &mut Vec<u8>, value: usize| blob.extend((value as u32).to_be_bytes());
    word(&mut blob, 1);
    word(&mut blob, 0);
    word(&mut blob, 1);
    blob.extend(b"chosen\0\0");
    for value in values {
        word(&mut blob, 3);
        word(&mut blob, value.len());
        word(&mut blob, 0);
        blob.extend_from_slice(value);
        blob.resize(blob.len().next_multiple_of(4), 0);
    }
    for token in [2, 2, 9] {
        word(&mut blob, token);
    }
    let strings = blob.len();
    let names = b"bootargs\0";
    blob.extend(names);
    let header = [
        0xd00d_feed,
        blob.len(),
        STRUCTURE,
        strings,
        HEADER,
        17,
        16,
        0,
        names.len(),
        strings - STRUCTURE,
    ];
    for (out, value) in blob.as_chunks_mut::<4>().0.iter_mut().zip(header) {
        out.copy_from_slice(&(value as u32).to_be_bytes());
    }
    blob
}

fn read_tree(tree: &[u8]) -> MemoryArguments {
    MemoryArguments::read(tree, ram::COMMAND_LINE_BYTES)
}

fn read(line: &str) -> MemoryArguments {
    read_tree(&tree(&[line.as_bytes()]))
}

fn bank(size_mib: u32, start_mib: u32) -> Bank {
    Bank {
        size_mib,
        start_mib,
    }
}

#[test]
fn reads_banks_in_order_and_ignores_other_arguments() {
    let expected = [bank(2006, 2048), bank(1024, 4096)];
    for line in [
        TWO,
        "memtype=0 mem=2006M@2048M\tserial=x  mem=1024M@4096M -- mem=1M@1M",
        "note=\"a mem=5M@5M\" mem=2006M@2048M mem=1024M@4096M",
    ] {
        let found = read(line);
        assert_eq!(found.banks(), expected, "{line}");
        assert_eq!(found.fault(), None, "{line}");
    }
    // The property can end with zeros.
    let found = read_tree(&tree(&[b"mem=2006M@2048M\0\0"]));
    assert_eq!((found.banks(), found.fault()), (&expected[..1], None));
    let largest = read("mem=4294967295M@4096M");
    assert_eq!(largest.banks(), [bank(u32::MAX, 4096)]);
}

#[test]
fn names_every_reason_for_an_incomplete_list() {
    let found = |values: &[&[u8]]| read_tree(&tree(values)).fault();
    assert_eq!(found(&[]), Some(Fault::NoArguments));
    let one = ONE.as_bytes();
    assert_eq!(found(&[one, one]), Some(Fault::RepeatedArguments));
    assert_eq!(found(&[b"mem=2006M@2048M\0x"]), Some(Fault::Text));
    assert_eq!(found(&[b"mem=2006M@2048M \xff"]), Some(Fault::Text));
    assert_eq!(found(&[b""]), Some(Fault::Text));
    for line in [
        "quiet mem=2006M@2048M \"",
        "mem=2006M@2048M x=\"a mem=1M@1M",
    ] {
        assert_eq!(found(&[line.as_bytes()]), Some(Fault::Text), "{line}");
    }
    // The firmware's buffer has room for 1023 characters and a NUL.
    for (length, fault) in [
        (1022, None),
        (1023, Some(Fault::Cut)),
        (1024, Some(Fault::Cut)),
    ] {
        let line = format!("{ONE} {}", "x".repeat(length - ONE.len() - 1));
        assert_eq!(found(&[line.as_bytes()]), fault, "{length}");
    }
    for line in ["quiet", "-- mem=2006M@2048M", "xmem=1M@1M"] {
        assert_eq!(found(&[line.as_bytes()]), Some(Fault::NoBanks), "{line}");
    }
    for value in [
        "mem",
        "mem=",
        "mem=2006M",
        "mem=2006@2048M",
        "mem=2006M@0x80000000",
        "mem=2G@2048M",
        "mem=02006M@2048M",
        "mem=0M@2048M",
        "mem=M@2048M",
        "mem=+6M@2048M",
        "mem=4294967296M@2048M",
        "mem=2006M@2048M@1M",
        "mem=\"2006M@2048M\"",
        "\"mem=2006M@2048M\"",
    ] {
        let found = read(&format!("{ONE} {value}"));
        assert_eq!(found.fault(), Some(Fault::Format), "{value}");
        assert_eq!(found.banks(), [bank(2006, 2048)], "{value}");
    }
    let found = read(&[ONE; 5].join(" "));
    assert_eq!(found.fault(), Some(Fault::TooMany));
    assert_eq!(found.banks().len(), 4);

    let mut damaged = tree(&[one]);
    damaged[0] = 0;
    assert_eq!(read_tree(&damaged).fault(), Some(Fault::Tree));
}

#[test]
fn every_variant_has_its_own_text() {
    for (fault, text) in [
        (Fault::Tree, "Unreadable device tree"),
        (Fault::NoArguments, "No bootargs"),
        (Fault::RepeatedArguments, "Repeated bootargs"),
        (Fault::Text, "Damaged bootargs"),
        (Fault::Cut, "Bootargs can be cut"),
        (Fault::NoBanks, "No mem= argument"),
        (Fault::Format, "Unknown mem= format"),
        (Fault::TooMany, "Too many mem= arguments"),
    ] {
        assert_eq!(report::describe(fault), text);
    }
    assert_eq!(
        [Match, Mismatch, Unknown].map(Verdict::text),
        ["Match", "Mismatch", "Cannot compare"]
    );
}

#[test]
fn only_two_exact_pairs_match() {
    let swapped = "mem=1024M@4096M mem=2006M@2048M";
    let repeated = "mem=2006M@2048M mem=2006M@2048M";
    let moved = "mem=2006M@2048M mem=1024M@3072M";
    let three = "mem=2006M@2048M mem=1024M@4096M mem=1M@5120M";
    let damaged = "mem=2006M@2048M mem=1024M";
    let table: &[(u32, &str, Verdict)] = &[
        (0x0000_0800, ONE, Match),
        (0x0000_0c00, TWO, Match),
        (0x0000_0800, TWO, Mismatch),
        (0x0000_0c00, ONE, Mismatch),
        (0x0000_0c00, swapped, Unknown),
        (0x0000_0c00, repeated, Unknown),
        (0x0000_0c00, moved, Unknown),
        (0x0000_0c00, three, Unknown),
        (0x0000_0800, damaged, Unknown),
        (0x0000_0800, "mem=2048M@2048M", Unknown),
        (0x0000_0800, "quiet", Unknown),
        (0xffff_ffff, TWO, Unknown),
        (0x0000_0000, ONE, Unknown),
        (0x0000_2000, ONE, Unknown),
        (0x0000_0400, ONE, Unknown),
        (0x8000_0800, ONE, Unknown),
        (0x8000_0c00, TWO, Unknown),
        (0x0000_4c00, TWO, Unknown),
        (0x4000_0800, ONE, Unknown),
    ];
    for &(word, line, expected) in table {
        assert_eq!(
            report::compare(Aperture(word), &read(line)),
            expected,
            "{word:#010x} {line}"
        );
    }
    assert!(!Aperture(u32::MAX).readable() && Aperture(0).readable());
}

#[test]
fn the_longest_report_fits_the_panel() {
    let widest = "mem=4294967295M@4294967295M";
    let mut pixels = vec![0; 1536 * 2048];
    for line in [[widest; 5].join(" ").as_str(), TWO, "quiet"] {
        for aperture in [None, Some(Aperture(u32::MAX)), Some(Aperture(0xc00))] {
            let mut page = Page::new(1536, 2048, report::SCALE, 1, &mut pixels);
            report::write(&mut page, &read(line), aperture);
            assert!(page.finish().is_some());
        }
    }
}

#[test]
fn draws_scaled_dots_inside_the_cell() {
    // A margin of one cell, one glyph cell. The scale doubles every dot.
    const SCALE: usize = 2;
    const DOT: NonZeroU8 = NonZeroU8::new(SCALE as u8).unwrap();
    const WIDTH: usize = 2 * 6 * SCALE;
    const HEIGHT: usize = 2 * 10 * SCALE;
    let draw = |text: &str| {
        let mut pixels = vec![0; WIDTH * HEIGHT];
        let mut page = Page::new(WIDTH as u16, HEIGHT as u16, DOT, 7, &mut pixels);
        page.text(text);
        let complete = page.finish().is_some();
        (complete, pixels)
    };
    let expect = |art: [&str; 7]| {
        let mut pixels = vec![0; WIDTH * HEIGHT];
        for y in 0..7 * SCALE {
            for (x, dot) in art[y / SCALE].bytes().enumerate() {
                if dot == b'#' {
                    let start = (10 * SCALE + y) * WIDTH + (6 + x) * SCALE;
                    pixels[start..start + SCALE].fill(7);
                }
            }
        }
        (true, pixels)
    };
    let four = [
        "...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#.",
    ];
    assert_eq!(draw("4"), expect(four));
    let unknown = [
        "#####", "#...#", "#...#", "#...#", "#...#", "#...#", "#####",
    ];
    assert_eq!(draw("\n"), expect(unknown));
    assert_eq!(draw("\u{7f}"), expect(unknown));

    // Nothing is cut or wrapped silently.
    let (complete, pixels) = draw("44");
    assert!(!complete);
    assert_eq!(pixels, expect(four).1);
    let mut pixels = vec![0; WIDTH * HEIGHT];
    let mut page = Page::new(WIDTH as u16, HEIGHT as u16, DOT, 7, &mut pixels);
    page.line().text("4");
    assert!(page.finish().is_none());
    // The surface must have exactly the declared size.
    let page = Page::new(WIDTH as u16, HEIGHT as u16, DOT, 7, &mut pixels[1..]);
    assert!(page.finish().is_none());
}
