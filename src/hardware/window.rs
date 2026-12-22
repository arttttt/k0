//! Placement at the end of a memory window. It computes addresses only.
use core::ops::Range;

/// The highest aligned start of this many words inside `window`. They may
/// fill it completely. The alignment is a power of 2 of at least one word.
pub fn highest_words(window: &Range<u32>, count: usize, alignment: u32) -> Option<u32> {
    if count == 0 || !alignment.is_power_of_two() || alignment < size_of::<u32>() as u32 {
        return None;
    }
    let bytes = u32::try_from(count.checked_mul(size_of::<u32>())?).ok()?;
    let start = window.end.checked_sub(bytes)? & !(alignment - 1);
    (start >= window.start).then_some(start)
}
