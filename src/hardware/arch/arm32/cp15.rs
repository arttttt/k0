//! Privileged CP15 operations of the executing ARMv7-A CPU.
use super::{
    barriers::Barriers,
    cortex_a15::{self, Actlr, Admission, Midr, Nsacr},
    dcache::{self, DeviceBuffer, LineMaintenance, SharedGranule},
    icache::{self, Invalidate, Restoration, Switch},
    registers::{CacheState, CacheType, Cpsr, Sctlr},
    span::Span,
    transition::{self, Inherited},
    translation::{self, Region},
};
use core::arch::asm;

/// Read SCTLR. The entry code already did so before using RAM.
pub fn system_control() -> Sctlr {
    let value: u32;
    // SAFETY: the firmware runs only in privileged modes. The read has no
    // side effects.
    unsafe {
        asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) value,
            options(nomem, nostack, preserves_flags));
    }
    Sctlr(value)
}

/// Registers of the executing Cortex-A15.
#[derive(Clone, Copy)]
pub struct Processor {
    pub midr: Midr,
    pub actlr: Actlr,
    pub nsacr: Nsacr,
    pub l2ctlr: u32,
}

/// Identify the CPU without writing a register.
///
/// The mode check needs no privilege and precedes any CP15 access. The other
/// registers are read only on the processor that defines them. Its PL1 modes
/// may read all three in either security state.
pub fn processor() -> Option<Processor> {
    let cpsr: u32;
    // SAFETY: reading the mode has no side effects at any privilege.
    unsafe {
        asm!("mrs {}, cpsr", out(reg) cpsr, options(nomem, nostack, preserves_flags));
    }
    if !Cpsr(cpsr).is_supervisor() {
        return None;
    }
    let midr: u32;
    // SAFETY: the mode is PL1. The read has no side effects.
    unsafe {
        asm!("mrc p15, 0, {}, c0, c0, 0", out(reg) midr,
            options(nomem, nostack, preserves_flags));
    }
    let midr = Midr(midr);
    if !midr.is_cortex_a15() {
        return None;
    }
    let (actlr, nsacr, l2ctlr): (u32, u32, u32);
    // SAFETY: this part has the registers. The reads have no side effects.
    unsafe {
        asm!(
            "mrc p15, 0, {actlr}, c1, c0, 1",
            "mrc p15, 0, {nsacr}, c1, c1, 2",
            "mrc p15, 1, {l2ctlr}, c9, c0, 2",
            actlr = out(reg) actlr,
            nsacr = out(reg) nsacr,
            l2ctlr = out(reg) l2ctlr,
            options(nomem, nostack, preserves_flags)
        );
    }
    Some(Processor {
        midr,
        actlr: Actlr(actlr),
        nsacr: Nsacr(nsacr),
        l2ctlr,
    })
}

impl Processor {
    fn admission(&self) -> Admission {
        cortex_a15::admit(self.midr, self.actlr, self.nsacr, system_control())
    }

    /// Whether [`Cpu::take`] would find all conditions met, without a write.
    pub fn permits_caches(&self) -> bool {
        self.admission() != Admission::Refused
    }

    /// Whether the inherited registers allow [`Cpu::with_data_cache`].
    pub fn permits_translation(&self) -> bool {
        // SAFETY: this value exists only if the CPU is in a PL1 mode.
        let inherited = unsafe { Inherited::read() };
        translation::permits(inherited.sctlr, inherited.ttbcr)
    }
}

/// Exclusive control of this CPU's cache state. It cannot be copied.
pub struct Cpu(());

