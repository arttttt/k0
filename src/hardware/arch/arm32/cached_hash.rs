//! Hash staged sections with the CPU caches on.
//!
//! Only this fixed operation runs with a cache enabled. It accepts no
//! caller code, so device access, timers and errors stay outside.
#[cfg(feature = "app-profile")]
use super::{
    cp15::system_control,
    registers::{CacheState, Sctlr},
};
use super::{
    cp15::{self, Cpu},
    icache::Restoration,
    qualified::QualifiedEntry,
};
#[cfg(feature = "dcache")]
use super::{
    span::Span,
    translation::{self, Memory, Region},
};
use crate::hardware::{EntryMemory, soc::SoleCpu};
use k0::loader::release::hash::{Done, HashEngine, Portable, Step};

/// The storage deadline is checked between scopes. Even at the 0.9 MB/s
/// measured on Mocha without caches, one scope takes 0.6 s of the 2 s that
/// the session keeps for its cleanup. A larger scope would save only cache
/// walks.
const SCOPE_BYTES: usize = 512 * 1024;

/// Falls back to [`Portable`] for good once a condition is not met.
pub struct CachedHash<'a> {
    cpu: Option<Cpu>,
    #[cfg(feature = "dcache")]
    map: Option<Map<'a>>,
    #[cfg(not(feature = "dcache"))]
    _ram: core::marker::PhantomData<&'a ()>,
    #[cfg(feature = "app-profile")]
    usage: Usage,
}

impl<'a> CachedHash<'a> {
    /// Check every condition, including room for the tables. Then write the
    /// first register, and take the table memory only if that succeeds. A
    /// refusal leaves staging unchanged. Without proof that this is the only
    /// running CPU, no register is even read.
    pub fn new(
        ram: &mut EntryMemory<'a>,
        sole: Option<SoleCpu>,
        expected: &QualifiedEntry,
    ) -> Self {
        let qualified = sole.is_some()
            && cp15::processor().is_some_and(|cpu| {
                expected.matches(cpu.midr, cpu.actlr, cpu.l2ctlr)
                    && cpu.permits_caches()
                    && (cfg!(not(feature = "dcache")) || cpu.permits_translation())
            });
        let take = || {
            // SAFETY: the entry masks interrupts and Firmware::new vouches
            // for the caches. `sole` excludes other CPUs. It is consumed here,
            // and an entry hands out only one, so there is no other owner.
            unsafe { Cpu::take() }
        };
        #[cfg(not(feature = "dcache"))]
        let (cpu, _) = (if qualified { take() } else { None }, ram);
        #[cfg(feature = "dcache")]
        let (cpu, map) = if qualified {
            Map::new(ram, take).unzip()
        } else {
            (None, None)
        };
        Self {
            #[cfg(feature = "app-profile")]
            usage: Usage {
                admitted: cpu.is_some(),
                ..Usage::default()
            },
            cpu,
            #[cfg(feature = "dcache")]
            map,
            #[cfg(not(feature = "dcache"))]
            _ram: core::marker::PhantomData,
        }
    }

    /// Run once with the caches on. `None` means that `run` did not run.
    #[cfg(not(feature = "dcache"))]
    fn scope(&mut self, _: &[u8], run: impl FnOnce()) -> Option<Restoration> {
        let cpu = self.cpu.as_mut()?;
        // SAFETY: `new` excludes other CPUs and Firmware::new excludes old
        // modified lines. The data cache stays off, so stores bypass L2. This
        // walk removes the lines that fetches could find once SCTLR.I is set.
        unsafe { cpu.clean_invalidate_all() };
        let result = cpu.with_icache(run);
        // SAFETY: as above. This walk removes the lines that `run` left in
        // L2, since later stores to the same memory would not update them.
        unsafe { cpu.clean_invalidate_all() };
        result.ok().map(|((), restoration)| restoration)
    }

    /// Run once with the caches on. `None` means that `run` did not run.
    #[cfg(feature = "dcache")]
    fn scope(&mut self, bytes: &[u8], run: impl FnOnce()) -> Option<Restoration> {
        let (cpu, map) = (self.cpu.as_mut()?, self.map.as_mut()?);
        let regions = map.regions(bytes)?;
        // The transitions walk all levels before and after this closure.
        let hash = |cpu: &mut Cpu| cpu.with_icache(run).is_ok();
        // SAFETY: Firmware::new excludes old modified lines and writes by the
        // AVP or DMA to the image and staging. k0 itself starts no DMA into
        // them, and `run` accesses no device. The regions hold this image with
        // its stack and the input, both ordinary RAM of this entry. `run` is
        // the closure of `absorb`. It uses the step, which is on the stack,
        // and the bytes of that step. QualifiedEntry has checked L2CTLR.
        match unsafe { cpu.with_data_cache(map.tables, &regions, hash) } {
            // The outer restoration compares all of SCTLR, including I.
            Ok((true, restoration)) => Some(restoration),
            Ok((false, _)) | Err(_) => None,
        }
    }
}

