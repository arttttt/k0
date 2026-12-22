//! Identity translation tables in the ARMv7-A short-descriptor format.
//! The layout follows ARM DDI 0406C.d, B3.5.1, with the attributes of B3.8.2
//! for SCTLR.TRE clear. An address outside every region causes a fault.
use super::{
    registers::{Sctlr, Ttbcr},
    span::Span,
};

const SECTION: u32 = 1 << 20;
const PAGE: u32 = 1 << 12;
/// The first level has one word for each section of the address space.
const FIRST_LEVEL_WORDS: usize = 4096;
/// Size and alignment of the first level.
const FIRST_LEVEL_BYTES: u32 = 1 << 14;
/// A second level has one word for each page of a section.
const SECOND_LEVEL_WORDS: usize = 256;
/// Size and alignment of a second level.
const SECOND_LEVEL_BYTES: u32 = 1 << 10;

/// Alignment of the memory for [`build`].
pub const TABLES_ALIGNMENT: u32 = FIRST_LEVEL_BYTES;

/// Words that are enough for any map of this many regions. Each region covers
/// at most two sections only in part.
pub const fn table_words(regions: usize) -> usize {
    FIRST_LEVEL_WORDS + 2 * regions * SECOND_LEVEL_WORDS
}

const FAULT: u32 = 0;
const TABLE: u32 = 0b01;
const SECTION_OR_PAGE: u32 = 0b10;
const TYPE_MASK: u32 = 0b11;

/// Memory type and permissions of a region. Unprivileged code has no access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    /// Write-back memory that may be executed. It is writable, because the
    /// firmware image contains its stack.
    Code,
    /// Write-back memory without execution.
    Data,
    /// Normal memory shared with a device that does not observe the caches.
    /// Its accesses are not ordered with device registers without a DSB.
    Uncached,
    /// Strongly-ordered registers. Speculative fetches are prohibited.
    Registers,
}

impl Memory {
    const BUFFERABLE: u32 = 1 << 2;
    const CACHEABLE: u32 = 1 << 3;
    /// TEX\[0\], with B and C selects write-back write-allocate and alone
    /// selects normal non-cacheable memory.
    const NORMAL: u32 = 1;
    /// AP\[2:0\] for privileged reads and writes. With SCTLR.AFE set, bit 0
    /// is the access flag and the permissions stay the same.
    const PRIVILEGED: u32 = 1;

    fn type_extension(self) -> u32 {
        match self {
            Self::Code | Self::Data | Self::Uncached => Self::NORMAL,
            Self::Registers => 0,
        }
    }

    fn cache_bits(self) -> u32 {
        match self {
            Self::Code | Self::Data => Self::CACHEABLE | Self::BUFFERABLE,
            Self::Uncached | Self::Registers => 0,
        }
    }

    fn execute_never(self) -> u32 {
        u32::from(self != Self::Code)
    }

    /// Both formats use domain 0 and describe non-shareable, global memory.
    fn section(self, address: u32) -> u32 {
        address
            | (self.type_extension() << 12)
            | (Self::PRIVILEGED << 10)
            | (self.execute_never() << 4)
            | self.cache_bits()
            | SECTION_OR_PAGE
    }

    fn page(self, address: u32) -> u32 {
        address
            | (self.type_extension() << 6)
            | (Self::PRIVILEGED << 4)
            | self.cache_bits()
            | SECTION_OR_PAGE
            | self.execute_never()
    }
}

#[derive(Clone, Copy)]
pub struct Region {
    pub span: Span,
    pub memory: Memory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The MMU or data cache is on, or an inherited option is not supported.
    State,
    /// The running code or its stack is not in write-back memory.
    Unmapped,
    /// A region does not consist of whole 4 KiB pages.
    Unaligned,
    /// Two regions overlap, or one includes the tables.
    Overlap,
    /// The table memory is misaligned or too small.
    Tables,
    /// The MMU and data cache did not turn on. SCTLR is as inherited.
    NotEnabled,
    /// They did not turn on. Both are off, but SCTLR differs from its
    /// inherited value.
    NotRestored,
}