impl Cpu {
    /// Refuse an unknown processor or mode, or a state in which cache
    /// maintenance is forbidden. A refusal writes no register.
    ///
    /// If only ACTLR.SMP is missing, set it once and for all. It stays set
    /// after this value is dropped, because only a power-down sequence may
    /// clear it. Linux sets it as well.
    ///
    /// # Safety
    /// Until the value is dropped:
    /// - The caller is the only owner of this CPU's cache controls.
    ///   Interrupts are masked, no other CPU runs this code and no
    ///   hypervisor traps these registers.
    /// - While the instruction cache is on, no line of a unified cache
    ///   differs from memory for any executed instruction, including those of
    ///   this image. Instruction cache invalidation does not reach such a
    ///   line. Clean lines meet this condition after
    ///   [`Self::clean_invalidate_all`], and code stored with the data cache
    ///   on after [`Self::publish_code`].
    /// - Over other bytes, such as the stack, a modified line may only be
    ///   newer than memory, as left by this CPU's own stores with the data
    ///   cache on. An older one can overwrite live data at any eviction, and
    ///   every data cache operation forbids it.
    /// - Stored code is executed only under the conditions of
    ///   [`synchronize`](super::icache::synchronize).
    /// - With the MMU off, the 4 KiB blocks holding executed code and the
    ///   block after each of them tolerate speculative reads
    ///   (ARM DDI 0406C.d, B3.2.3). Refusing branch prediction in this state
    ///   keeps Cortex-A15 within that limit.
    pub unsafe fn take() -> Option<Self> {
        let cpu = processor()?;
        let ready = match cpu.admission() {
            Admission::Refused => false,
            Admission::Ready => true,
            Admission::NeedsSmp => {
                // SAFETY: this is an r3 with the MMU and caches off.
                unsafe { set_smp(cpu.actlr) }
            }
        };
        ready.then_some(Self(()))
    }

    /// See [`icache::with_enabled`].
    pub fn with_icache<O, F: FnOnce() -> O>(&mut self, run: F) -> Result<(O, Restoration), F> {
        icache::with_enabled(&mut InstructionCache(self), run)
    }

    /// See [`dcache::clean_invalidate`].
    ///
    /// # Safety
    /// Every line that overlaps the range has a valid identity mapping, or
    /// the MMU is off. None of these lines holds modified data older than
    /// memory. Such a line exists if the data cache was turned off without
    /// a clean and memory was then written directly.
    pub unsafe fn clean_invalidate(&mut self, span: Span) {
        dcache::clean_invalidate(&mut Lines(self), span);
    }

    /// See [`dcache::give_to_device`].
    ///
    /// # Safety
    /// The contract of [`Self::clean_invalidate`] applies. The device starts
    /// after this call. This CPU does not access the buffer until
    /// [`Self::take_from_device`] returns.
    pub unsafe fn give_to_device(&mut self, span: Span) -> Result<DeviceBuffer, SharedGranule> {
        dcache::give_to_device(&mut Lines(self), span)
    }

    /// See [`dcache::take_from_device`].
    ///
    /// # Safety
    /// The contract of [`Self::clean_invalidate`] applies. The device has
    /// finished and its writes have reached memory.
    pub unsafe fn take_from_device(&mut self, buffer: DeviceBuffer) {
        dcache::take_from_device(&mut Lines(self), buffer);
    }

    /// Make stored code visible to instruction fetches, with the data cache
    /// on or off. Cleaning covers stores held in the data cache. Invalidation
    /// covers lines of a unified cache that bypassing stores left behind.
    ///
    /// # Safety
    /// The contract of [`Self::clean_invalidate`] applies.
    pub unsafe fn publish_code(&mut self, span: Span) {
        dcache::clean_invalidate(&mut Lines(self), span);
        icache::synchronize(self);
    }

    /// Write back and drop every line of the data and unified caches up to
    /// the level of coherency.
    ///
    /// There is no separate invalidation. Cortex-A15 executes DCISW as DCCISW
    /// (ARM-EPM-028090, erratum 794724), so stale modified lines cannot be
    /// discarded. Hardware clears L1 at processor reset, and L2 unless the
    /// L2RSTDISABLE input keeps it (Cortex-A15 TRM, ARM DDI 0438I, 2.3).
    ///
    /// # Safety
    /// No line holds modified data older than memory. This function cannot
    /// repair such a state, because its own caller has already stored to the
    /// stack. No other CPU has cacheable memory enabled, since set/way
    /// operations are not coherent with its accesses. While the data cache is
    /// on, lines may be filled again behind the walk, so the caches are not
    /// known to be empty afterwards.
    pub unsafe fn clean_invalidate_all(&mut self) {
        // SAFETY: the caller accepts the same contract.
        unsafe { transition::clean_invalidate_all() }
    }

