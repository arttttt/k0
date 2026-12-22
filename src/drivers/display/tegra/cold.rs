//! One frame on an exclusively owned, freshly reset Tegra124 head.
//! The caller owns a DC-visible, contiguous, coherent physical allocation
//! until STOP and window disable have been confirmed in the active bank.
use super::{
    ACCESS, ACTIVATE, CMD, DSI, HEADER, Mode, OPTIONS, OUT, POWER, active, commit,
    state::WindowState, window,
};
use crate::drivers::{Registers, Timer, display::Frame};

const STATUS: usize = 4 * 0x037;
const MASK: usize = 4 * 0x038;
const EVENTS: usize = 4 * 0x039;
const FRAME_END: u32 = 1 << 1;
const FAULT: u32 = (1 << 8) | (1 << 14);
const WATCH: u32 = FRAME_END | FAULT;
const GENERAL_AND_A: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Layout,
    Occupied,
    Activate,
    Frame,
    Light,
    /// Brightness could not be cleared. Preserve video, clocks and frame.
    LightUnconfirmed,
    /// Keep the frame reserved and clocks running. The owner must recover.
    StopUnconfirmed,
}

/// Result of the board's first-frame callback. It must leave the external
/// light off, or explicitly tell the caller it cannot confirm that.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Light {
    Off,
    FailedOff,
    Unknown,
}

/// A fresh frame was observed on this head. The event stays latched
/// during the callback, so the light owner can check it again after EN.
pub struct FrameEnd<'a, R>(&'a R);

impl<R: Registers> FrameEnd<'_, R> {
    pub fn confirmed(&self) -> bool {
        self.0.read(STATUS) & WATCH == FRAME_END
    }
}

/// Call after verifying the active bank on an exclusively owned DC.
/// A stale event, timeout or underflow cannot produce a FrameEnd.
pub fn after_frame<R: Registers>(
    dc: &R,
    timer: &impl Timer,
    on_frame: impl FnOnce(FrameEnd<'_, R>) -> Light,
) -> Result<Light, Error> {
    dc.write(STATUS, FRAME_END);
    if dc.read(STATUS) & WATCH != 0 || !timer.wait(|| dc.read(STATUS) & WATCH != 0) {
        return Err(Error::Frame);
    }
    let frame = FrameEnd(dc);
    if !frame.confirmed() {
        return Err(Error::Frame);
    }
    Ok(on_frame(frame))
}

fn pack(horizontal: u16, vertical: u16) -> u32 {
    u32::from(vertical) << 16 | u32::from(horizontal)
}

struct Setup {
    mode: Mode,
    shift: u8,
    window: WindowState,
}

impl Setup {
    fn new(mode: Mode, shift: u8, width: u16, height: u16, base: u32) -> Option<Self> {
        let x = mode.width.checked_sub(width)? / 2;
        let y = mode.height.checked_sub(height)? / 2;
        let stride = width.checked_mul(4)?;
        base.checked_add(u32::from(stride) * u32::from(height))?;
        let fields = [
            mode.width,
            mode.height,
            mode.hfront,
            mode.hsync,
            mode.hback,
            mode.vfront,
            mode.vsync,
            mode.vback,
        ];
        if fields.iter().any(|&v| !(1..=0x1fff).contains(&v))
            || width == 0
            || height == 0
            || stride >= 0x8000
            || !stride.is_multiple_of(64)
            || base == 0
            || !base.is_multiple_of(256)
        {
            return None;
        }
        // Same opaque linear RGBA8 window format as the inherited path.
        let window =
            WindowState::linear_rgba(pack(x, y), pack(width, height), u32::from(stride), base);
        Some(Self {
            mode,
            shift,
            window,
        })
    }

    fn timings(&self) -> [(usize, u32); 12] {
        let m = self.mode;
        [
            (0x405, 0),
            (0x406, pack(1, 1)),
            (0x407, pack(m.hsync, m.vsync)),
            (0x408, pack(m.hback, m.vback)),
            (0x409, pack(m.width, m.height)),
            (0x40a, pack(m.hfront, m.vfront)),
            (0x42e, u32::from(self.shift)),
            (0x430, 8), // BASE888
            (0x4e4, 0),
            (0x036, 0x0005_0155),
            (0x402, DSI),
            (0x032, 0x20),
        ]
    }
}

/// Check this before enabling video on the hosts and again before committing.
/// A stopped head by itself cannot establish ownership.
pub fn idle(dc: &impl Registers) -> bool {
    if [ACCESS, ACTIVATE, HEADER, MASK, CMD, POWER, OUT]
        .iter()
        .any(|&reg| dc.read(reg) != 0)
        || dc.read(STATUS) & WATCH != 0
        || dc.read(EVENTS) & !1 != 0
        || [CMD, POWER, OUT].iter().any(|&reg| active(dc, reg) != 0)
    {
        return false;
    }
    let empty = window::SELECTORS.into_iter().all(|selector| {
        dc.write(HEADER, selector);
        dc.read(OPTIONS) == 0 && active(dc, OPTIONS) == 0
    });
    dc.write(HEADER, 0);
    empty
}

/// A failed presentation can still own the head and the scanout memory.
/// The caller retains the original frame and controller until stop succeeds.
pub enum Failure<'a, R> {
    NoPendingStop(Error),
    Pending(PendingStop<'a, R>),
}

#[must_use = "retain the DC and frame until stop is confirmed"]
pub struct PendingStop<'a, R> {
    dc: &'a R,
    events: u32,
    pub cause: Error,
    pub presentation_error: Option<Error>,
}