impl Error {
    /// Classify a failed activation after both enables are confirmed off.
    pub fn after_failure(left: Sctlr, inherited: Sctlr) -> Self {
        if left == inherited {
            Self::NotEnabled
        } else {
            Self::NotRestored
        }
    }
}

/// Whether the inherited registers allow a transition at all.
pub fn permits(sctlr: Sctlr, ttbcr: Ttbcr) -> bool {
    sctlr.permits_activation() && !ttbcr.long_descriptors()
}

/// Check everything that does not depend on the tables. `code` and `stack`
/// are single addresses in use during the transition. The caller guarantees
/// the full extent of both.
pub fn admit(
    sctlr: Sctlr,
    ttbcr: Ttbcr,
    regions: &[Region],
    code: u32,
    stack: u32,
) -> Result<(), Error> {
    if !permits(sctlr, ttbcr) {
        return Err(Error::State);
    }
    let memory = |address| {
        let region = regions.iter().find(|region| region.span.contains(address));
        region.map(|region| region.memory)
    };
    match (memory(code), memory(stack)) {
        (Some(Memory::Code), Some(Memory::Code | Memory::Data)) => Ok(()),
        _ => Err(Error::Unmapped),
    }
}

/// Fill `words`, located at the physical address `base`, with the map of all
/// regions. The first level takes 16 KiB. Each section that a region covers
/// only in part takes 1 KiB more.
///
/// After an error the contents must not be used for translation.
pub fn build(words: &mut [u32], base: u32, regions: &[Region]) -> Result<(), Error> {
    let memory = u32::try_from(size_of_val(words))
        .ok()
        .and_then(|bytes| Span::new(base, bytes))
        .filter(|_| base.is_multiple_of(FIRST_LEVEL_BYTES))
        .ok_or(Error::Tables)?;
    let (first, rest) = words
        .split_first_chunk_mut::<FIRST_LEVEL_WORDS>()
        .ok_or(Error::Tables)?;
    let (seconds, _) = rest.as_chunks_mut::<SECOND_LEVEL_WORDS>();
    let mut used = 0;
    first.fill(FAULT);
    for region in regions {
        if !region.span.fills(PAGE) {
            return Err(Error::Unaligned);
        }
        if region.span.overlaps(memory) {
            return Err(Error::Overlap);
        }
        for section in region.span.blocks(SECTION) {
            let entry = &mut first[(section / SECTION) as usize];
            let part = region.span.within(section, SECTION);
            if part.fills(SECTION) {
                claim(entry, region.memory.section(section))?;
                continue;
            }
            let index = match *entry & TYPE_MASK {
                FAULT => {
                    // Take the memory before its address is computed. The
                    // checked span then rules out an overflow.
                    seconds.get_mut(used).ok_or(Error::Tables)?.fill(FAULT);
                    let offset = FIRST_LEVEL_BYTES + used as u32 * SECOND_LEVEL_BYTES;
                    *entry = (base + offset) | TABLE;
                    used += 1;
                    used - 1
                }
                TABLE => {
                    let offset = (*entry & !TYPE_MASK) - base - FIRST_LEVEL_BYTES;
                    (offset / SECOND_LEVEL_BYTES) as usize
                }
                _ => return Err(Error::Overlap),
            };
            for page in part.blocks(PAGE) {
                claim(
                    &mut seconds[index][(page % SECTION / PAGE) as usize],
                    region.memory.page(page),
                )?;
            }
        }
    }
    Ok(())
}

fn claim(entry: &mut u32, value: u32) -> Result<(), Error> {
    if *entry != FAULT {
        return Err(Error::Overlap);
    }
    *entry = value;
    Ok(())
}
