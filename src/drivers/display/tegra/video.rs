//! Tegra124 DC A to two four-lane DSI hosts in RGB888 sync-event mode.
//! The caller owns both hosts and keeps DC stopped and disconnected during
//! either transition. Matching register values alone cannot grant ownership.
//! Keep the clocks and supplies active on failure until both hosts are safe.
use super::{
    Mode,
    command::{self, Commands, Link},
    dsi::host::{self, HOST, IDLE, TALLY, TRIGGER},
    dsi::{self, CONTROL, GANGED, POWER, RGB888_FOUR_LANES, SIZE, START, STATUS, VIDEO},
};
use crate::drivers::{Registers, Timer};

// DSI word offsets.
const SOL: usize = 0x11;
const THRESHOLD: usize = 0x12;
const SEQUENCE: usize = 0x23;
const LENGTH: usize = 0x34;

// Each enabled 10-bit slot specifies the data type and a length index.
const fn packet(id: u32, length: u32) -> u32 {
    (1 << 9) | (id << 3) | length
}

const END_LP: u32 = (1 << 30) | (packet(0x08, 7) << 10);
const VSYNC: u32 = packet(0x01, 0) | END_LP;
const HSYNC: u32 = packet(0x21, 0) | END_LP;
const PIXELS: u32 = packet(0x21, 0) | (packet(0x19, 2) << 10) | (packet(0x3e, 3) << 20);
const BLANK: u32 = packet(0x19, 4);
const EVENTS: [u32; 12] = [
    VSYNC, 0, HSYNC, 0, HSYNC, 0, PIXELS, BLANK, HSYNC, 0, PIXELS, BLANK,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Mode,
    Command(command::Error),
    State(Link),
    Register(Link, usize),
    Idle(Link),
    Timer(Link),
}

struct Plan {
    half: u32,
    delay: u32,
    lengths: [u32; 4],
}

impl Plan {
    fn new(mode: Mode) -> Result<Self, Error> {
        // Match the head's 13-bit timing fields and require an exact
        // split of all horizontal RGB888 byte counts between the hosts.
        let horizontal = [mode.width, mode.hsync, mode.hback, mode.hfront];
        let vertical = [mode.height, mode.vsync, mode.vback, mode.vfront];
        if horizontal
            .iter()
            .chain(&vertical)
            .any(|n| !(1..=0x1fff).contains(n))
            || horizontal.iter().any(|n| !n.is_multiple_of(2))
        {
            return Err(Error::Mode);
        }
        let [active, sync, back, front] = horizontal.map(|n| u32::from(n) * 3 / 2);
        // Sync events fold HSW into HBP before subtracting packet overhead.
        let hsw = sync.checked_sub(10).ok_or(Error::Mode)?;
        let hbp = (back + sync).checked_sub(14).ok_or(Error::Mode)?;
        let hfp = front.checked_sub(8).ok_or(Error::Mode)?;

        // Eight lanes across the pair. DC pipeline delay is ten pixels
        // plus six FIFO cycles and the Tegra ganged-mode margin of 20.
        let line = (2 * (active + sync + back + front)).div_ceil(8);
        let delay = line - line.div_ceil(2) + (10u32 * 3).div_ceil(8) + 6 + 20;
        Ok(Self {
            half: u32::from(mode.width / 2),
            delay,
            lengths: [hsw << 16, active << 16 | hbp, hfp, 0x0f0f_0000],
        })
    }

    fn registers(&self, link: Link) -> impl Iterator<Item = (usize, u32)> {
        let start = if link == Link::A { 0 } else { self.half };
        [
            (THRESHOLD, 1920),
            (HOST, 1 << 5),
            (SOL, self.delay),
            (START, start),
            (SIZE, dsi::half_widths(self.half)),
        ]
        .into_iter()
        .chain((SEQUENCE..).zip(EVENTS))
        .chain((LENGTH..).zip(self.lengths))
    }

    fn stage(&self, io: &impl Registers, link: Link) -> Result<(), Error> {
        write(io, link, CONTROL, RGB888_FOUR_LANES)?;
        for (reg, value) in self.registers(link) {
            write(io, link, reg, value)?;
        }
        Ok(())
    }