impl<'a, R: Registers> PendingStop<'a, R> {
    /// The callback must confirm the same light session is now dark.
    /// Keep ownership if confirmation fails or a commit is still pending.
    /// Success returns the original presentation error, if any.
    pub fn retry(
        mut self,
        timer: &impl Timer,
        dark: impl FnOnce() -> bool,
    ) -> Result<Option<Error>, Self> {
        if !dark() {
            return Err(self);
        }
        self.cause = Error::StopUnconfirmed;
        if !timer.wait(|| self.dc.read(ACTIVATE) == 0) || stop(self.dc, timer, self.events).is_err()
        {
            return Err(self);
        }
        Ok(self.presentation_error)
    }
}

/// The pair must be in video mode. Call the light owner only after a fresh
/// frame end. StopUnconfirmed and LightUnconfirmed prohibit reuse of RAM.
pub fn present<'a, R: Registers>(
    dc: &'a mut R,
    timer: &impl Timer,
    mode: Mode,
    shift: u8,
    frame: &'a Frame<'_>,
    on_frame: impl FnOnce(FrameEnd<'_, R>) -> Light,
) -> Result<(), Failure<'a, R>> {
    let setup = Setup::new(
        mode,
        shift,
        frame.width,
        frame.height,
        frame
            .address()
            .ok_or(Failure::NoPendingStop(Error::Layout))?,
    )
    .ok_or(Failure::NoPendingStop(Error::Layout))?;
    run(dc, timer, setup, on_frame)
}

fn run<'a, R: Registers>(
    dc: &'a R,
    timer: &impl Timer,
    setup: Setup,
    on_frame: impl FnOnce(FrameEnd<'_, R>) -> Light,
) -> Result<(), Failure<'a, R>> {
    if !idle(dc) {
        return Err(Failure::NoPendingStop(Error::Occupied));
    }
    let events = dc.read(EVENTS);
    let pending = |cause, presentation_error| {
        Failure::Pending(PendingStop {
            dc,
            events,
            cause,
            presentation_error,
        })
    };
    dc.write(HEADER, window::SELECT_A);
    dc.write(EVENTS, events | WATCH);
    for (reg, value) in setup.window.registers() {
        dc.write(4 * reg, value);
    }
    for (reg, value) in setup.timings() {
        dc.write(4 * reg, value);
    }
    let latched = commit(dc, timer, GENERAL_AND_A)
        && setup
            .window
            .registers()
            .into_iter()
            .all(|(reg, value)| active(dc, 4 * reg) == value)
        && setup
            .timings()
            .into_iter()
            .all(|(reg, value)| active(dc, 4 * reg) == value);
    let result = if !latched {
        Err(Error::Activate)
    } else {
        match after_frame(dc, timer, on_frame) {
            Err(error) => Err(error),
            Ok(Light::Unknown) => {
                return Err(pending(
                    Error::LightUnconfirmed,
                    Some(Error::LightUnconfirmed),
                ));
            }
            Ok(Light::FailedOff) => Err(Error::Light),
            Ok(Light::Off) if dc.read(STATUS) & FAULT != 0 => Err(Error::Frame),
            Ok(Light::Off) => Ok(()),
        }
    };
    stop(dc, timer, events).map_err(|error| pending(error, result.err()))?;
    result.map_err(Failure::NoPendingStop)
}

