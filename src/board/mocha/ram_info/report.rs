//! Compare the two sources of the RAM size and describe the result.
use super::ram;
use core::num::NonZeroU8;
use k0::{
    config::memory::{Fault, MemoryArguments},
    drivers::{display::text::Page, memory::tegra124::Aperture},
};

/// 42 columns and 34 rows on the 1536 x 2048 panel.
pub const SCALE: NonZeroU8 = NonZeroU8::new(6).unwrap();

// Texts in the order of the enum variants. The compiler can turn a match that
// selects strings into a table of absolute pointers. The relocatable image
// cannot hold one, and layout.ld rejects it. The host test checks every text.
const FAULTS: &str = "Unreadable device tree|No bootargs|Repeated bootargs|\
                      Damaged bootargs|Bootargs can be cut|No mem= argument|\
                      Unknown mem= format|Too many mem= arguments";
const VERDICTS: &str = "Match|Mismatch|Cannot compare";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Match,
    Mismatch,
    /// One of the sources is missing, damaged or not a known layout.
    Unknown,
}

impl Verdict {
    pub fn text(self) -> &'static str {
        choice(VERDICTS, self as usize)
    }
}

pub fn describe(fault: Fault) -> &'static str {
    choice(FAULTS, fault as usize)
}

/// The window size, only if a Mocha can have it.
pub fn window(aperture: Aperture) -> Option<u32> {
    aperture
        .size_mib()
        .filter(|&size| ram::layout(size).is_some())
}

/// The RAM size behind a known list of banks. The banks add up to less.
pub fn layout(arguments: &MemoryArguments) -> Option<u32> {
    ram::WINDOWS_MIB
        .into_iter()
        .find(|&size| ram::layout(size).is_some_and(|banks| arguments.matches(&banks)))
}

pub fn compare(aperture: Aperture, arguments: &MemoryArguments) -> Verdict {
    match (window(aperture), layout(arguments)) {
        (Some(window), Some(layout)) if window == layout => Verdict::Match,
        (Some(_), Some(_)) => Verdict::Mismatch,
        _ => Verdict::Unknown,
    }
}

/// Without an aperture the page says that the register is still to be read.
pub fn write(page: &mut Page<'_>, arguments: &MemoryArguments, aperture: Option<Aperture>) {
    page.text("k0 RAM diagnostic").line().line();

    page.text("Firmware mem= arguments").line();
    for bank in arguments.banks() {
        page.text("  mem=").decimal(bank.size_mib);
        page.text("M@").decimal(bank.start_mib).text("M").line();
    }
    page.text("  ");
    if let Some(fault) = arguments.fault() {
        page.text(describe(fault));
    } else if let Some(size) = layout(arguments) {
        page.text("Layout for ").decimal(size).text(" MiB");
    } else {
        page.text("Unknown layout");
    }
    page.line().line();

    page.text("MC window (not installed DRAM)").line();
    page.text("  MC_EMEM_CFG ");
    let Some(aperture) = aperture else {
        page.text("reading...");
        return;
    };
    page.hex(aperture.0).line().text("  ");
    if let Some(size) = window(aperture) {
        page.text("Size ").decimal(size).text(" MiB");
    } else if aperture.readable() {
        page.text("Unsupported value");
    } else {
        page.text("Not readable");
    }
    page.line().line();

    page.text("Result").line().text("  ");
    page.text(compare(aperture, arguments).text());
    page.line().line();
    page.text("Stopped. Hold Power to switch off.");
}

fn choice(texts: &'static str, index: usize) -> &'static str {
    texts.split('|').nth(index).unwrap_or("?")
}
