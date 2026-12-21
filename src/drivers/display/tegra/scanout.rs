//! Adopt a running linear, unscaled window A and switch it at a frame boundary.
use super::{BACKGROUND, Display, ENABLE, HEADER, OPTIONS, WINDOW_A, active, commit, window};
use crate::{
    boot::framebuffer::{Framebuffer, PixelFormat},
    drivers::{Registers, Timer, display::Frame},
};

const GENERAL_AND_A: u32 = 3;

#[derive(Default)]
pub struct Presentation {
    pub address: u32,
    pub position: u32,
    pub size: u32,
    pub restored: bool,
    pub stage: u32,
    pub render_us: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Window {
    position: u32,
    size: u32,
    prescaled: u32,
    stride: u32,
    address: u32,
}

/// Keeps the frame alive across storage. A successful retirement is the
/// only way to reuse the frame unless the next stage reserves it.
#[must_use]
pub struct Scanout<'a> {
    original: Window,
    visible: Window,
    fullscreen: bool,
    frame: Frame<'a>,
}

impl Scanout<'_> {
    /// Only a complete, verified linear surface can be passed to another owner.
    pub fn framebuffer(&self) -> Option<Framebuffer> {
        self.fullscreen.then_some(Framebuffer {
            address: self.visible.address,
            width: self.frame.width,
            height: self.frame.height,
            stride: self.visible.stride,
            format: PixelFormat::Rgba8888,
        })
    }
}

impl Window {
    fn position(mode: u32, width: u32, height: u32, top: u16) -> Option<u32> {
        let x = (mode & 0xffff).checked_sub(width)? / 2;
        let y = u32::from(top);
        (y.checked_add(height)? <= mode >> 16).then_some(y << 16 | x)
    }

    fn place(frame: &Frame<'_>, mode: u32, top: u16) -> Option<Self> {
        let width = u32::from(frame.width);
        let height = u32::from(frame.height);
        let position = Self::position(mode, width, height, top)?;
        let stride = PixelFormat::Rgba8888.row_bytes(frame.width);
        if stride >= 0x8000 || !stride.is_multiple_of(64) {
            return None;
        }
        Some(Self {
            position,
            size: height << 16 | width,
            prescaled: height << 16 | stride,
            stride,
            address: frame.address()?,
        })
    }

    fn registers(self) -> [(usize, u32); 5] {
        [
            (window::POSITION, self.position),
            (window::SIZE, self.size),
            (window::PRESCALED_SIZE, self.prescaled),
            (window::LINE_STRIDE, self.stride),
            (window::START_ADDR, self.address),
        ]
    }

    fn program(self, dc: &impl Registers) {
        for (reg, value) in self.registers() {
            dc.write(4 * reg, value);
        }
    }

    fn matches(self, dc: &impl Registers) -> bool {
        self.registers()
            .into_iter()
            .all(|(reg, value)| active(dc, 4 * reg) == value)
    }
}

