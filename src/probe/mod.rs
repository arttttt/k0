#[cfg(feature = "display")]
pub mod display;
// Fixed-width diagnostic output shared with the USB test init.
#[cfg(feature = "storage")]
pub mod storage;

pub struct Trace<'a>(pub &'a mut [u8; 360]);

impl Trace<'_> {
    pub fn record_many<const N: usize>(&mut self, start: usize, values: [u32; N]) {
        for (i, value) in values.into_iter().enumerate() {
            self.record(start + i, value);
        }
    }

    pub fn record(&mut self, slot: usize, mut value: u32) {
        let p = &mut self.0[slot * 9..][..9];
        for byte in &mut p[..8] {
            let digit = (value >> 28) as u8;
            *byte = if digit < 10 {
                b'0' + digit
            } else {
                b'a' + (digit - 10)
            };
            value <<= 4;
        }
        p[8] = b' ';
    }
}
