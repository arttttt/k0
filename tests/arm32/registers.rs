//! Fields of the control registers and processor admission.
use crate::{
    cortex_a15::{Actlr, Midr, permits_maintenance},
    registers::{CacheState, Cpsr, Sctlr},
};

#[test]
fn only_the_instruction_cache_bit_changes() {
    const I_BIT: u32 = 0x1000;
    // The second value is SCTLR as inherited on one Mocha.
    for value in [0, 0x10c5_007a, !I_BIT, u32::MAX] {
        let on = Sctlr(value).with_icache(CacheState::Enabled);
        let off = Sctlr(value).with_icache(CacheState::Disabled);
        assert_eq!(on, Sctlr(value | I_BIT));
        assert_eq!(off, Sctlr(value & !I_BIT));
        assert_eq!(on.icache(), CacheState::Enabled);
        assert_eq!(off.icache(), CacheState::Disabled);
    }
}

#[test]
fn only_modes_governed_by_sctlr_are_accepted() {
    // Condition flags and masks above the mode field have no influence.
    const FLAGS_AND_MASKS: u32 = 0xf000_01c0;
    const PL1: [u32; 6] = [0x11, 0x12, 0x13, 0x17, 0x1b, 0x1f];
    for mode in 0..=0x1f {
        assert_eq!(
            Cpsr(FLAGS_AND_MASKS | mode).uses_sctlr(),
            PL1.contains(&mode),
            "mode {mode:#x}"
        );
    }
}

#[test]
fn maintenance_needs_a_coherent_cortex_a15() {
    const SMP: u32 = 0x40;
    let inherited = Sctlr(0x10c5_007a);
    // r0p0 and r3p3 differ only in the ignored variant and revision.
    for midr in [0x410f_c0f0, 0x413f_c0f3] {
        assert!(permits_maintenance(Midr(midr), Actlr(SMP), inherited));
        assert!(!permits_maintenance(Midr(midr), Actlr(!SMP), inherited));
    }
    // Cortex-A9, Cortex-A7 and an A15 part number from another implementer.
    for midr in [0x413f_c090, 0x410f_c075, 0x510f_c0f0] {
        assert!(!permits_maintenance(Midr(midr), Actlr(!0), inherited));
    }
}

#[test]
fn stale_branch_targets_must_not_steer_fetches() {
    const M: u32 = 1;
    const Z: u32 = 0x800;
    for (bits, permitted) in [(0, true), (Z, false), (M, true), (M | Z, true)] {
        let sctlr = Sctlr((0x10c5_007a & !(M | Z)) | bits);
        assert_eq!(
            permits_maintenance(Midr(0x413f_c0f3), Actlr(0x40), sctlr),
            permitted,
            "{sctlr:x?}"
        );
    }
}

#[test]
fn activation_starts_from_a_plain_disabled_state() {
    // Mocha inherits TRE set. The transition clears exactly this bit.
    let inherited = Sctlr(0x10c5_007a);
    assert!(inherited.permits_activation());
    assert_eq!(inherited.0 & Sctlr::TYPE_REMAP, 1 << 28);
    // M, C, WXN and EE each forbid it.
    for bit in [0, 2, 19, 25] {
        let sctlr = Sctlr(inherited.0 | (1 << bit));
        assert!(!sctlr.permits_activation(), "bit {bit}");
    }
    // Activation is confirmed only by both enables.
    for (bits, active) in [(0b101, true), (0b001, false), (0b100, false), (0, false)] {
        assert_eq!(Sctlr(0x00c5_007a | bits).active(), active);
    }
}
