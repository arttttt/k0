//! Fields of the control registers and processor admission.
use crate::{
    cortex_a15::{Actlr, Admission, Midr, Nsacr, admit},
    qualified::QualifiedEntry,
    registers::{CacheState, Cpsr, Sctlr},
};

const INHERITED: Sctlr = Sctlr(0x10c5_007a);
const R2P4: Midr = Midr(0x412f_c0f4);
const R3P3: Midr = Midr(0x413f_c0f3);
const SMP: u32 = 0x40;
const NS_SMP: Nsacr = Nsacr(0x4_0000);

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
fn only_supervisor_mode_is_accepted() {
    // Condition flags and masks above the mode field have no influence.
    const FLAGS_AND_MASKS: u32 = 0xf000_01c0;
    for mode in 0..=0x1f {
        assert_eq!(
            Cpsr(FLAGS_AND_MASKS | mode).is_supervisor(),
            mode == 0x13,
            "mode {mode:#x}"
        );
    }
}

#[test]
fn a_coherent_cortex_a15_is_ready_in_any_revision() {
    for midr in [Midr(0x410f_c0f0), R2P4, R3P3] {
        let state = admit(midr, Actlr(SMP), Nsacr(0), INHERITED);
        assert_eq!(state, Admission::Ready);
    }
    // Cortex-A9, Cortex-A7 and an A15 part number from another implementer.
    for midr in [0x413f_c090, 0x410f_c075, 0x510f_c0f0] {
        let state = admit(Midr(midr), Actlr(!0), Nsacr(!0), INHERITED);
        assert_eq!(state, Admission::Refused);
    }
}

#[test]
fn smp_is_set_only_where_the_write_is_effective_and_allowed() {
    let state = |midr, nsacr, sctlr| admit(midr, Actlr(!SMP), nsacr, sctlr);
    assert_eq!(state(R3P3, NS_SMP, INHERITED), Admission::NeedsSmp);
    // Erratum 799270 on r2, no evidence for r4, and a read-only bit.
    assert_eq!(state(R2P4, NS_SMP, INHERITED), Admission::Refused);
    assert_eq!(
        state(Midr(0x414f_c0f0), NS_SMP, INHERITED),
        Admission::Refused
    );
    assert_eq!(state(R3P3, Nsacr(!NS_SMP.0), INHERITED), Admission::Refused);
    // M, C, Z and I each come too late for the write.
    for bit in [0, 2, 11, 12] {
        let sctlr = Sctlr(INHERITED.0 | (1 << bit));
        assert_eq!(state(R3P3, NS_SMP, sctlr), Admission::Refused, "bit {bit}");
    }
    // No other field changes.
    assert_eq!(Actlr(0x8000_0001).with_smp().0, 0x8000_0041);
}

#[test]
fn stale_branch_targets_must_not_steer_fetches() {
    const M: u32 = 1;
    const Z: u32 = 0x800;
    for (bits, expected) in [
        (0, Admission::Ready),
        (Z, Admission::Refused),
        (M, Admission::Ready),
        (M | Z, Admission::Ready),
    ] {
        let sctlr = Sctlr((INHERITED.0 & !(M | Z)) | bits);
        let state = admit(R3P3, Actlr(SMP), NS_SMP, sctlr);
        assert_eq!(state, expected, "{sctlr:x?}");
    }
}

#[test]
fn an_entry_must_match_the_qualified_one() {
    let entry = QualifiedEntry {
        midr: R3P3,
        smp: false,
        l2_data_cycles: 3,
    };
    // Only the data RAM latency of L2CTLR matters. Encoding 2 is 3 cycles.
    for (l2ctlr, accepted) in [
        (0x0380_1402, true),
        (0x8380_1402, true),
        (0x0380_1403, true),
        (0x0380_1401, false),
        (0x0380_1400, false),
    ] {
        assert_eq!(
            entry.matches(R3P3, Actlr(0), l2ctlr),
            accepted,
            "{l2ctlr:#x}"
        );
    }
    assert!(!entry.matches(R3P3, Actlr(SMP), 2));
    assert!(!entry.matches(R2P4, Actlr(0), 2));
}

#[test]
fn activation_starts_from_a_plain_disabled_state() {
    // Mocha inherits TRE set. The transition clears exactly this bit.
    let inherited = INHERITED;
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