    /// Run with the MMU and data cache on, then turn both off and restore
    /// the inherited translation state.
    ///
    /// `tables` is private memory outside all regions, so `run` cannot reach
    /// it. After an error `run` is returned unused. Except for
    /// [`NotRestored`](translation::Error::NotRestored), SCTLR is then as
    /// inherited. The restoration next to a result also describes SCTLR.
    ///
    /// The borrow of `tables` ends only with the MMU confirmed off. If SCTLR
    /// does not confirm that, this function never returns. The CPU then waits
    /// inside the transition without touching memory.
    ///
    /// # Safety
    /// - The contract of [`Self::clean_invalidate_all`] applies on entry.
    /// - Memory is at the same physical address as without the MMU.
    /// - The regions describe their memory truthfully. They include the
    ///   program with its constants, the whole stack and everything else that
    ///   `run` accesses. Only the current code and stack addresses are
    ///   checked. Memory with side effects or an unknown owner is not
    ///   described as cacheable.
    /// - A device accesses write-back memory only under the contracts of
    ///   [`Self::clean_invalidate`] and [`Self::give_to_device`].
    /// - For uncached memory, a DSB separates stores to a buffer from the
    ///   register write that starts the device, and the register read that
    ///   confirms completion from loads of the result. Without the MMU these
    ///   accesses were ordered, but normal memory is not.
    /// - L2CTLR has the RAM latency that the SoC needs. If the caches have
    ///   ECC, it is enabled there (Cortex-A15 TRM, 7.2.3). This code neither
    ///   checks nor changes the register.
    /// - `run` does not start another program. Exceptions stay masked. A
    ///   fault has no handler.
    /// - After an unconfirmed restoration the caller does not start another
    ///   program either.
    pub unsafe fn with_data_cache<O, F: FnOnce(&mut Self) -> O>(
        &mut self,
        tables: &mut [u32],
        regions: &[Region],
        run: F,
    ) -> Result<(O, Restoration), (translation::Error, F)> {
        // SAFETY: take admits only PL1 modes governed by SCTLR.
        let inherited = unsafe { Inherited::read() };
        let (code, stack): (u32, u32);
        // SAFETY: the block only copies two core registers.
        unsafe {
            asm!("mov {}, pc", "mov {}, sp", out(reg) code, out(reg) stack,
                options(nomem, nostack, preserves_flags));
        }
        let base = tables.as_ptr().addr() as u32;
        let ready = translation::admit(inherited.sctlr, inherited.ttbcr, regions, code, stack)
            .and_then(|()| translation::build(tables, base, regions));
        if let Err(error) = ready {
            return Err((error, run));
        }
        // SAFETY: the state is admitted, the map is complete and `tables`
        // stays borrowed until the MMU is off.
        unsafe { transition::enable(&inherited, tables.as_ptr()) };
        if !system_control().active() {
            // SAFETY: this accepts any mix of the two enables and returns
            // only with both off.
            unsafe { transition::disable(&inherited) };
            let error = translation::Error::after_failure(system_control(), inherited.sctlr);
            return Err((error, run));
        }
        let result = run(self);
        // SAFETY: `run` could not replace the map or its registers.
        unsafe { transition::disable(&inherited) };
        let restored = system_control() == inherited.sctlr;
        Ok((result, Restoration::new(restored)))
    }
}