impl HashEngine for CachedHash<'_> {
    fn absorb(&mut self, step: Step<'_>) -> Done {
        if self.cpu.is_none() {
            return Portable.absorb(step);
        }
        let step = step.limited(SCOPE_BYTES);
        let bytes = step.bytes();
        // Both live on this stack, which every map contains.
        let (mut waiting, mut done) = (Some(step), None);
        #[cfg(feature = "app-profile")]
        let mut control = None;
        let restoration = self.scope(bytes, || {
            #[cfg(feature = "app-profile")]
            {
                control = Some(system_control());
            }
            done = waiting.take().map(Step::run);
        });
        // Never use the caches again after a failure. If SCTLR was left
        // changed, board_main sees it and does not start any Linux. The card
        // is still closed first. A CPU that keeps M or C never gets here.
        if restoration != Some(Restoration::Confirmed) {
            self.cpu = None;
        }
        #[cfg(feature = "app-profile")]
        if let Some(control) = control {
            self.usage.add(control);
        }
        match (done, waiting) {
            (Some(done), _) => done,
            (None, Some(step)) => Portable.absorb(step),
            (None, None) => unreachable!(),
        }
    }
}

/// Evidence that sections were really hashed with the caches on.
#[cfg(feature = "app-profile")]
#[derive(Clone, Copy, Default)]
pub struct Usage {
    /// All conditions were met. ACTLR.SMP is set from here on.
    pub admitted: bool,
    /// No scope failed.
    pub usable: bool,
    pub scopes: u16,
    /// What SCTLR showed in every scope.
    pub mmu: bool,
    pub dcache: bool,
    pub icache: bool,
}

#[cfg(feature = "app-profile")]
impl Usage {
    fn add(&mut self, control: Sctlr) {
        let first = self.scopes == 0;
        self.mmu = (first || self.mmu) && control.mmu();
        self.dcache = (first || self.dcache) && control.0 & Sctlr::DCACHE != 0;
        self.icache = (first || self.icache) && control.icache() == CacheState::Enabled;
        self.scopes = self.scopes.saturating_add(1);
    }
}

#[cfg(feature = "app-profile")]
impl CachedHash<'_> {
    pub fn usage(&self) -> Usage {
        Usage {
            usable: self.cpu.is_some(),
            ..self.usage
        }
    }
}

/// The image and one input.
#[cfg(feature = "dcache")]
const REGIONS: usize = 2;

/// RAM that may be mapped, and private memory for the tables.
#[cfg(feature = "dcache")]
struct Map<'a> {
    image: Span,
    staging: Span,
    tables: &'a mut [u32],
}

#[cfg(feature = "dcache")]
impl<'a> Map<'a> {
    const PAGE: u32 = 4096;

    /// Take the CPU after all checks, and the table memory after the CPU.
    fn new(ram: &mut EntryMemory<'a>, take: impl FnOnce() -> Option<Cpu>) -> Option<(Cpu, Self)> {
        let span = |range: core::ops::Range<u32>| {
            Span::new(range.start, range.end.checked_sub(range.start)?)
        };
        // The last page of the stack may also hold the start of the embedded
        // kernel. Refuse a page that reaches outside the loaded image.
        let image = span(ram.program())?.widened(Self::PAGE);
        if !span(ram.image())?.covers(image) {
            return None;
        }
        let tables = ram.tail(
            translation::table_words(REGIONS),
            translation::TABLES_ALIGNMENT,
        )?;
        // No input can overlap the tables. An empty rest leaves no room for
        // any input and is a refusal too.
        let staging = span(tables.remaining())?;
        let cpu = take()?;
        let map = Self {
            image,
            staging,
            tables: tables.take_zeroed(),
        };
        Some((cpu, map))
    }

    /// Map this input alone, in whole pages of the staging grant.
    fn regions(&self, bytes: &[u8]) -> Option<[Region; REGIONS]> {
        let start = u32::try_from(bytes.as_ptr().addr()).ok()?;
        let input = Span::new(start, u32::try_from(bytes.len()).ok()?)?.widened(Self::PAGE);
        self.staging.covers(input).then_some([
            Region {
                span: self.image,
                memory: Memory::Code,
            },
            Region {
                span: input,
                memory: Memory::Data,
            },
        ])
    }
}
