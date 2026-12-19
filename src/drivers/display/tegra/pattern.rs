//! Split-display diagnostic. Orientation and alignment survive RGB swaps.
use crate::drivers::display::Frame;

const WIDTH: u16 = 512;
const HEIGHT: u16 = 256;
const WHITE: [u8; 3] = [255; 3];
const BLACK: [u8; 3] = [0; 3];

// Each light stripe exceeds every dark stripe in all three channels.
const HORIZONTAL: [[u8; 3]; 4] = [
    [255, 176, 176],
    [16, 112, 16],
    [176, 208, 255],
    [96, 16, 96],
];
const VERTICAL: [[u8; 3]; 8] = [
    [16, 48, 80],
    [160, 255, 255],
    [112, 0, 0],
    [176, 255, 176],
    [0, 0, 112],
    [255, 240, 160],
    [0, 96, 96],
    [255, 176, 240],
];

fn color(x: u16, y: u16) -> [u8; 3] {
    let left = x < WIDTH / 2;
    let top = y < HEIGHT / 2;
    let u = x.min(WIDTH - 1 - x);
    let v = y.min(HEIGHT - 1 - y);
    if u.min(v) < 2 {
        return WHITE;
    }
    if u.min(v) < 6 {
        return BLACK;
    }
    if u < 48 && v < 48 {
        let dx = u.abs_diff(26);
        let dy = v.abs_diff(26);
        // Square and ring above, plus and diagonal cross below.
        let mark = match (left, top) {
            (true, true) => dx.max(dy) < 14,
            (false, true) => (64..=196).contains(&(dx * dx + dy * dy)),
            (true, false) => dx.max(dy) < 14 && dx.min(dy) < 4,
            (false, false) => dx.max(dy) < 14 && dx.abs_diff(dy) < 4,
        };
        return if mark { WHITE } else { BLACK };
    }

    // The white-to-black edge falls exactly between columns 255 and 256.
    // The two halves of the diamond expose a vertical offset between links.
    let column = WIDTH / 2 - 1 - u;
    if column < 8 {
        return if left == (column < 4) { WHITE } else { BLACK };
    }
    match column + (HEIGHT / 2 - 1 - v) {
        18..=23 => WHITE,
        0..=17 | 24..=29 => BLACK,
        _ if left => HORIZONTAL[usize::from(y / 64)],
        _ => VERTICAL[usize::from((x - WIDTH / 2) / 32)],
    }
}

/// Render 512 × 256 opaque RGBA8 pixels. Reject any other buffer length
/// before touching the destination.
pub fn pattern(pixels: &mut [u8]) -> Option<Frame<'_>> {
    Frame::render(WIDTH, HEIGHT, pixels, color)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BYTES: usize = 512 * 256 * 4;

    #[test]
    fn exact_size_and_opaque_scanlines() {
        let mut out = std::vec![0x55; BYTES + 1];
        for size in [0, BYTES - 1, BYTES + 1] {
            assert!(pattern(&mut out[..size]).is_none());
            assert!(out.iter().all(|&b| b == 0x55));
        }
        let frame = pattern(&mut out[..BYTES]).unwrap();
        assert_eq!((frame.width, frame.height), (512, 256));
        assert_eq!(out[BYTES], 0x55);
        for (i, pixel) in out[..BYTES].as_chunks::<4>().0.iter().enumerate() {
            let [r, g, b] = color((i % 512) as u16, (i / 512) as u16);
            assert_eq!(*pixel, [r, g, b, 255]);
        }
    }

    #[test]
    fn halves_keep_distinct_stripe_counts_in_every_channel() {
        for channel in 0..3 {
            for i in 0..4 {
                let y = 32 + i * 64;
                assert_eq!(color(64, y)[channel] > 127, i & 1 == 0);
                assert_eq!(color(64, y), color(192, y));
            }
            for i in 0..8 {
                let x = 272 + i * 32;
                assert_eq!(color(x, 64)[channel] > 127, i & 1 == 1);
                assert_eq!(color(x, 64), color(x, 192));
            }
        }
    }

    #[test]
    fn seam_and_corner_landmarks() {
        for y in 6..250 {
            assert_eq!(color(255, y), WHITE);
            assert_eq!(color(256, y), BLACK);
        }
        for x in [240, 271] {
            assert_eq!(color(x, 122), WHITE);
            assert_eq!(color(x, 133), WHITE);
            assert_eq!(color(x, 127), BLACK);
        }
        let marks = |x, y| [color(x, y), color(x + 10, y), color(x + 10, y + 10)];
        assert_eq!(marks(26, 26), [WHITE, WHITE, WHITE]);
        assert_eq!(marks(485, 26), [BLACK, WHITE, BLACK]);
        assert_eq!(marks(26, 229), [WHITE, WHITE, BLACK]);
        assert_eq!(marks(485, 229), [WHITE, BLACK, WHITE]);
    }
}
