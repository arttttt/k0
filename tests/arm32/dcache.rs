//! Data cache maintenance by address.
use crate::{
    barriers::Barriers,
    dcache::{self, LineMaintenance, SharedGranule},
    registers::CacheType,
    span::Span,
};
use Step::{CleanInvalidate, DataBarrier, InstructionBarrier};

/// Cortex-A15: 64-byte lines and a 64-byte write-back granule.
const A15: CacheType = CacheType(0x8444_c004);
const LINE: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    DataBarrier,
    InstructionBarrier,
    CleanInvalidate(u32),
}

struct Cpu {
    cache_type: CacheType,
    steps: Vec<Step>,
}

impl Barriers for Cpu {
    fn data_barrier(&mut self) {
        self.steps.push(DataBarrier);
    }
    fn instruction_barrier(&mut self) {
        self.steps.push(InstructionBarrier);
    }
}

impl LineMaintenance for Cpu {
    fn cache_type(&self) -> CacheType {
        self.cache_type
    }
    fn clean_invalidate_line(&mut self, address: u32) {
        self.steps.push(CleanInvalidate(address));
    }
}

fn cpu(cache_type: CacheType) -> Cpu {
    Cpu {
        cache_type,
        steps: Vec::new(),
    }
}

fn span(start: u32, bytes: u32) -> Span {
    Span::new(start, bytes).unwrap()
}

#[test]
fn a_range_covers_every_line_it_touches_once() {
    const TOP: u32 = 0xffff_ffc0;
    for (start, bytes, lines) in [
        (0x8000_0000, 1, &[0x8000_0000][..]),
        (0x8000_0000, LINE, &[0x8000_0000]),
        (0x8000_003f, 1, &[0x8000_0000]),
        (0x8000_003f, 2, &[0x8000_0000, 0x8000_0040]),
        (0x8000_0040, LINE + 1, &[0x8000_0040, 0x8000_0080]),
        (0, 1, &[0]),
        // The end of these ranges does not fit in 32 bits.
        (u32::MAX, 1, &[TOP]),
        (TOP - 1, LINE + 1, &[TOP - LINE, TOP]),
    ] {
        let mut cpu = cpu(A15);
        dcache::clean_invalidate(&mut cpu, span(start, bytes));
        let mut expected = vec![DataBarrier];
        expected.extend(lines.iter().map(|&line| CleanInvalidate(line)));
        expected.push(DataBarrier);
        assert_eq!(cpu.steps, expected, "{start:#x} + {bytes:#x}");
    }
}

#[test]
fn empty_and_wrapping_ranges_do_not_exist() {
    assert!(Span::new(0x8000_0000, 0).is_none());
    assert!(Span::new(u32::MAX, 2).is_none());
    assert!(Span::new(0x8000_0001, u32::MAX).is_none());
    assert!(Span::new(0, u32::MAX).is_some());
}

#[test]
fn a_device_buffer_must_own_its_granules() {
    // The same line with a granule of 128 bytes, then with an unknown one.
    const WIDE: CacheType = CacheType(0x8544_c004);
    const UNKNOWN: CacheType = CacheType(0x8044_c004);
    for (cache_type, granule) in [(A15, 64), (WIDE, 128), (UNKNOWN, 2048)] {
        let start = 0x8000_0000 + granule;
        for (start, bytes) in [
            (start + 1, granule - 1),
            (start, granule - 1),
            (start, granule + 1),
            (start - granule / 2, granule),
        ] {
            let mut cpu = cpu(cache_type);
            let refused = dcache::give_to_device(&mut cpu, span(start, bytes));
            assert_eq!(refused.err(), Some(SharedGranule));
            assert!(cpu.steps.is_empty());
        }
        // The same lines leave the caches before and after the transfer.
        let mut expected = vec![DataBarrier];
        expected.extend(
            (start..start + granule)
                .step_by(LINE as usize)
                .map(CleanInvalidate),
        );
        expected.push(DataBarrier);
        let mut cpu = cpu(cache_type);
        let Ok(buffer) = dcache::give_to_device(&mut cpu, span(start, granule)) else {
            panic!("the buffer fills its granules");
        };
        assert_eq!(cpu.steps, expected);
        cpu.steps.clear();
        dcache::take_from_device(&mut cpu, buffer);
        assert_eq!(cpu.steps, expected);
    }
}
