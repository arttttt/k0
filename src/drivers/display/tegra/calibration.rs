//! Tegra124 MIPI calibration for the two four-lane DSI hosts.
//!
//! The SoC owner must exclude all CSI users, including shared CIL C/D,
//! before lending these registers. It owns the analog supply, DSIB mux,
//! MIPI_CAL and reference clocks, and both clocked DSI blocks just out of
//! reset. The display head must be stopped. No MMIO probe can prove these
//! conditions or safely detect an unclocked peripheral.
//!
//! Bias stays powered while either link uses the pads. After any error,
//! keep the pair out of service until the owner has quiesced or reset the
//! hardware. Powering down or changing pad selection during a timed-out
//! calibration would race the engine.
use super::dsi::{self, host};
use crate::drivers::{Registers, Timer};

const CALIBRATION_SETTLE_US: u32 = 75;
const POLL_INTERVAL_US: u32 = 50;
const CALIBRATION_TIMEOUT_US: u32 = 250_000;

// MIPI_CAL byte offsets. Each physical register occurs exactly once.
// The second DSI group reuses CIL C/D, including both CSI clock aliases.
const CTRL: usize = 0x00;
const STATUS: usize = 0x08;
const BIAS0: usize = 0x58;
const BIAS1: usize = 0x5c;
const BIAS2: usize = 0x60;
const PADS: [usize; 12] = [
    0x14, 0x18, 0x1c, 0x20, 0x24, 0x38, 0x3c, 0x64, 0x68, 0x6c, 0x70, 0x74,
];
const SELECT: u32 = 1 << 21;
const CLOCK: u32 = SELECT | (1 << 8) | 2;
const CTRL_RESET: u32 = 0x2a00_0000;
const START: u32 = 1;
const AUTO: u32 = 1 << 1;
const ACTIVE: u32 = 1;
const DONE: u32 = 1 << 16;
// Tegra124 exposes DSIA/B and CSIA..E. The second group uses CSIC/D.
const DONE_FLAGS: u32 = 0x31f0_0000 | DONE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Group {
    A,
    B,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unavailable,
    Busy,
    HostActive(Group),
    Bias,
    HostPads(Group),
    Selection(Group),
    StaleStatus(Group),
    Timer(Group),
    Timeout(Group),
}

fn read(io: &impl Registers, reg: usize) -> Result<u32, Error> {
    let value = io.read(reg);
    (value != u32::MAX)
        .then_some(value)
        .ok_or(Error::Unavailable)
}

fn check_engine(io: &impl Registers) -> Result<(), Error> {
    if read(io, CTRL)? & (START | AUTO) != 0 || read(io, STATUS)? & ACTIVE != 0 {
        return Err(Error::Busy);
    }
    Ok(())
}

fn check_entry(io: &impl Registers) -> Result<(), Error> {
    // T124 resets *all* data and clock selectors to SELECT. Also accept
    // a fully cleared bank. Never infer ownership from either pattern.
    let settings = [
        read(io, CTRL)?,
        read(io, BIAS0)?,
        read(io, BIAS1)?,
        read(io, BIAS2)?,
    ];
    let expected = match settings {
        [CTRL_RESET, 0, 0, 2] => SELECT,
        [0, 0, 0, 0] => 0,
        _ => return Err(Error::Busy),
    };
    if read(io, STATUS)? != 0 {
        return Err(Error::Busy);
    }
    for reg in PADS {
        if read(io, reg)? != expected {
            return Err(Error::Busy);
        }
    }
    Ok(())
}

fn check_host(io: &impl Registers, group: Group) -> Result<(), Error> {
    // POWER_CONTROL, CONTROL, TRIGGER and GANGED_MODE_CONTROL.
    for reg in [dsi::POWER, dsi::CONTROL, host::TRIGGER, dsi::GANGED] {
        if read(io, reg * 4)? != 0 {
            return Err(Error::HostActive(group));
        }
    }
    // IDLE is not required on a powered-down host. Reject FIFO faults
    // and unread responses left by a previous user.
    if read(io, 4 * dsi::STATUS)? & (dsi::FIFO_FAULT | host::RX_COUNT) != 0 {
        return Err(Error::HostActive(group));
    }
    let mut pads = [0; 5];
    for (pad, reg) in pads.iter_mut().zip(host::PAD_CONTROL) {
        *pad = read(io, 4 * reg)?;
    }
    if pads != [0; 5] && pads != [0x010f_010f, 0, 0, 0x1000_0000, 0] {
        return Err(Error::HostActive(group));
    }
    Ok(())
}

