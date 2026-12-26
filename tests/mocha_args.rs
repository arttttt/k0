#![forbid(unsafe_code)]

#[path = "../src/board/mocha/args.rs"]
mod args;
#[path = "../src/board/mocha/ram.rs"]
mod ram;

use k0::config::request::Profile;

const BASE: &str = "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet";
const RAM: &str = "mem=2006M@2048M lp0_vec=2896@0xfdfff000";
const REQUIRED: &str = "mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=Ab12";
// Window sizes in MiB.
const TWO_GIB: u32 = 2048;
const THREE_GIB: u32 = 3072;

fn compose_for<'a>(
    window: u32,
    profile: Profile,
    base: &str,
    firmware: &str,
    out: &'a mut [u8],
) -> Option<&'a str> {
    let banks = ram::layout(window)?;
    let platform = args::CheckedArguments::new(firmware, &banks)?.platform()?;
    args::compose(profile, base, &platform, out)
}

fn compose<'a>(profile: Profile, base: &str, firmware: &str, out: &'a mut [u8]) -> Option<&'a str> {
    compose_for(TWO_GIB, profile, base, firmware, out)
}

#[test]
fn emits_only_canonical_platform_arguments_before_the_separator() {
    let firmware = "console=ttyS0,115200n8 rdinit=/other rdinit=/again memtype=0 \
                    tsec=32M@4064M androidboot.serialno=Ab12  tzram=4M@4058M \
                    lp0_vec=2896@0xfdfff000 tegra_fbmem=25296896@0xad012000 \
                    nvdumper_reserved=0xfd700000 mem=2006M@2048M -- mem=bad init=/other";
    let expected = format!("{BASE} {REQUIRED}");
    for input in [firmware, REQUIRED] {
        let mut out = vec![0; expected.len()];
        assert_eq!(
            compose(Profile::Public, BASE, input, &mut out),
            Some(expected.as_str())
        );
    }
    let mut short = vec![0xa5; expected.len() - 1];
    assert!(compose(Profile::Public, BASE, firmware, &mut short).is_none());
    assert!(short.iter().all(|&b| b == 0xa5));
}

#[test]
fn rejects_unknown_release_missing_fields_and_injected_tokens() {
    let mut out = [0; 256];
    for base in ["", "rdinit=/init", &format!("{BASE} console=ttyS0")] {
        assert!(compose(Profile::Public, base, REQUIRED, &mut out).is_none());
    }
    for bad in [
        RAM,
        "mem=2006M@2048M androidboot.serialno=A",
        "lp0_vec=2896@0xfdfff000 androidboot.serialno=A",
        "mem=2006M@2048M lp0_vec=2896@0xfdfff000 -- androidboot.serialno=A",
        "mem=2006M@2048M lp0_vec=2896@0xfdfff000 foo=\"x androidboot.serialno=A y\"",
    ] {
        assert!(compose(Profile::Public, BASE, bad, &mut out).is_none());
    }
    for suffix in [
        "foo='a b'",
        "foo=\x00",
        "foo=a\nb",
        "foo=a\\ b",
        "mem",
        "lp0_vec=",
    ] {
        assert!(
            compose(
                Profile::Public,
                BASE,
                &format!("{REQUIRED} {suffix}"),
                &mut out
            )
            .is_none()
        );
    }
}

#[test]
fn checks_serial_and_optional_reservations_and_rejects_repeated_keys() {
    let mut out = [0; 256];
    for serial in ["a", "12345678901234567890123456789012"] {
        let line = format!("{RAM} androidboot.serialno={serial}");
        assert!(compose(Profile::Public, BASE, &line, &mut out).is_some());
    }
    for serial in ["", "-", "A=1", "é", "123456789012345678901234567890123"] {
        let line = format!("{RAM} androidboot.serialno={serial}");
        assert!(compose(Profile::Public, BASE, &line, &mut out).is_none());
    }
    for key in [
        "mem=2006M@2048M",
        "lp0_vec=2896@0xfdfff000",
        "androidboot.serialno=Ab12",
        "tegra_fbmem=25296896@0xad012000",
        "tsec=32M@4064M",
        "tzram=4M@4058M",
        "nvdumper_reserved=0xfd700000",
    ] {
        let line = format!("{REQUIRED} {key} {key}");
        assert!(compose(Profile::Public, BASE, &line, &mut out).is_none());
        let line = format!("{} {key}!", REQUIRED.replace(key, ""));
        assert!(compose(Profile::Public, BASE, &line, &mut out).is_none());
    }
}

