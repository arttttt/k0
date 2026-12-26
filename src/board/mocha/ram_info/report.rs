//! Compare the two sources of the RAM size and describe the result.
use core::num::NonZeroU8;
use k0::{
    config::memory::{Bank, Fault, MemoryArguments},
    drivers::{display::text::Page, memory::tegra124::Aperture},
};

/// 42 columns and 34 rows on the 1536 x 2048 panel.
pub const SCALE: NonZeroU8 = NonZeroU8::new(6).unwrap();

/// EBT V9.2.4.0 builds the command line in a buffer of this size.
pub const COMMAND_LINE_BYTES: usize = 1024;

const TWO_GIB: u32 = 2048;
const THREE_GIB: u32 = 3072;
/// The firmware keeps the top of the low bank for itself.
const RESERVED_MIB: u32 = 42;
const LOW: Bank = Bank {
    size_mib: TWO_GIB - RESERVED_MIB,
    start_mib: 2048,
};
/// The last GiB continues above the 32-bit address space.
const HIGH: Bank = Bank {
    size_mib: THREE_GIB - TWO_GIB,
    start_mib: 4096,
};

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
        .filter(|&size| size == TWO_GIB || size == THREE_GIB)
}

/// The RAM size behind a known list of banks. The banks add up to less.
pub fn layout(arguments: &MemoryArguments) -> Option<u32> {
    if arguments.fault().is_some() {
        return None;
    }
    match arguments.banks() {
        [LOW] => Some(TWO_GIB),
        [LOW, HIGH] => Some(THREE_GIB),
        _ => None,
    }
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
