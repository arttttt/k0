//! Only accept the console policy selected by the firmware tree.
use super::ram;
use k0::{
    boot::banks::Banks,
    config::{memory::MemoryArguments, request::Profile},
};

const DEVELOPMENT: &str =
    "rdinit=/init fbcon=font:TER16x32 console=tty0 console=ttyS0,115200n8 consoleblank=0 panic=10";

const RELEASE: &str = "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet";

/// Keep the release's init and console settings.
pub fn compose<'a>(
    profile: Profile,
    base: &str,
    platform: &Platform<'_>,
    out: &'a mut [u8],
) -> Option<&'a str> {
    let expected = match profile {
        Profile::Public => RELEASE,
        Profile::Dev => DEVELOPMENT,
    };
    if base != expected {
        return None;
    }
    let Platform {
        low,
        high,
        lp0,
        serial,
    } = *platform;
    let parts = [Some(base), Some(low), high, Some(lp0), Some(serial)];
    let parts = parts.iter().flatten();
    // One space before every part except the first.
    let size = parts.clone().map(|s| s.len() + 1).sum::<usize>() - 1;
    let dst = out.get_mut(..size)?;
    let mut pos = 0;
    for part in parts {
        if pos != 0 {
            dst[pos] = b' ';
            pos += 1;
        }
        dst[pos..pos + part.len()].copy_from_slice(part.as_bytes());
        pos += part.len();
    }
    core::str::from_utf8(dst).ok()
}

/// A command line whose complete list of banks matches the memory window.
#[derive(Clone, Copy)]
pub struct CheckedArguments<'a>(&'a str);

/// The arguments that Linux needs.
pub struct Platform<'a> {
    low: &'a str,
    /// RAM above 4 GiB. A 2 GiB tablet has none.
    high: Option<&'a str>,
    lp0: &'a str,
    serial: &'a str,
}

impl<'a> CheckedArguments<'a> {
    pub fn new(firmware: &'a str, banks: &Banks) -> Option<Self> {
        let reported = MemoryArguments::parse(firmware.as_bytes(), ram::COMMAND_LINE_BYTES);
        reported.matches(banks).then_some(Self(firmware))
    }

    /// Select the arguments for Linux. Check the observed firmware reservations
    /// when present, but leave them in the entry diagnostics.
    pub fn platform(self) -> Option<Platform<'a>> {
        let (mut low, mut high, mut lp0, mut serial) = (None, None, None, None);
        let (mut fb, mut tsec, mut tzram, mut dump) = (None, None, None, None);
        for arg in self.0.split([' ', '\t']) {
            if arg == "--" {
                break;
            }
            // Never split a quoted value into apparently independent arguments.
            if arg
                .bytes()
                .any(|c| !c.is_ascii_graphic() || matches!(c, b'"' | b'\'' | b'\\'))
            {
                return None;
            }
            let (key, value) = arg.split_once('=').unwrap_or((arg, ""));
            let (slot, expected) = match key {
                // `new` has checked the number, the order and the values.
                "mem" if low.is_none() => (&mut low, value),
                "mem" => (&mut high, value),
                "lp0_vec" => (&mut lp0, "2896@0xfdfff000"),
                "androidboot.serialno" => {
                    if !(1..=32).contains(&value.len())
                        || !value.bytes().all(|c| c.is_ascii_alphanumeric())
                    {
                        return None;
                    }
                    (&mut serial, value)
                }
                "tegra_fbmem" => (&mut fb, "25296896@0xad012000"),
                "tsec" => (&mut tsec, "32M@4064M"),
                "tzram" => (&mut tzram, "4M@4058M"),
                "nvdumper_reserved" => (&mut dump, "0xfd700000"),
                _ => continue,
            };
            if value != expected || slot.replace(arg).is_some() {
                return None;
            }
        }
        Some(Platform {
            low: low?,
            high,
            lp0: lp0?,
            serial: serial?,
        })
    }
}