#[test]
fn profiles_are_disjoint_and_both_preserve_reservations() {
    use Profile::{Dev, Public};
    let dev = "rdinit=/init fbcon=font:TER16x32 console=tty0 console=ttyS0,115200n8 consoleblank=0 panic=10";
    let mut out = [0; 512];
    assert_eq!(
        compose(Dev, dev, REQUIRED, &mut out),
        Some(format!("{dev} {REQUIRED}").as_str())
    );
    assert!(compose(Dev, BASE, REQUIRED, &mut out).is_none());
    assert!(compose(Public, dev, REQUIRED, &mut out).is_none());
    assert!(compose(Dev, dev, RAM, &mut out).is_none());
}

#[test]
fn passes_both_banks_of_a_3_gib_tablet_in_order() {
    let high = "mem=1024M@4096M";
    let serial = "androidboot.serialno=Ab12";
    let mut out = [0; 512];
    let expected = format!("{BASE} mem=2006M@2048M {high} lp0_vec=2896@0xfdfff000 {serial}");
    for firmware in [
        format!("mem=2006M@2048M {high} lp0_vec=2896@0xfdfff000 {serial}"),
        format!(
            "{serial} mem=2006M@2048M tsec=32M@4064M  lp0_vec=2896@0xfdfff000\t{high} -- mem=1M@1M"
        ),
    ] {
        let line = compose_for(THREE_GIB, Profile::Public, BASE, &firmware, &mut out);
        assert_eq!(line, Some(expected.as_str()));
    }
}

#[test]
fn rejects_banks_that_differ_from_the_window() {
    let (low, high) = ("mem=2006M@2048M", "mem=1024M@4096M");
    let mut out = [0; 512];
    let mut accepted = |window, banks: &[&str]| {
        let firmware = format!(
            "{} lp0_vec=2896@0xfdfff000 androidboot.serialno=A",
            banks.join(" ")
        );
        compose_for(window, Profile::Public, BASE, &firmware, &mut out).is_some()
    };
    assert!(accepted(TWO_GIB, &[low]) && accepted(THREE_GIB, &[low, high]));
    assert!(!accepted(TWO_GIB, &[low, high]) && !accepted(THREE_GIB, &[low]));
    for banks in [
        &[][..],
        &[high],
        &[high, low],
        &[low, low],
        &[low, high, high],
        &[low, "mem=512M@4096M"],
        &[low, "mem=1024M@5120M"],
        &[low, "mem=1024M@3072M"],
        &[low, "mem=1048576K@4096M"],
        &[low, "mem=1024M"],
        &["mem=2048M@2048M"],
        &["mem=2048M@2048M", high],
        &["mem=02006M@2048M"],
        &["mem=3030M@2048M"],
    ] {
        for window in [TWO_GIB, THREE_GIB] {
            assert!(!accepted(window, banks), "{window} {banks:?}");
        }
    }
    for window in [0, 1024, 2047, 2049, 4096, 8192, u32::MAX] {
        assert!(ram::layout(window).is_none(), "{window}");
    }
}

#[test]
fn rejects_a_line_that_fills_the_firmware_buffer() {
    let mut out = [0; 512];
    for (length, valid) in [(1022, true), (1023, false), (1024, false)] {
        let firmware = format!("{REQUIRED} {}", "x".repeat(length - REQUIRED.len() - 1));
        assert_eq!(firmware.len(), length);
        let line = compose(Profile::Public, BASE, &firmware, &mut out);
        assert_eq!(line.is_some(), valid, "{length}");
    }
}