fn power_bias(io: &impl Registers) -> Result<(), Error> {
    let clamp = read(io, BIAS0)?;
    let drive = read(io, BIAS1)?;
    let regulator = read(io, BIAS2)?;
    // Enable VCLAMP reference and VREG. Preserve the pull-down reference.
    for (reg, value) in [
        (BIAS0, (clamp & !2) | 1),
        (BIAS2, regulator & !2),
        (BIAS1, (drive & !(7 << 8)) | (3 << 8)),
        (BIAS2, regulator & !(2 | (7 << 16) | (7 << 4))),
    ] {
        io.write(reg, value);
        if read(io, reg)? != value {
            return Err(Error::Bias);
        }
    }
    Ok(())
}

fn prepare_pads(io: &impl Registers, group: Group) -> Result<(), Error> {
    // DSI_PAD_CONTROL_0..4, slew up/down 7, LP up/down 1, pre-emphasis 3.
    const PAD_VALUES: [u32; 5] = [0, 0, 0x0007_7110, 0x3333, 0];
    for (reg, value) in host::PAD_CONTROL.into_iter().zip(PAD_VALUES) {
        io.write(4 * reg, value);
        if read(io, 4 * reg)? != value {
            return Err(Error::HostPads(group));
        }
    }
    Ok(())
}

fn run(io: &impl Registers, timer: &impl Timer, group: Group) -> Result<(), Error> {
    check_engine(io)?;
    // DT pad masks 0x060 and 0x180. Deselect every unused physical pad
    // before enabling the two data and two clock registers for this pass.
    let [d0, d1, c0, c1] = match group {
        Group::A => [0x38, 0x3c, 0x64, 0x68],
        Group::B => [0x1c, 0x20, 0x6c, 0x70],
    };
    let selected = [(d0, SELECT), (d1, SELECT), (c0, CLOCK), (c1, CLOCK)];
    for reg in PADS {
        if !selected.iter().any(|&(offset, _)| offset == reg) {
            io.write(reg, 0);
            if read(io, reg)? != 0 {
                return Err(Error::Selection(group));
            }
        }
    }
    for (reg, value) in selected {
        io.write(reg, value);
        if read(io, reg)? != value {
            return Err(Error::Selection(group));
        }
    }

    // Noise filter 10, prescaler 2, clock enable override.
    check_engine(io)?;
    let ctrl = CTRL_RESET | (1 << 4);
    io.write(CTRL, ctrl);
    if read(io, CTRL)? != ctrl {
        return Err(Error::Selection(group));
    }
    // DONE is sticky and write-one-to-clear. Completion must be fresh for
    // each group. The shared block's global DONE is valid only when idle.
    let status = read(io, STATUS)?;
    if status & ACTIVE != 0 {
        return Err(Error::Busy);
    }
    io.write(STATUS, status & DONE_FLAGS);
    if read(io, STATUS)? & (ACTIVE | DONE_FLAGS) != 0 {
        return Err(Error::StaleStatus(group));
    }
    io.write(CTRL, ctrl | START);
    if !timer.delay(CALIBRATION_SETTLE_US) {
        return Err(Error::Timer(group));
    }
    // Allow up to 250 ms for the idle pads to latch the new settings.
    let start = timer.now();
    for _ in 0..CALIBRATION_TIMEOUT_US / POLL_INTERVAL_US {
        if read(io, STATUS)? & (DONE | ACTIVE) == DONE {
            return Ok(());
        }
        if timer.now().wrapping_sub(start) >= CALIBRATION_TIMEOUT_US {
            break;
        }
        if !timer.delay(POLL_INTERVAL_US) {
            return Err(Error::Timer(group));
        }
    }
    Err(Error::Timeout(group))
}

/// Calibrate both groups before enabling either DSI host. The caller
/// must own MIPI_CAL and every shared CSI pad exclusively, even when
/// the selector bank matches the documented reset values.
pub fn calibrate(
    mipi: &mut impl Registers,
    a: &mut impl Registers,
    b: &mut impl Registers,
    timer: &impl Timer,
) -> Result<(), Error> {
    check_host(a, Group::A)?;
    check_host(b, Group::B)?;
    check_entry(mipi)?;
    power_bias(mipi)?;
    prepare_pads(a, Group::A)?;
    run(mipi, timer, Group::A)?;
    check_host(b, Group::B)?;
    prepare_pads(b, Group::B)?;
    run(mipi, timer, Group::B)
}