    fn verify(&self, io: &impl Registers, link: Link) -> Result<(), Error> {
        if io.read(4 * POWER) != dsi::POWER_ENABLE
            || io.read(4 * CONTROL) != VIDEO
            || io.read(4 * GANGED) != dsi::GANGED_ENABLE
            || io.read(4 * TRIGGER) != 0
            || io.read(4 * STATUS) & (dsi::FIFO_FAULT | host::RX_COUNT) != 0
            || io.read(4 * TALLY) & host::TIMEOUT_COUNTERS != 0
        {
            return Err(Error::State(link));
        }
        for (reg, value) in self.registers(link) {
            if io.read(4 * reg) != value {
                return Err(Error::Register(link, reg));
            }
        }
        Ok(())
    }
}

fn write(io: &impl Registers, link: Link, reg: usize, value: u32) -> Result<(), Error> {
    io.write(4 * reg, value);
    if io.read(4 * reg) != value {
        return Err(Error::Register(link, reg));
    }
    Ok(())
}

/// Call after successful panel commands and before enabling DC scanout.
/// Both tables and split boundaries must latch before either VIDEO_EN.
pub fn start(
    a: &mut impl Registers,
    b: &mut impl Registers,
    timer: &impl Timer,
    mode: Mode,
) -> Result<(), Error> {
    let plan = Plan::new(mode)?;
    Commands::new(a, b, timer).map_err(Error::Command)?;
    plan.stage(a, Link::A)?;
    plan.stage(b, Link::B)?;
    write(a, Link::A, GANGED, dsi::GANGED_ENABLE)?;
    write(b, Link::B, GANGED, dsi::GANGED_ENABLE)?;
    write(a, Link::A, CONTROL, VIDEO)?;
    write(b, Link::B, CONTROL, VIDEO)?;
    plan.verify(a, Link::A)?;
    plan.verify(b, Link::B)
}

fn wait_idle(io: &impl Registers, timer: &impl Timer, link: Link) -> Result<(), Error> {
    if !timer.wait(|| io.read(4 * STATUS) & IDLE != 0)
        || io.read(4 * STATUS) & (IDLE | dsi::FIFO_FAULT | host::RX_COUNT) != IDLE
        || io.read(4 * TRIGGER) != 0
    {
        return Err(Error::Idle(link));
    }
    Ok(())
}

fn restore_lp(io: &impl Registers, timer: &impl Timer, link: Link) -> Result<(), Error> {
    write(io, link, START, 0)?;
    write(io, link, SIZE, 0)?;
    // POWER_CONTROL resets the state machines while keeping PHY timing.
    // The full module reset would destroy the calibrated host setup.
    write(io, link, POWER, 0)?;
    if !timer.delay(host::RESET_HOLD_US) {
        return Err(Error::Timer(link));
    }
    write(io, link, POWER, dsi::POWER_ENABLE)?;
    if !timer.delay(host::HOST_SETTLE_US) {
        return Err(Error::Timer(link));
    }
    io.write(4 * HOST, host::CRC_RESET | host::LP_WRITE);
    write(io, link, CONTROL, dsi::HOST_ENABLE)?;
    wait_idle(io, timer, link)
}

