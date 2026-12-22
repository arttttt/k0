//! Translation tables read back by an independent short-descriptor walk.
use crate::{
    registers::{Sctlr, Ttbcr},
    span::Span,
    translation::{
        Error,
        Memory::{self, Code, Data, Registers, Uncached},
        Region, TABLES_ALIGNMENT, admit, build, table_words,
    },
};

/// Where the tables claim to be. The host buffer has another address.
const TABLES: u32 = 0x9000_0000;
const FIRST: usize = 4096;
const SECOND: usize = 256;
const MIB: u32 = 1 << 20;
const PAGE: u32 = 4096;

fn region(start: u32, bytes: u32, memory: Memory) -> Region {
    Region {
        span: Span::new(start, bytes).unwrap(),
        memory,
    }
}

/// Tables with stale contents, as left by an earlier owner of the memory.
fn words(seconds: usize) -> Vec<u32> {
    vec![u32::MAX; FIRST + seconds * SECOND]
}

#[derive(Debug, PartialEq, Eq)]
struct Attributes {
    /// TEX, C and B from bit 4 down.
    memory_type: u32,
    execute_never: bool,
    /// AP[2:0].
    access: u32,
}

/// Translate as ARM DDI 0406C.d, B3.5.1 describes. Check that all other
/// attribute fields are zero.
fn walk(words: &[u32], base: u32, address: u32) -> Option<(u32, Attributes)> {
    let entry = words[(address >> 20) as usize];
    match entry & 3 {
        0 => None,
        1 => {
            assert_eq!(entry & 0x3fc, 0, "domain, NS and PXN");
            let table = ((entry & !0x3ff) - base) as usize / 4;
            assert!(table >= FIRST);
            let page = words[table + ((address >> 12) & 0xff) as usize];
            if page & 3 == 0 {
                return None;
            }
            assert_eq!(page & 2, 2, "large page");
            assert_eq!(page & 0xc00, 0, "nG and S");
            let attributes = Attributes {
                memory_type: (((page >> 6) & 7) << 2) | ((page >> 2) & 3),
                execute_never: page & 1 != 0,
                access: (((page >> 9) & 1) << 2) | ((page >> 4) & 3),
            };
            Some(((page & !0xfff) | (address & 0xfff), attributes))
        }
        2 => {
            assert_eq!(entry & 0xf_01e0, 0, "NS, supersection, nG, S and domain");
            let attributes = Attributes {
                memory_type: (((entry >> 12) & 7) << 2) | ((entry >> 2) & 3),
                execute_never: entry & 0x10 != 0,
                access: (((entry >> 15) & 1) << 2) | ((entry >> 10) & 3),
            };
            Some(((entry & !0xf_ffff) | (address & 0xf_ffff), attributes))
        }
        _ => panic!("PXN descriptor {entry:#x}"),
    }
}

fn expected(memory: Memory) -> Attributes {
    // Table B3-10 for SCTLR.TRE clear: TEX in bits 4 to 2, then C and B.
    let (memory_type, execute_never) = match memory {
        Code => (0b00111, false),
        Data => (0b00111, true),
        Uncached => (0b00100, true),
        Registers => (0b00000, true),
    };
    Attributes {
        memory_type,
        execute_never,
        access: 0b001,
    }
}

#[test]
fn every_region_is_an_identity_map_and_its_neighbours_fault() {
    const TOP: u32 = 0xfff0_0000;
    // Whole sections, single pages, a range with both and the last byte.
    let regions = [
        region(0x8000_0000, 2 * MIB, Code),
        region(0x8030_0000, PAGE, Data),
        region(0x8030_2000, PAGE, Uncached),
        region(0x804f_f000, MIB + 2 * PAGE, Data),
        region(0x7000_0000, PAGE, Registers),
        region(TOP, MIB, Registers),
    ];
    // Sections 0x803, 0x804, 0x806 and 0x700 are mapped in part.
    let mut words = words(4);
    build(&mut words, TABLES, &regions).unwrap();
    for Region { span, memory } in regions {
        for page in span.blocks(PAGE) {
            for address in [page, page + (PAGE - 1)] {
                assert_eq!(
                    walk(&words, TABLES, address),
                    Some((address, expected(memory))),
                    "{address:#x}"
                );
            }
        }
    }
    let mapped = |page| {
        regions
            .iter()
            .any(|region: &Region| region.span.contains(page))
    };
    for page in (0..=u32::MAX).step_by(PAGE as usize) {
        assert_eq!(
            walk(&words, TABLES, page).is_some(),
            mapped(page),
            "{page:#x}"
        );
    }
}

#[test]
fn contradictions_are_found_before_activation() {
    let base = 0x8000_0000;
    let page = region(base, PAGE, Data);
    let section = region(base, MIB, Data);
    for (regions, error) in [
        // Equal attributes do not excuse an overlap.
        (vec![page, page], Error::Overlap),
        (vec![section, section], Error::Overlap),
        (vec![section, page], Error::Overlap),
        (vec![page, section], Error::Overlap),
        (vec![region(TABLES, PAGE, Data)], Error::Overlap),
        (vec![region(TABLES - MIB, 2 * MIB, Data)], Error::Overlap),
        (vec![region(base + 4, PAGE, Data)], Error::Unaligned),
        (vec![region(base, PAGE - 1, Data)], Error::Unaligned),
        // One spare table serves one partly mapped section.
        (vec![page, region(base + MIB, PAGE, Data)], Error::Tables),
    ] {
        assert_eq!(build(&mut words(1), TABLES, &regions), Err(error));
    }
}