#[cfg(test)]
mod tests {
    use super::{Error, Group, Registers, Timer, calibrate, power_bias};
    use core::cell::Cell;

    // Independent T124 MIPI_CAL and DSI test map. Every offset is in bytes.
    const CTRL: usize = 0x00;
    const AUTO_PERIOD: usize = 0x04;
    const STATUS: usize = 0x08;
    const BIAS0: usize = 0x58;
    const BIAS1: usize = 0x5c;
    const BIAS2: usize = 0x60;
    const CSI_A: usize = 0x14;
    const CSI_B: usize = 0x18;
    const CSI_C: usize = 0x1c;
    const CSI_D: usize = 0x20;
    const CSI_E: usize = 0x24;
    const DSI_A: usize = 0x38;
    const DSI_B: usize = 0x3c;
    const CLK_A: usize = 0x64;
    const CLK_B: usize = 0x68;
    const CLK_C: usize = 0x6c;
    const CLK_D: usize = 0x70;
    const CLK_E: usize = 0x74;
    const PADS: [usize; 12] = [
        CSI_A, CSI_B, CSI_C, CSI_D, CSI_E, DSI_A, DSI_B, CLK_A, CLK_B, CLK_C, CLK_D, CLK_E,
    ];
    const START: u32 = 1;
    const AUTO: u32 = 1 << 1;
    const ACTIVE: u32 = 1;
    const DONE: u32 = 1 << 16;
    const GROUP_A_DONE: u32 = DONE | (1 << 28) | (1 << 29); // DSI A/B
    const GROUP_B_DONE: u32 = DONE | (1 << 22) | (1 << 23); // CSI C/D
    const SELECT: u32 = 1 << 21;
    const CLOCK_TRIM: u32 = (1 << 8) | 2;
    const CTRL_RESET: u32 = 0x2a00_0000;
    const CLOCK_OVERRIDE: u32 = 1 << 4;
    const DSI_POWER: usize = 0x2c;
    const DSI_HOST: usize = 0x3c;
    const DSI_CONTROL: usize = 0x40;
    const DSI_TRIGGER: usize = 0x4c;
    const PAD0: usize = 0x12c;
    const PAD1: usize = 0x13c;
    const PAD2: usize = 0x140;
    const PAD3: usize = 0x144;
    const PAD4: usize = 0x148;
    const DSI_GANGED: usize = 0x14c;
    const PAD0_RESET: u32 = 0x010f_010f;
    const PAD3_RESET: u32 = 0x1000_0000;
    const HOST_RESET: u32 = 0x43;

    // Start near wraparound so the first 75 µs interval crosses zero.
    const START_US: u32 = u32::MAX - 60;
    const GROUP_SETTLE_US: u32 = 75;

    struct Clock {
        us: Cell<u32>,
        stalled: bool,
    }

    impl Default for Clock {
        fn default() -> Self {
            Self {
                us: Cell::new(START_US),
                stalled: false,
            }
        }
    }

    impl Timer for Clock {
        fn now(&self) -> u32 {
            self.us.get()
        }

        fn delay(&self, us: u32) -> bool {
            self.us.set(self.us.get().wrapping_add(us));
            !self.stalled
        }
    }

    struct Bank {
        regs: [Cell<u32>; DSI_GANGED / 4 + 1],
        writes: Cell<u32>,
        starts: Cell<usize>,
        ignore: Option<usize>,
        completion: [u32; 2],
    }

    impl Default for Bank {
        fn default() -> Self {
            Self {
                regs: [const { Cell::new(0) }; DSI_GANGED / 4 + 1],
                writes: Cell::new(0),
                starts: Cell::new(0),
                ignore: None,
                completion: [GROUP_A_DONE, GROUP_B_DONE],
            }
        }
    }

    impl Bank {
        fn seed(&self, offset: usize, value: u32) {
            assert!(offset.is_multiple_of(4));
            self.regs[offset / 4].set(value);
        }

        fn mipi_reset() -> Self {
            let m = Self::default();
            m.seed(CTRL, CTRL_RESET);
            m.seed(AUTO_PERIOD, u32::MAX);
            m.seed(BIAS2, 2);
            for offset in PADS {
                m.seed(offset, SELECT);
            }
            m
        }

        fn dsi_reset() -> Self {
            let dsi = Self::default();
            dsi.seed(DSI_HOST, HOST_RESET);
            dsi.seed(PAD0, PAD0_RESET);
            dsi.seed(PAD3, PAD3_RESET);
            dsi
        }
    }

