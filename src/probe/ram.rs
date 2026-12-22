//! Destructive measurements on a newly initialized grant, before loading data.
use crate::drivers::Timer;
use core::hint::black_box;

const PATTERN: u8 = 0xa5;
const TIMER_READS: usize = 1000;
const FILL_OK: u32 = 1;
const COPY_OK: u32 = 2;
const ZERO_OK: u32 = 4;

#[derive(Default, Clone, Copy)]
pub struct Sample {
    bytes: u32,
    fill: u32,
    copy: u32,
    zero: u32,
    timer: u32,
    checks: u32,
    source_offset: u8,
    target_offset: u8,
}

impl Sample {
    pub(super) fn words(self) -> [u32; 6] {
        [
            self.bytes,
            self.fill,
            self.copy,
            self.zero,
            self.timer,
            u32::from_be_bytes([0, self.source_offset, self.target_offset, self.checks as u8]),
        ]
    }
}

#[inline(never)]
pub fn sample(timer: &impl Timer, source: &[u8], target: &mut [u8]) -> Sample {
    let len = target.len().min(source.len());
    let data = &mut target[..len];
    let input = &source[..len];
    let mut result = Sample {
        bytes: len as u32,
        // Report the byte offsets within a 64-byte cache line.
        source_offset: (input.as_ptr() as usize % 64) as u8,
        target_offset: (data.as_ptr() as usize % 64) as u8,
        ..Sample::default()
    };
    let start = timer.now();
    for _ in 0..TIMER_READS {
        black_box(timer.now());
    }
    result.timer = timer.now().wrapping_sub(start);

    let start = timer.now();
    black_box(&mut *data).fill(PATTERN);
    black_box(&*data);
    result.fill = timer.now().wrapping_sub(start);
    if black_box(&*data).iter().all(|&b| b == PATTERN) {
        result.checks |= FILL_OK;
    }

    let start = timer.now();
    black_box(&mut *data).copy_from_slice(black_box(input));
    black_box(&*data);
    result.copy = timer.now().wrapping_sub(start);
    if black_box(&*data) == input {
        result.checks |= COPY_OK;
    }

    let start = timer.now();
    black_box(&mut *data).fill(0);
    black_box(&*data);
    result.zero = timer.now().wrapping_sub(start);
    if black_box(&*data).iter().all(|&b| b == 0) {
        result.checks |= ZERO_OK;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    struct Clock(Cell<u32>);
    impl Timer for Clock {
        fn now(&self) -> u32 {
            self.0.replace(self.0.get().wrapping_add(1))
        }
    }

    #[test]
    fn only_the_common_prefix_is_touched_and_restored() {
        let clock = Clock(Cell::new(u32::MAX - 2));
        let mut bytes = [PATTERN; 16];
        let result = sample(&clock, &[1, 2, 3], &mut bytes);
        assert_eq!(&result.words()[..5], &[3, 1, 1, 1, TIMER_READS as u32 + 1,]);
        assert_eq!(result.checks, FILL_OK | COPY_OK | ZERO_OK);
        assert_eq!(&bytes[..3], &[0; 3]);
        assert_eq!(&bytes[3..], &[PATTERN; 13]);
    }
}
