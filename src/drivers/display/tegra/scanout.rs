//! Adopt a running linear, unscaled window A and switch it at a frame boundary.
use super::{BACKGROUND, Display, ENABLE, HEADER, OPTIONS, WINDOW_A, active, commit};
use crate::drivers::{Registers, Timer, display::Frame};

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
        let stride = width * 4;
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

    fn program(self, dc: &impl Registers) {
        dc.write(4 * 0x704, self.position);
        dc.write(4 * 0x705, self.size);
        dc.write(4 * 0x706, self.prescaled);
        dc.write(4 * 0x70a, self.stride);
        dc.write(4 * 0x800, self.address);
    }

    fn matches(self, dc: &impl Registers) -> bool {
        active(dc, 4 * 0x704) == self.position
            && active(dc, 4 * 0x705) == self.size
            && active(dc, 4 * 0x706) == self.prescaled
            && active(dc, 4 * 0x70a) == self.stride
            && active(dc, 4 * 0x800) == self.address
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
        for selector in [0x20, 0x40] {
            dc.write(HEADER, selector);
            if active(dc, OPTIONS) & ENABLE != 0 || dc.read(OPTIONS) & ENABLE != 0 {
                return None;
            }
        }
        dc.write(HEADER, 0x10);
        let state = WINDOW_A.map(|reg| active(dc, 4 * reg));
        if state != WINDOW_A.map(|reg| dc.read(4 * reg)) {
            return None;
        }
        let stride = (self.mode & 0xffff) * 4;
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

    /// The caller must keep the frame reserved until restoration is confirmed.
    pub fn show<'a>(
        &mut self,
        expected: u32,
        top: u16,
        render: impl FnOnce() -> Option<Frame<'a>>,
    ) -> Presentation {
        let mut result = Presentation::default();
        let header = self.io.read(HEADER);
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
                if (0..300).all(|_| self.timer.delay(10_000)) {
                    result.stage = 3;
                }
            }

            // Do not release scanout RAM on the strength of a shadow read.
            for _ in 0..2 {
                original.program(dc);
                if commit(dc, self.timer, GENERAL_AND_A) && original.matches(dc) {
                    result.restored = true;
                    break;
                }
            }
        }
        self.io.write(HEADER, header);
        result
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
