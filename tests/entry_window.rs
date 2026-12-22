//! Check where the entry takes a frame and the translation tables.
#![forbid(unsafe_code)]

#[path = "../src/hardware/window.rs"]
mod window;

use window::highest_words;

const PAGE: u32 = 4096;
const TABLES: u32 = 16384;
const WORDS: usize = 5120; // One first level and one page of second levels.
const BYTES: u32 = 4 * WORDS as u32;
const START: u32 = 0x9000_0000;

#[test]
fn the_highest_aligned_words_stay_inside_the_window() {
    // An exact fit leaves nothing. The caller decides if it needs a rest.
    assert_eq!(
        highest_words(&(START..START + BYTES), WORDS, TABLES),
        Some(START)
    );
    let end = START + 4 * TABLES;
    assert_eq!(
        highest_words(&(START..end), WORDS, TABLES),
        Some(START + 2 * TABLES)
    );
    // An unaligned end moves the start down, never up.
    assert_eq!(
        highest_words(&(START..end - 4), WORDS, TABLES),
        Some(START + 2 * TABLES)
    );
}

#[test]
fn a_window_without_room_is_refused() {
    for window in [
        START..START,
        START..START + BYTES - 4,
        // Enough bytes, but the aligned start lies below the window.
        START + PAGE..START + PAGE + BYTES,
        // The words would start below address zero.
        0..BYTES - 4,
    ] {
        assert_eq!(highest_words(&window, WORDS, TABLES), None, "{window:#x?}");
    }
}

#[test]
fn an_invalid_request_is_refused() {
    let window = START..START + 4 * TABLES;
    assert_eq!(highest_words(&window, 0, TABLES), None);
    assert_eq!(highest_words(&window, usize::MAX, TABLES), None);
    for alignment in [0, 1, 2, 12, TABLES + 4] {
        assert_eq!(
            highest_words(&window, WORDS, alignment),
            None,
            "{alignment}"
        );
    }
}