impl<R: Registers, T: Timer> Display<'_, R, T> {
    /// Require the firmware's opaque RGBA8 layout. Read both banks so a
    /// pending geometry or address change is never applied by our commit.
    fn adopt(&mut self, expected: u32) -> Option<Window> {
        let dc = &*self.io;
        if !self.continuous() || active(dc, BACKGROUND) != 0 || dc.read(BACKGROUND) != 0 {
            return None;
        }
        for selector in [window::SELECT_B, window::SELECT_C] {
            dc.write(HEADER, selector);
            if active(dc, OPTIONS) & ENABLE != 0 || dc.read(OPTIONS) & ENABLE != 0 {
                return None;
            }
        }
        dc.write(HEADER, window::SELECT_A);
        let state = WINDOW_A.map(|reg| active(dc, 4 * reg));
        if state != WINDOW_A.map(|reg| dc.read(4 * reg)) {
            return None;
        }
        let stride = PixelFormat::Rgba8888.row_bytes(self.mode as u16);
        let prescaled = (self.mode & 0xffff_0000) | stride;
        // No rotation, swapping, tiling, high address bits or source offsets.
        // Ignore the unused UV stride and block height for pitched RGBA.
        if state[..9]
            != [
                ENABLE,
                0,
                13,
                0,
                self.mode,
                prescaled,
                0x800,
                0x800,
                0x1000_1000,
            ]
            || state[9] & 0xffff != stride
            || state[10..14] != [1 << 24, expected, 0, 0]
            || state[14] & 3 != 0
            || state[15] != 0
        {
            return None;
        }
        Some(Window {
            position: 0,
            size: self.mode,
            prescaled,
            stride: state[9],
            address: expected,
        })
    }

    /// A failed activation must still return to a confirmed safe window.
    pub fn present<'a>(
        &mut self,
        expected: u32,
        top: u16,
        render: impl FnOnce() -> Option<Frame<'a>>,
    ) -> (Presentation, Option<Scanout<'a>>) {
        let mut result = Presentation::default();
        let header = self.io.read(HEADER);
        let mut live = None;
        let timer = self.timer;
        let timed_render = || {
            let start = timer.now();
            let frame = render()?;
            result.render_us = timer.now().wrapping_sub(start);
            Some(frame)
        };
        if let Some(original) = self.adopt(expected)
            && let Some(frame) = timed_render()
            && let Some(logo) = Window::place(&frame, self.mode, top)
        {
            let dc = &*self.io;
            result.address = logo.address;
            result.position = logo.position;
            result.size = logo.size;
            result.stage = 1;
            logo.program(dc);
            if commit(dc, self.timer, GENERAL_AND_A) && logo.matches(dc) {
                result.stage = 2;
                // Confirm the complete hardware layout at the frame boundary.
                // Keep the DMA loan for normal retirement even if this fails.
                let fullscreen = logo.size == self.mode && self.adopt(logo.address) == Some(logo);
                live = Some(Scanout {
                    fullscreen,
                    original,
                    visible: logo,
                    frame,
                });
            } else {
                result.restored = self.restore(original);
            }
        }
        self.io.write(HEADER, header);
        (result, live)
    }

    fn restore(&self, original: Window) -> bool {
        let dc = &*self.io;
        (0..2).any(|_| {
            original.program(dc);
            commit(dc, self.timer, GENERAL_AND_A) && original.matches(dc)
        })
    }

    /// The standalone visual probe deliberately restores the firmware image.
    pub fn probe(&self, live: Scanout<'_>, result: &mut Presentation) {
        let dc = &*self.io;
        let header = dc.read(HEADER);
        dc.write(HEADER, window::SELECT_A);
        if (0..300).all(|_| self.timer.delay(10_000)) {
            result.stage = 3;
        }
        result.restored = self.restore(live.original);
        dc.write(HEADER, header);
    }

    /// Retire the borrowed window in a single frame-boundary update.
    /// Restore its geometry *disabled*, leaving only the black background.
    pub fn retire(&self, live: Scanout<'_>) -> bool {
        let dc = &*self.io;
        if !self.continuous() || active(dc, BACKGROUND) != 0 || dc.read(BACKGROUND) != 0 {
            return false;
        }
        let header = dc.read(HEADER);
        dc.write(HEADER, window::SELECT_A);
        let released = live.visible.matches(dc)
            && active(dc, OPTIONS) == ENABLE
            && dc.read(OPTIONS) == ENABLE
            && (0..2).any(|_| {
                dc.write(OPTIONS, 0);
                live.original.program(dc);
                commit(dc, self.timer, GENERAL_AND_A)
                    && active(dc, OPTIONS) == 0
                    && dc.read(OPTIONS) == 0
                    && live.original.matches(dc)
            });
        dc.write(HEADER, header);
        released
    }
}

#[cfg(test)]
mod tests {
    use super::Window;

    #[test]
    fn placement_must_fit_the_active_area() {
        let mode = (12 << 16) | 24;
        assert_eq!(Window::position(mode, 16, 8, 4), Some((4 << 16) | 4));
        assert_eq!(Window::position(mode, 16, 8, 5), None);
        assert_eq!(Window::position(mode, 16, 8, u16::MAX), None);
        assert_eq!(Window::position(mode, 25, 8, 0), None);
    }
}