    impl Registers for Bank {
        fn read(&self, reg: usize) -> u32 {
            self.regs[reg / 4].get()
        }

        fn write(&self, reg: usize, value: u32) {
            self.writes.set(self.writes.get() + 1);
            // T124 armipi_cal.h and ardsi.h register masks, TRM §§27.1 and 22.12.
            // START is a trigger. STATUS accepts only the write-one-to-clear
            // DONE fields (§27.1.3), excluding ACTIVE and measured trim codes.
            let mask = match reg {
                CTRL => 0x3f00_0013,   // Filter, prescaler, override, AUTO and START.
                STATUS => 0x31f1_0000, // Completion flags, write one to clear.
                CSI_A..=CSI_E | DSI_A | DSI_B => 0x403f_1f1f,
                BIAS0 => 3,
                BIAS1 => 0x0707_0707,
                BIAS2 => 0x0007_ff77,
                CLK_A..=CLK_E => 0x4020_1f1f,
                PAD0 => 0x010f_010f,
                PAD1 => 0x7777,
                PAD2 => 0x0007_7777,
                PAD3 => 0x1001_3333,
                PAD4 => 0x10f1_0f11,
                _ => panic!("unexpected register write"),
            };
            assert_eq!(value & !mask, 0);
            if self.ignore == Some(reg) {
                return;
            }
            if reg == STATUS {
                self.seed(STATUS, self.read(reg) & !value);
            } else if reg == CTRL && value & START != 0 {
                let pass = self.starts.get();
                assert_eq!(value, CTRL_RESET | CLOCK_OVERRIDE | START);
                assert_eq!(self.read(STATUS), 0);
                let mut selected = 0;
                for reg in PADS {
                    let expected = match (pass, reg) {
                        (0, DSI_A | DSI_B) | (1, CSI_C | CSI_D) => SELECT,
                        (0, CLK_A | CLK_B) | (1, CLK_C | CLK_D) => SELECT | CLOCK_TRIM,
                        _ => 0,
                    };
                    assert_eq!(self.read(reg), expected);
                    selected += usize::from(expected != 0);
                }
                assert_eq!(selected, 4);
                self.starts.set(pass + 1);
                self.seed(STATUS, self.completion[pass]);
            } else {
                self.seed(reg, value);
            }
        }
    }

    #[test]
    fn bias_update_preserves_pull_down_and_spare_fields() {
        let m = Bank::default();
        m.seed(BIAS0, 2);
        m.seed(BIAS1, 0x0005_0607);
        m.seed(BIAS2, 0x0007_0172);
        power_bias(&m).unwrap();
        assert_eq!(m.read(BIAS0), 1);
        assert_eq!(m.read(BIAS1), 0x0005_0307);
        assert_eq!(m.read(BIAS2), 0x100);
    }

    #[test]
    fn reset_and_cleared_banks_both_complete_without_disabling_bias() {
        for (mut m, mut a, mut b) in [
            (Bank::mipi_reset(), Bank::dsi_reset(), Bank::dsi_reset()),
            (Bank::default(), Bank::default(), Bank::default()),
        ] {
            let timer = Clock::default();
            calibrate(&mut m, &mut a, &mut b, &timer).unwrap();
            assert_eq!(m.starts.get(), 2);
            assert_eq!(timer.now(), START_US.wrapping_add(2 * GROUP_SETTLE_US));
            assert_eq!(m.read(CTRL), CTRL_RESET | CLOCK_OVERRIDE);
            assert_eq!(m.read(BIAS0), 1);
            assert_eq!(m.read(BIAS1), 0x300);
            assert_eq!(m.read(BIAS2), 0);
            for host in [a, b] {
                assert_eq!(host.writes.get(), 5);
                assert_eq!(host.read(PAD0), 0);
                assert_eq!(host.read(PAD2), 0x77110);
                assert_eq!(host.read(PAD3), 0x3333);
            }
        }
    }

    #[test]
    fn mixing_reset_and_cleared_fields_is_rejected_before_writes() {
        for reg in [CTRL, BIAS0, BIAS1, BIAS2, STATUS].into_iter().chain(PADS) {
            let mut m = Bank::mipi_reset();
            let (mut a, mut b) = (Bank::dsi_reset(), Bank::dsi_reset());
            let bit = if PADS.contains(&reg) { SELECT } else { 1 };
            m.seed(reg, m.read(reg) ^ bit);
            let result = calibrate(&mut m, &mut a, &mut b, &Clock::default());
            assert_eq!(result, Err(Error::Busy));
            assert_eq!(m.writes.get() + a.writes.get() + b.writes.get(), 0);
        }
    }