fn stop(dc: &impl Registers, timer: &impl Timer, events: u32) -> Result<(), Error> {
    dc.write(CMD, 0);
    dc.write(OPTIONS, 0);
    dc.write(OUT, 0);
    if !commit(dc, timer, GENERAL_AND_A)
        || [CMD, OPTIONS, OUT].iter().any(|&reg| active(dc, reg) != 0)
    {
        return Err(Error::StopUnconfirmed);
    }
    dc.write(POWER, 0);
    if !commit(dc, timer, 1) || active(dc, POWER) != 0 {
        return Err(Error::StopUnconfirmed);
    }
    dc.write(STATUS, WATCH);
    dc.write(EVENTS, events);
    dc.write(HEADER, 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::{Cell, RefCell};

    struct Tick(Cell<u32>);
    impl Timer for Tick {
        fn now(&self) -> u32 {
            self.0.set(self.0.get().wrapping_add(10_000));
            self.0.get()
        }
    }

    #[derive(PartialEq, Eq, Clone, Copy)]
    enum Case {
        Normal,
        Occupied,
        LostWindow,
        Stale,
        Underflow,
        StopTimeout,
    }

    struct Dc {
        active: RefCell<[u32; 0x810]>,
        shadow: RefCell<[u32; 0x810]>,
        frame: Cell<u32>,
        case: Case,
        stalled_commit: Cell<Option<u32>>,
    }

    impl Registers for Dc {
        fn read(&self, reg: usize) -> u32 {
            let shadow = self.shadow.borrow();
            if reg == STATUS && self.frame.get() > 0 {
                let t = self.frame.get();
                self.frame.set(t + 1);
                return match self.case {
                    Case::Stale => FRAME_END,
                    Case::Underflow => FRAME_END | (1 << 8),
                    _ if t > 1 => FRAME_END,
                    _ => 0,
                };
            }
            if shadow[ACCESS / 4] == 1 {
                self.active.borrow()[reg / 4]
            } else {
                shadow[reg / 4]
            }
        }

        fn write(&self, reg: usize, value: u32) {
            let mut s = self.shadow.borrow_mut();
            if reg == STATUS {
                if value == FRAME_END {
                    self.frame.set(1);
                }
                return;
            }
            if reg == ACTIVATE && value < 256 {
                assert_eq!(s[reg / 4], value << 8);
                if s[CMD / 4] == 0 && self.stalled_commit.get() == Some(value) {
                    s[reg / 4] = value;
                    return;
                }
                s[reg / 4] = 0;
                let mut a = self.active.borrow_mut();
                a.copy_from_slice(&s[..]);
                if self.case == Case::LostWindow {
                    a[0x800] = 0;
                }
            } else {
                s[reg / 4] = value;
            }
        }
    }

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

    #[test]
    fn failed_stop_preserves_frame_fault_through_repeated_cleanup() {
        const GENERAL: u32 = 1;
        const ORIGINAL_EVENTS: u32 = 1;
        for mask in [GENERAL_AND_A, GENERAL] {
            for (case, expected) in [(Case::Normal, None), (Case::Underflow, Some(Error::Frame))] {
                let dc = Dc {
                    active: RefCell::new([0; 0x810]),
                    shadow: RefCell::new([0; 0x810]),
                    frame: Cell::new(0),
                    case,
                    stalled_commit: Cell::new(Some(mask)),
                };
                dc.write(EVENTS, ORIGINAL_EVENTS);
                let timer = Tick(Cell::new(0));
                let setup = Setup::new(MODE, 1, 512, 256, 0x8400_0000).unwrap();
                let Err(Failure::Pending(pending)) = run(&dc, &timer, setup, |_| Light::Off) else {
                    panic!("expected stop timeout")
                };
                assert_eq!(pending.cause, Error::StopUnconfirmed);
                assert_eq!(pending.presentation_error, expected);
                let pending = pending.retry(&timer, || true).err().unwrap();
                assert_eq!(dc.active.borrow()[OPTIONS / 4] != 0, mask == GENERAL_AND_A);
                assert_ne!(dc.active.borrow()[POWER / 4], 0);
                dc.stalled_commit.set(None);
                dc.shadow.borrow_mut()[ACTIVATE / 4] = 0;
                assert_eq!(pending.retry(&timer, || true).ok(), Some(expected));
                assert_eq!(dc.active.borrow()[OPTIONS / 4], 0);
                assert_eq!(dc.active.borrow()[POWER / 4], 0);
                assert_eq!(dc.read(EVENTS), ORIGINAL_EVENTS);
                assert_eq!(dc.read(HEADER), 0);
            }
        }
    }

    #[test]
    fn verify_frame_then_light_then_stop_before_releasing_ram() {
        use Case::*;
        for (case, light, expected, called) in [
            (Normal, Light::Off, Ok(()), true),
            (Occupied, Light::Off, Err(Error::Occupied), false),
            (LostWindow, Light::Off, Err(Error::Activate), false),
            (Stale, Light::Off, Err(Error::Frame), false),
            (Underflow, Light::Off, Err(Error::Frame), false),
            (StopTimeout, Light::Off, Err(Error::StopUnconfirmed), true),
            (Normal, Light::FailedOff, Err(Error::Light), true),
            (Normal, Light::Unknown, Err(Error::LightUnconfirmed), true),
        ] {
            let dc = Dc {
                active: RefCell::new([0; 0x810]),
                shadow: RefCell::new([0; 0x810]),
                frame: Cell::new(0),
                case,
                stalled_commit: Cell::new((case == Case::StopTimeout).then_some(GENERAL_AND_A)),
            };
            if case == Occupied {
                dc.active.borrow_mut()[CMD / 4] = 0x20;
            }
            let setup = Setup::new(MODE, 1, 512, 256, 0x8400_0000).unwrap();
            let mut seen = false;
            let result = run(&dc, &Tick(Cell::new(0)), setup, |frame| {
                assert!(frame.confirmed());
                seen = true;
                let a = dc.active.borrow();
                assert_eq!(a[0x409], 0x0800_0600);
                // Independent register image for a centered 512 x 256 surface.
                const EXPECTED_WINDOW: [(usize, u32); 16] = [
                    (0x700, 0x4000_0000),
                    (0x701, 0),
                    (0x703, 13),
                    (0x704, 0x0380_0200),
                    (0x705, 0x0100_0200),
                    (0x706, 0x0100_0800),
                    (0x707, 0x800),
                    (0x708, 0x800),
                    (0x709, 0x1000_1000),
                    (0x70a, 2048),
                    (0x716, 0x0100_0000),
                    (0x800, 0x8400_0000),
                    (0x806, 0),
                    (0x808, 0),
                    (0x80b, 0),
                    (0x80d, 0),
                ];
                for (reg, expected) in EXPECTED_WINDOW {
                    assert_eq!(a[reg], expected, "window register {reg:#x}");
                }
                assert_eq!(a[CMD / 4], 0x20);
                light
            });
            let result = result.map_err(|failure| match failure {
                Failure::NoPendingStop(error) => error,
                Failure::Pending(pending) => pending.cause,
            });
            assert_eq!(result, expected);
            assert_eq!(called, seen);
            let held = case == StopTimeout || light == Light::Unknown;
            assert_eq!(dc.active.borrow()[OPTIONS / 4] != 0, held);
            if !held && case != Occupied {
                assert_eq!(dc.active.borrow()[CMD / 4], 0);
                assert_eq!(dc.active.borrow()[OUT / 4], 0);
                assert_eq!(dc.active.borrow()[POWER / 4], 0);
            }
        }
    }
}
