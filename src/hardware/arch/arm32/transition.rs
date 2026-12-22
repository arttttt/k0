//! Transitions during which this CPU must not access data memory.
//!
//! Each function is one assembly block that uses registers alone. A compiler
//! may store registers to the stack only before and after the block.
use super::registers::{Sctlr, Ttbcr};
use core::arch::asm;

/// Domain 0 as a client, so permissions and XN are checked. The other
/// domains have no access.
const DOMAIN_0_CLIENT: u32 = 0b01;

/// Clean and invalidate every data and unified cache up to the level of
/// coherency, innermost first (ARM DDI 0406C.d, B2.2.7 and B4.2.1).
/// CSSELR is left changed.
macro_rules! walk_hierarchy {
    (
        before: [$($before:literal),* $(,)?],
        after: [$($after:literal),* $(,)?],
        $($operand:tt)*
    ) => {
        asm!(
            $($before,)*
            "dsb sy",
            "mrc p15, 1, {clidr}, c0, c0, 1",
            "ubfx {loc}, {clidr}, #24, #3",
            "mov {level}, #0",
            "20:",
            "cmp {level}, {loc}",
            "bhs 25f",
            // Types 0 and 1 have no data cache at this level.
            "and {size}, {clidr}, #7",
            "lsr {clidr}, {clidr}, #3",
            "cmp {size}, #2",
            "blo 24f",
            "lsl {size}, {level}, #1",
            "mcr p15, 2, {size}, c0, c0, 0",
            "isb sy",
            "mrc p15, 1, {size}, c0, c0, 0",
            "and {line}, {size}, #7",
            "add {line}, {line}, #4",
            // The way field is left-aligned. With one way CLZ returns 32 and
            // the shift below yields zero, as the missing field requires.
            "ubfx {way}, {size}, #3, #10",
            "clz {shift}, {way}",
            "ubfx {size}, {size}, #13, #15",
            "22:",
            "mov {set}, {size}",
            "23:",
            "lsl {target}, {way}, {shift}",
            "orr {target}, {target}, {set}, lsl {line}",
            "orr {target}, {target}, {level}, lsl #1",
            "mcr p15, 0, {target}, c7, c14, 2",
            "subs {set}, {set}, #1",
            "bhs 23b",
            "subs {way}, {way}, #1",
            "bhs 22b",
            // Lines written back by this level must reach the next one first.
            "dsb sy",
            "24:",
            "add {level}, {level}, #1",
            "b 20b",
            "25:",
            $($after,)*
            $($operand)*
            clidr = out(reg) _,
            loc = out(reg) _,
            level = out(reg) _,
            size = out(reg) _,
            line = out(reg) _,
            way = out(reg) _,
            shift = out(reg) _,
            set = out(reg) _,
            target = out(reg) _,
            options(nostack)
        )
    };
}

/// Registers that a transition replaces. All are banked by security state.
pub struct Inherited {
    pub sctlr: Sctlr,
    pub ttbcr: Ttbcr,
    ttbr0: u32,
    dacr: u32,
    csselr: u32,
}

impl Inherited {
    /// # Safety
    /// The CPU runs in a PL1 mode governed by SCTLR.
    pub unsafe fn read() -> Self {
        let (sctlr, ttbcr, ttbr0, dacr, csselr): (u32, u32, u32, u32, u32);
        // SAFETY: the mode permits these reads. They have no side effects.
        unsafe {
            asm!(
                "mrc p15, 0, {sctlr}, c1, c0, 0",
                "mrc p15, 0, {ttbcr}, c2, c0, 2",
                "mrc p15, 0, {ttbr0}, c2, c0, 0",
                "mrc p15, 0, {dacr}, c3, c0, 0",
                "mrc p15, 2, {csselr}, c0, c0, 0",
                sctlr = out(reg) sctlr,
                ttbcr = out(reg) ttbcr,
                ttbr0 = out(reg) ttbr0,
                dacr = out(reg) dacr,
                csselr = out(reg) csselr,
                options(nomem, nostack, preserves_flags)
            );
        }
        Self {
            sctlr: Sctlr(sctlr),
            ttbcr: Ttbcr(ttbcr),
            ttbr0,
            dacr,
            csselr,
        }
    }

    /// # Safety
    /// The MMU is off and the values come from this CPU.
    unsafe fn restore_tables(&self) {
        // SAFETY: with the MMU off these registers have no effect.
        unsafe {
            asm!(
                "mcr p15, 0, {ttbcr}, c2, c0, 2",
                "mcr p15, 0, {ttbr0}, c2, c0, 0",
                "mcr p15, 0, {dacr}, c3, c0, 0",
                "isb sy",
                ttbcr = in(reg) self.ttbcr.0,
                ttbr0 = in(reg) self.ttbr0,
                dacr = in(reg) self.dacr,
                options(nostack, preserves_flags)
            );
        }
    }

