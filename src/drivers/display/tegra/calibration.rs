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
use crate::drivers::{Registers, Timer};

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
const OVERRIDE: u32 = 1 << 30;
const START: u32 = 1;
const AUTO: u32 = 1 << 1;
const ACTIVE: u32 = 1;
const DONE: u32 = 1 << 16;
const DONE_FLAGS: u32 = 0xf1f0_0000 | DONE;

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

fn check_host(io: &impl Registers, group: Group) -> Result<(), Error> {
    // POWER_CONTROL, CONTROL, TRIGGER and GANGED_MODE_CONTROL.
    for reg in [0x0b, 0x10, 0x13, 0x53] {
        if read(io, reg * 4)? != 0 {
            return Err(Error::HostActive(group));
        }
    }
    // IDLE is not required on a powered-down host. Reject FIFO faults
    // and unread responses left by a previous user.
    if read(io, 4 * 0x15)? & 0x31f != 0 {
        return Err(Error::HostActive(group));
    }
    for reg in [0x4b, 0x4f, 0x50, 0x51, 0x52] {
        read(io, reg * 4)?;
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
    for (reg, value) in [
        (0x4b, 0),
        (0x4f, 0),
        (0x50, 0x0007_7110),
        (0x51, 0x3333),
        (0x52, 0),
    ] {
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
    let ctrl = (read(io, CTRL)? & !(0x3f << 24)) | (10 << 26) | (2 << 24) | (1 << 4);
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
    if !timer.delay(75) {
        return Err(Error::Timer(group));
    }
    // Allow up to 250 ms for the idle pads to latch the new settings.
    let start = timer.now();
    for _ in 0..5000 {
        if read(io, STATUS)? & (DONE | ACTIVE) == DONE {
            return Ok(());
        }
        if timer.now().wrapping_sub(start) >= 250_000 {
            break;
        }
        if !timer.delay(50) {
            return Err(Error::Timer(group));
        }
    }
    Err(Error::Timeout(group))
}

/// Calibrate both groups before enabling either DSI host.
pub fn calibrate(
    mipi: &mut impl Registers,
    a: &mut impl Registers,
    b: &mut impl Registers,
    timer: &impl Timer,
) -> Result<(), Error> {
    check_host(a, Group::A)?;
    check_host(b, Group::B)?;
    check_engine(mipi)?;
    for reg in PADS {
        if read(mipi, reg)? & (SELECT | OVERRIDE) != 0 {
            return Err(Error::Busy);
        }
    }
    power_bias(mipi)?;
    prepare_pads(a, Group::A)?;
    run(mipi, timer, Group::A)?;
    check_host(b, Group::B)?;
    prepare_pads(b, Group::B)?;
    run(mipi, timer, Group::B)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Clock {
        us: Cell<u32>,
        stalled: bool,
    }

    impl Default for Clock {
        fn default() -> Self {
            Self {
                us: Cell::new(u32::MAX - 60),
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
        regs: [Cell<u32>; 0x54],
        writes: Cell<u32>,
        starts: Cell<usize>,
        ignore: Option<usize>,
        completion: [u32; 2],
    }

    impl Default for Bank {
        fn default() -> Self {
            Self {
                regs: [const { Cell::new(0) }; 0x54],
                writes: Cell::new(0),
                starts: Cell::new(0),
                ignore: None,
                completion: [0x3001_0000, 0x00c1_0000],
            }
        }
    }

    impl Registers for Bank {
        fn read(&self, reg: usize) -> u32 {
            self.regs[reg / 4].get()
        }

        fn write(&self, reg: usize, value: u32) {
            self.writes.set(self.writes.get() + 1);
            if self.ignore == Some(reg) {
                return;
            }
            if reg == 0x08 {
                self.regs[2].set(self.read(reg) & !value);
            } else if reg == 0 && value & 1 != 0 {
                let pass = self.starts.get();
                assert_eq!(value, 0x2a00_0011);
                assert_eq!(self.read(0x08), 0);
                let mut selected = 0;
                for reg in PADS {
                    let expected = match (pass, reg) {
                        (0, 0x38 | 0x3c) | (1, 0x1c | 0x20) => 0x20_0000,
                        (0, 0x64 | 0x68) | (1, 0x6c | 0x70) => 0x20_0102,
                        _ => 0,
                    };
                    assert_eq!(self.read(reg), expected);
                    selected += usize::from(expected != 0);
                }
                assert_eq!(selected, 4);
                self.starts.set(pass + 1);
                self.regs[2].set(self.completion[pass]);
            } else {
                self.regs[reg / 4].set(value);
            }
        }
    }

    #[test]
    fn both_groups_get_fresh_completion_and_bias_remains_powered() {
        let (mut m, mut a, mut b) = (Bank::default(), Bank::default(), Bank::default());
        let timer = Clock::default();
        m.regs[0x16].set(2);
        m.regs[0x17].set(0x0005_0607);
        m.regs[0x18].set(0x0007_0172);
        m.regs[2].set(DONE);
        calibrate(&mut m, &mut a, &mut b, &timer).unwrap();
        assert_eq!(m.starts.get(), 2);
        assert_eq!(timer.now(), 89);
        assert_eq!(m.read(0x58), 1);
        assert_eq!(m.read(0x5c), 0x0005_0307);
        assert_eq!(m.read(0x60), 0x100);
        for host in [a, b] {
            assert_eq!(host.writes.get(), 5);
            assert_eq!(host.read(0x140), 0x77110);
            assert_eq!(host.read(0x144), 0x3333);
        }
    }

    #[test]
    fn preflight_fails_before_writes_to_either_host_or_shared_pads() {
        for (host, reg, value, error) in [
            (true, 0x0b, 1, Error::HostActive(Group::B)),
            (true, 0x10, 0x3032, Error::HostActive(Group::B)),
            (true, 0x13, 2, Error::HostActive(Group::B)),
            (true, 0x53, 1, Error::HostActive(Group::B)),
            (true, 0x4b, u32::MAX, Error::Unavailable),
            (false, 0, AUTO, Error::Busy),
            (false, 2, ACTIVE, Error::Busy),
            (false, 7, SELECT, Error::Busy),
            (false, 0x1c, OVERRIDE, Error::Busy),
            (false, 0x18, u32::MAX, Error::Unavailable),
        ] {
            let (mut m, mut a, mut b) = (Bank::default(), Bank::default(), Bank::default());
            let bank = if host { &b } else { &m };
            bank.regs[reg].set(value);
            let result = calibrate(&mut m, &mut a, &mut b, &Clock::default());
            assert_eq!(result, Err(error));
            assert_eq!(m.writes.get() + a.writes.get() + b.writes.get(), 0);
        }
    }

    #[test]
    fn stale_status_timeouts_and_lost_pad_writes_stop_the_pair() {
        for (ignored, first, expected, starts) in [
            (Some(0x08), DONE, Error::StaleStatus(Group::B), 1),
            (Some(0x70), DONE, Error::Selection(Group::B), 1),
            (Some(0x38), DONE, Error::Selection(Group::A), 0),
            (None, ACTIVE | DONE, Error::Timeout(Group::A), 1),
            (None, 0, Error::Timeout(Group::A), 1),
            (None, DONE, Error::Timeout(Group::B), 2),
        ] {
            let mut m = Bank {
                ignore: ignored,
                completion: [first, ACTIVE],
                ..Bank::default()
            };
            let (mut a, mut b) = (Bank::default(), Bank::default());
            let result = calibrate(&mut m, &mut a, &mut b, &Clock::default());
            assert_eq!(result, Err(expected));
            assert_eq!(m.starts.get(), starts);
        }
    }

    #[test]
    fn a_dropped_second_host_write_fails_after_one_calibration() {
        let (mut m, mut a) = (Bank::default(), Bank::default());
        let mut b = Bank {
            ignore: Some(0x140),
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
