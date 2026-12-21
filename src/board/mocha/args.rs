//! Only accept the console policy selected by the firmware tree.
use k0::config::request::Profile;

const DEVELOPMENT: &str =
    "rdinit=/init fbcon=font:TER16x32 console=tty0 console=ttyS0,115200n8 consoleblank=0 panic=10";

const RELEASE: &str = "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet";

/// Keep the release's init and console settings. Check the observed firmware
/// reservations when present, but leave them in the entry diagnostics.
pub fn compose<'a>(
    profile: Profile,
    base: &str,
    firmware: &str,
    out: &'a mut [u8],
) -> Option<&'a str> {
    let expected = match profile {
        Profile::Public => RELEASE,
        Profile::Dev => DEVELOPMENT,
    };
    if base != expected {
        return None;
    }
    let [mem, lp0, serial] = platform(firmware)?;
    let parts = [base, mem, lp0, serial];
    let size = parts.iter().map(|s| s.len()).sum::<usize>() + parts.len() - 1;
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

pub fn platform(firmware: &str) -> Option<[&str; 3]> {
    let (mut mem, mut lp0, mut serial) = (None, None, None);
    let (mut fb, mut tsec, mut tzram, mut dump) = (None, None, None, None);
    for arg in firmware.split([' ', '\t']) {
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
            "mem" => (&mut mem, "2006M@2048M"),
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
    Some([mem?, lp0?, serial?])
}