/// Only for a pair started by this session, after active-bank DC STOP
/// and route removal have both been confirmed. Both hosts must drain
/// before either can be reset. Success allows LP shutdown commands.
pub fn stop(
    a: &mut impl Registers,
    b: &mut impl Registers,
    timer: &impl Timer,
    mode: Mode,
) -> Result<(), Error> {
    let plan = Plan::new(mode)?;
    plan.verify(a, Link::A)?;
    plan.verify(b, Link::B)?;
    write(a, Link::A, CONTROL, RGB888_FOUR_LANES)?;
    write(b, Link::B, CONTROL, RGB888_FOUR_LANES)?;
    wait_idle(a, timer, Link::A)?;
    wait_idle(b, timer, Link::B)?;
    write(b, Link::B, GANGED, 0)?;
    write(a, Link::A, GANGED, 0)?;
    restore_lp(a, timer, Link::A)?;
    restore_lp(b, timer, Link::B)?;
    Commands::new(a, b, timer).map_err(Error::Command)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    const MODE: Mode = Mode {
        width: 1536,
        height: 2048,
        hfront: 136,
        hsync: 28,
        hback: 28,
        vfront: 14,
        vsync: 8,
        vback: 2,
    };

    #[derive(Default)]
    struct Clock(Cell<u32>);
    impl Timer for Clock {
        fn now(&self) -> u32 {
            self.0.set(self.0.get() + 100);
            self.0.get()
        }
    }

    struct Host {
        regs: [Cell<u32>; 0x56],
        writes: Cell<u32>,
        resets: Cell<u32>,
        ignore: Option<usize>,
    }

    impl Default for Host {
        fn default() -> Self {
            let regs = [const { Cell::new(0) }; 0x56];
            regs[0x0b].set(1);
            regs[0x0f].set(0x2003);
            regs[0x10].set(1);
            regs[0x15].set(0x400);
            Self {
                regs,
                writes: Cell::new(0),
                resets: Cell::new(0),
                ignore: None,
            }
        }
    }

    impl Registers for Host {
        fn read(&self, offset: usize) -> u32 {
            self.regs[offset / 4].get()
        }

        fn write(&self, offset: usize, value: u32) {
            self.writes.set(self.writes.get() + 1);
            let reg = offset / 4;
            if self.ignore == Some(reg) {
                return;
            }
            if reg == 0x0b && value == 0 {
                assert_eq!(self.regs[0x15].get(), 0x400);
                assert_eq!(self.regs[0x53].get(), 0);
                assert_eq!(self.regs[0x10].get() & 2, 0);
                self.resets.set(self.resets.get() + 1);
            }
            self.regs[reg].set(value);
        }
    }

    #[test]
    fn both_halves_use_sync_events_and_return_to_lp() {
        let (mut a, mut b, clock) = (Host::default(), Host::default(), Clock::default());
        start(&mut a, &mut b, &clock, MODE).unwrap();
        for (host, x) in [(&a, 0), (&b, 768)] {
            let words = |i: usize| host.regs[i].get();
            assert_eq!(words(0x10), 0x3032);
            assert_eq!(words(0x11), 354);
            assert_eq!(words(0x12), 1920);
            assert_eq!(words(0x23), 0x4009_1e08);
            assert_eq!(words(0x25), 0x4009_1f08);
            assert_eq!(words(0x29), 0x3f3b_2b08);
            assert_eq!(words(0x2a), 0x2cc);
            assert_eq!(words(0x34), 32 << 16);
            assert_eq!(words(0x35), 2304 << 16 | 70);
            assert_eq!(words(0x36), 196);
            assert_eq!(words(0x37), 0x0f0f_0000);
            assert_eq!(words(0x54), x);
            assert_eq!(words(0x55), 0x0300_0300);
        }
        stop(&mut a, &mut b, &clock, MODE).unwrap();
        Commands::new(&mut a, &mut b, &clock).unwrap();
        for host in [a, b] {
            assert_eq!(host.resets.get(), 1);
            assert_eq!(host.regs[0x54].get() | host.regs[0x55].get(), 0);
        }
    }

    #[test]
    fn invalid_lengths_or_active_video_never_reprogram_either_host() {
        let (mut a, mut b, clock) = (Host::default(), Host::default(), Clock::default());
        for mode in [
            Mode {
                width: 1535,
                ..MODE
            },
            Mode {
                width: 16384,
                ..MODE
            },
            Mode { hsync: 6, ..MODE },
            Mode { hfront: 4, ..MODE },
            Mode {
                hback: 65534,
                ..MODE
            },
        ] {
            assert_eq!(start(&mut a, &mut b, &clock, mode), Err(Error::Mode));
        }
        b.regs[0x10].set(0x3032);
        assert!(start(&mut a, &mut b, &clock, MODE).is_err());
        assert_eq!(a.writes.get() + b.writes.get(), 0);
    }

    #[test]
    fn a_dropped_packet_length_blocks_video_on_both_hosts() {
        let (mut a, mut b) = (Host::default(), Host::default());
        b.ignore = Some(0x35);
        let result = start(&mut a, &mut b, &Clock::default(), MODE);
        assert_eq!(result, Err(Error::Register(Link::B, 0x35)));
        assert_eq!((a.regs[0x10].get() | b.regs[0x10].get()) & 2, 0);
    }

    #[test]
    fn mismatched_or_stuck_second_host_prevents_reset() {
        let (mut a, mut b, clock) = (Host::default(), Host::default(), Clock::default());
        start(&mut a, &mut b, &clock, MODE).unwrap();
        let before = a.writes.get() + b.writes.get();
        b.regs[0x54].set(0);
        assert!(stop(&mut a, &mut b, &clock, MODE).is_err());
        assert_eq!(a.writes.get() + b.writes.get(), before);
        b.regs[0x54].set(768);
        b.regs[0x15].set(0);
        let result = stop(&mut a, &mut b, &clock, MODE);
        assert_eq!(result, Err(Error::Idle(Link::B)));
        assert_eq!(a.resets.get() + b.resets.get(), 0);
    }
}