/// Set ACTLR.SMP and report whether the register shows exactly that change.
///
/// # Safety
/// The CPU is a Cortex-A15 r3 in a PL1 mode with the MMU and all
/// caches off.
unsafe fn set_smp(inherited: Actlr) -> bool {
    let wanted = inherited.with_smp();
    let left: u32;
    // SAFETY: every other field is written with its present value. The bit
    // only lets this CPU take part in coherency.
    unsafe {
        asm!(
            "dsb sy",
            "mcr p15, 0, {wanted}, c1, c0, 1",
            "isb sy",
            "dsb sy",
            "mrc p15, 0, {left}, c1, c0, 1",
            wanted = in(reg) wanted.0,
            left = out(reg) left,
            options(nostack, preserves_flags)
        );
    }
    Actlr(left) == wanted
}

/// Access to maintenance by address. Only the unsafe methods above create it,
/// so safe code cannot reach an arbitrary address through [`Cpu`].
struct Lines<'a>(&'a mut Cpu);

impl Barriers for Lines<'_> {
    fn data_barrier(&mut self) {
        self.0.data_barrier();
    }

    fn instruction_barrier(&mut self) {
        self.0.instruction_barrier();
    }
}

impl LineMaintenance for Lines<'_> {
    fn cache_type(&self) -> CacheType {
        let value: u32;
        // SAFETY: take admits only PL1 modes. The read has no side effects.
        unsafe {
            asm!("mrc p15, 0, {}, c0, c0, 1", out(reg) value,
                options(nomem, nostack, preserves_flags));
        }
        CacheType(value)
    }

    fn clean_invalidate_line(&mut self, address: u32) {
        // SAFETY: DCCIMVAC keeps the value of memory as this CPU sees it.
        // Whoever created this value has accepted the contract of the range.
        unsafe {
            asm!("mcr p15, 0, {}, c7, c14, 1", in(reg) address, options(nostack, preserves_flags));
        }
    }
}

impl Barriers for Cpu {
    fn data_barrier(&mut self) {
        // SAFETY: a barrier only orders accesses already made by this CPU.
        unsafe {
            asm!("dsb sy", options(nostack, preserves_flags));
        }
    }

    fn instruction_barrier(&mut self) {
        // SAFETY: ISB refetches the following instructions.
        unsafe {
            asm!("isb sy", options(nostack, preserves_flags));
        }
    }
}

impl Invalidate for Cpu {
    fn invalidate_all(&mut self) {
        // SAFETY: ICIALLU discards copies of instructions and never writes
        // memory. The architecture ignores the register operand.
        unsafe {
            asm!("mcr p15, 0, {}, c7, c5, 0", in(reg) 0, options(nostack, preserves_flags));
        }
    }

    fn invalidate_branches(&mut self) {
        // SAFETY: BPIALL never writes memory or changes a result. The
        // architecture ignores the register operand.
        unsafe {
            asm!("mcr p15, 0, {}, c7, c5, 6", in(reg) 0, options(nostack, preserves_flags));
        }
    }
}

/// Access to SCTLR.I. Only [`Cpu::with_icache`] creates it, so safe code
/// cannot enable the cache without the invalidation that must come first.
struct InstructionCache<'a>(&'a mut Cpu);

impl Barriers for InstructionCache<'_> {
    fn data_barrier(&mut self) {
        self.0.data_barrier();
    }

    fn instruction_barrier(&mut self) {
        self.0.instruction_barrier();
    }
}

impl Invalidate for InstructionCache<'_> {
    fn invalidate_all(&mut self) {
        self.0.invalidate_all();
    }

    fn invalidate_branches(&mut self) {
        self.0.invalidate_branches();
    }
}

impl Switch for InstructionCache<'_> {
    fn state(&self) -> CacheState {
        system_control().icache()
    }

    fn set_state(&mut self, state: CacheState) {
        let Sctlr(value) = system_control().with_icache(state);
        // SAFETY: only SCTLR.I differs from the live value. Translation and
        // the attributes of data accesses are unchanged. with_enabled has
        // invalidated the instruction cache. The contract of take covers
        // what fetches may now find in a unified cache.
        unsafe {
            asm!("mcr p15, 0, {}, c1, c0, 0", in(reg) value, options(nostack, preserves_flags));
        }
    }
}