    #[test]
    fn preflight_fails_before_writes_to_either_host_or_shared_pads() {
        enum Fault {
            Host(usize, u32),
            Calibration(usize, u32),
        }
        use Fault::*;
        const VIDEO_RGB888: u32 = 0x3032;
        const HOST_TRIGGER: u32 = 1 << 1;
        const PAD_OVERRIDE: u32 = 1 << 30;
        let active = Error::HostActive(Group::B);
        for (fault, error) in [
            (Host(DSI_POWER, 1), active),
            (Host(DSI_CONTROL, VIDEO_RGB888), active),
            (Host(DSI_TRIGGER, HOST_TRIGGER), active),
            (Host(DSI_GANGED, 1), active),
            (Host(PAD3, PAD3_RESET), active),
            (Host(PAD0, u32::MAX), Error::Unavailable),
            (Calibration(CTRL, AUTO), Error::Busy),
            (Calibration(STATUS, ACTIVE), Error::Busy),
            (Calibration(CSI_C, SELECT), Error::Busy),
            (Calibration(CLK_D, PAD_OVERRIDE), Error::Busy),
            (Calibration(CLK_C, CLOCK_TRIM), Error::Busy),
            (Calibration(BIAS2, u32::MAX), Error::Unavailable),
        ] {
            let (mut m, mut a, mut b) = (Bank::default(), Bank::default(), Bank::default());
            match fault {
                Host(offset, value) => b.seed(offset, value),
                Calibration(offset, value) => m.seed(offset, value),
            }
            let result = calibrate(&mut m, &mut a, &mut b, &Clock::default());
            assert_eq!(result, Err(error));
            assert_eq!(m.writes.get() + a.writes.get() + b.writes.get(), 0);
        }
    }

    #[test]
    fn stale_status_timeouts_and_lost_pad_writes_stop_the_pair() {
        struct Case {
            ignore: Option<usize>,
            first_status: u32,
            expected: Error,
            starts: usize,
        }
        for case in [
            Case {
                ignore: Some(STATUS),
                first_status: DONE,
                expected: Error::StaleStatus(Group::B),
                starts: 1,
            },
            Case {
                ignore: Some(CLK_D),
                first_status: DONE,
                expected: Error::Selection(Group::B),
                starts: 1,
            },
            Case {
                ignore: Some(DSI_A),
                first_status: DONE,
                expected: Error::Selection(Group::A),
                starts: 0,
            },
            Case {
                ignore: None,
                first_status: ACTIVE | DONE,
                expected: Error::Timeout(Group::A),
                starts: 1,
            },
            Case {
                ignore: None,
                first_status: 0,
                expected: Error::Timeout(Group::A),
                starts: 1,
            },
            Case {
                ignore: None,
                first_status: DONE,
                expected: Error::Timeout(Group::B),
                starts: 2,
            },
        ] {
            let mut m = Bank {
                ignore: case.ignore,
                completion: [case.first_status, ACTIVE],
                ..Bank::default()
            };
            let (mut a, mut b) = (Bank::default(), Bank::default());
            let result = calibrate(&mut m, &mut a, &mut b, &Clock::default());
            assert_eq!(result, Err(case.expected));
            assert_eq!(m.starts.get(), case.starts);
        }
    }

    #[test]
    fn a_dropped_second_host_write_fails_after_one_calibration() {
        let (mut m, mut a) = (Bank::default(), Bank::default());
        let mut b = Bank {
            ignore: Some(PAD2),
            ..Bank::default()
        };
        let result = calibrate(&mut m, &mut a, &mut b, &Clock::default());
        assert_eq!(result, Err(Error::HostPads(Group::B)));
        assert_eq!(m.starts.get(), 1);
    }

    #[test]
    fn a_stalled_timer_blocks_the_second_group() {
        let (mut m, mut a, mut b) = (Bank::default(), Bank::default(), Bank::default());
        let timer = Clock {
            stalled: true,
            ..Clock::default()
        };
        let result = calibrate(&mut m, &mut a, &mut b, &timer);
        assert_eq!(result, Err(Error::Timer(Group::A)));
        assert_eq!(m.starts.get(), 1);
        assert_eq!(b.writes.get(), 0);
    }
}