    /// # Safety
    /// The CPU runs in a PL1 mode and the value comes from this CPU.
    unsafe fn restore_selector(&self) {
        // SAFETY: CSSELR only selects which CCSIDR is read.
        unsafe {
            asm!(
                "mcr p15, 2, {}, c0, c0, 0",
                "isb sy",
                in(reg) self.csselr,
                options(nostack, preserves_flags)
            );
        }
    }
}

/// See [`Cpu::clean_invalidate_all`](super::cp15::Cpu::clean_invalidate_all).
///
/// # Safety
/// The CPU is admitted by `Cpu::take`. No line holds modified data older than
/// memory and no other CPU has cacheable memory enabled.
pub unsafe fn clean_invalidate_all() {
    // SAFETY: the mode is PL1.
    let inherited = unsafe { Inherited::read() };
    // SAFETY: each write-back stores the current value. CSSELR is restored.
    unsafe {
        walk_hierarchy!(before: [], after: [],);
        inherited.restore_selector();
    }
}

/// Empty the caches, then turn the MMU and data cache on together.
///
/// The walk drops clean lines that fetches filled before this CPU last wrote
/// the memory. No store follows it until the caches are on, so a later fill
/// cannot be older than memory. TRE changes while the MMU is still off and
/// before the TLB invalidation, as B3.10.2 requires. Table walks are
/// non-cacheable, because the tables were stored with the data cache off.
///
/// # Safety
/// The contract of [`clean_invalidate_all`] applies. `inherited` was just
/// read and permits activation. `tables` points to a complete identity map
/// at the same physical address. The map covers the code and all memory in
/// use, and stays unchanged until [`disable`] returns.
pub unsafe fn enable(inherited: &Inherited, tables: *const u32) {
    // SAFETY: the identity map keeps every address in use valid.
    unsafe {
        walk_hierarchy!(
            before: [],
            after: [
                // Short descriptors and TTBR0 for the whole address space.
                "mov {size}, #0",
                "mcr p15, 0, {size}, c2, c0, 2",
                "mcr p15, 0, {tables}, c2, c0, 0",
                "mov {size}, #{domains}",
                "mcr p15, 0, {size}, c3, c0, 0",
                "mrc p15, 0, {size}, c1, c0, 0",
                "bic {size}, {size}, #{remap}",
                "mcr p15, 0, {size}, c1, c0, 0",
                "isb sy",
                // TLBIALL, ICIALLU and BPIALL ignore the operand.
                "mcr p15, 0, {size}, c8, c7, 0",
                "mcr p15, 0, {size}, c7, c5, 0",
                "mcr p15, 0, {size}, c7, c5, 6",
                "dsb sy",
                "isb sy",
                "orr {size}, {size}, #{active}",
                "mcr p15, 0, {size}, c1, c0, 0",
                "isb sy",
            ],
            tables = in(reg) tables,
            domains = const DOMAIN_0_CLIENT,
            remap = const Sctlr::TYPE_REMAP,
            active = const Sctlr::ACTIVE,
        );
        inherited.restore_selector();
    }
}

/// Turn the data cache off, empty the caches, then turn the MMU off.
///
/// With C clear, Cortex-A15 fills no more lines, but accesses to write-back
/// memory still hit (TRM, 6.4.3). A store in this window would stay in the
/// cache and be lost once the MMU is off. The block makes no data access
/// before M is clear. After it, the stack is read from memory again.
///
/// The block returns only once SCTLR shows both enables clear. Otherwise the
/// CPU stays in it for good. The tables may then still be live, so neither
/// they nor TTBR0 and TTBCR can be released, and no caller can continue.
///
/// # Safety
/// The contract of [`clean_invalidate_all`] applies. `inherited` was read
/// before the matching [`enable`].
pub unsafe fn disable(inherited: &Inherited) {
    // SAFETY: all data reaches memory before the identity map disappears.
    unsafe {
        walk_hierarchy!(
            before: [
                "dsb sy",
                "mrc p15, 0, {size}, c1, c0, 0",
                "bic {size}, {size}, #{dcache}",
                "mcr p15, 0, {size}, c1, c0, 0",
                "isb sy",
            ],
            after: [
                "mrc p15, 0, {size}, c1, c0, 0",
                "bic {size}, {size}, #{mmu}",
                "orr {size}, {size}, {remap}",
                "mcr p15, 0, {size}, c1, c0, 0",
                "isb sy",
                "26:",
                "mrc p15, 0, {size}, c1, c0, 0",
                "tst {size}, #{active}",
                "beq 27f",
                "wfe",
                "b 26b",
                "27:",
                "mcr p15, 0, {size}, c8, c7, 0",
                "mcr p15, 0, {size}, c7, c5, 0",
                "mcr p15, 0, {size}, c7, c5, 6",
                "dsb sy",
                "isb sy",
            ],
            remap = in(reg) inherited.sctlr.0 & Sctlr::TYPE_REMAP,
            dcache = const Sctlr::DCACHE,
            mmu = const Sctlr::MMU,
            active = const Sctlr::ACTIVE,
        );
        inherited.restore_tables();
        inherited.restore_selector();
    }
}