#[test]
fn table_memory_is_checked() {
    let page = [region(0x8000_0000, PAGE, Data)];
    let short = &mut words(0)[..FIRST - 1];
    assert_eq!(build(short, TABLES, &[]), Err(Error::Tables));
    // Misaligned, then aligned with the spare table beyond 4 GiB.
    for base in [TABLES + 0x2000, 0xffff_c000] {
        assert_eq!(build(&mut words(1), base, &page), Err(Error::Tables));
    }
    // The first level may end at the top, which leaves no second level.
    let top = 0xffff_c000;
    assert_eq!(build(&mut words(0), top, &[]), Ok(()));
    assert_eq!(build(&mut words(0), top, &page), Err(Error::Tables));
    // The last second level may end there too.
    let top = 0xffff_8000;
    let pages: Vec<_> = (0..17)
        .map(|index| region(0x8000_0000 + index * MIB, PAGE, Data))
        .collect();
    let mut full = words(16);
    assert_eq!(build(&mut full, top, &pages[..16]), Ok(()));
    assert!(walk(&full, top, 0x80f0_0000).is_some());
    assert_eq!(build(&mut full, top, &pages), Err(Error::Tables));
}

#[test]
fn the_running_program_must_stay_mapped() {
    let sctlr = Sctlr(0x10c5_007a);
    let (code, stack) = (0x8000_0100, 0x8010_0f00);
    for (code_memory, stack_memory, result) in [
        (Code, Data, Ok(())),
        (Code, Code, Ok(())),
        (Data, Data, Err(Error::Unmapped)),
        (Code, Uncached, Err(Error::Unmapped)),
        (Code, Registers, Err(Error::Unmapped)),
    ] {
        let regions = [
            region(0x8000_0000, MIB, code_memory),
            region(0x8010_0000, PAGE, stack_memory),
        ];
        assert_eq!(admit(sctlr, Ttbcr(0), &regions, code, stack), result);
    }
    let only_code = [region(0x8000_0000, MIB, Code)];
    assert_eq!(
        admit(sctlr, Ttbcr(0), &only_code, code, stack),
        Err(Error::Unmapped)
    );
    assert_eq!(
        admit(sctlr, Ttbcr(0), &only_code, stack, code),
        Err(Error::Unmapped)
    );
}

#[test]
fn an_unsupported_state_is_refused() {
    let regions = [region(0x8000_0000, MIB, Code)];
    let address = 0x8000_0000;
    let state = |sctlr, ttbcr| admit(Sctlr(sctlr), Ttbcr(ttbcr), &regions, address, address);
    // Other TTBCR fields are replaced, so their values do not matter.
    assert_eq!(state(0x10c5_007a, 0x37), Ok(()));
    assert_eq!(state(0x10c5_007a, 1 << 31), Err(Error::State));
    assert_eq!(state(0x10c5_007b, 0), Err(Error::State));
}

#[test]
fn a_failed_activation_reports_what_is_left() {
    let inherited = Sctlr(0x10c5_007a);
    let remap_lost = Sctlr(0x00c5_007a);
    for (left, error) in [
        (inherited, Error::NotEnabled),
        (remap_lost, Error::NotRestored),
    ] {
        assert_eq!(Error::after_failure(left, inherited), error);
    }
}

#[test]
fn the_advertised_size_fits_the_worst_map() {
    // Two regions that each cover two sections only in part.
    let regions = [
        region(MIB - PAGE, 2 * PAGE, Code),
        region(5 * MIB - PAGE, 2 * PAGE, Data),
    ];
    assert!(TABLES.is_multiple_of(TABLES_ALIGNMENT));
    let mut words = vec![u32::MAX; table_words(regions.len())];
    assert_eq!(build(&mut words, TABLES, &regions), Ok(()));
    let short = table_words(regions.len()) - SECOND;
    assert_eq!(
        build(&mut words[..short], TABLES, &regions),
        Err(Error::Tables)
    );
}

#[test]
fn a_widened_range_covers_every_touched_page() {
    let input = Span::new(3 * PAGE + 1, PAGE).unwrap();
    let pages = input.widened(PAGE);
    assert!(pages.fills(PAGE) && pages.covers(input) && !input.covers(pages));
    assert!(pages.contains(3 * PAGE) && pages.contains(5 * PAGE - 1));
    assert!(!pages.contains(3 * PAGE - 1) && !pages.contains(5 * PAGE));
    // The last page of the address space does not wrap.
    let top = Span::new(u32::MAX, 1).unwrap().widened(PAGE);
    assert!(top.fills(PAGE) && top.contains(u32::MAX - (PAGE - 1)));
}
