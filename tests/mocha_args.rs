#![forbid(unsafe_code)]

#[path = "../src/board/mocha/args.rs"]
mod args;

use args::compose;

const BASE: &str = "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet";
const RAM: &str = "mem=2006M@2048M lp0_vec=2896@0xfdfff000";
const REQUIRED: &str = "mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=Ab12";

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
            compose(k0::config::request::Profile::Public, BASE, input, &mut out),
            Some(expected.as_str())
        );
    }
    let mut short = vec![0xa5; expected.len() - 1];
    assert!(
        compose(
            k0::config::request::Profile::Public,
            BASE,
            firmware,
            &mut short
        )
        .is_none()
    );
    assert!(short.iter().all(|&b| b == 0xa5));
}

#[test]
fn rejects_unknown_release_missing_fields_and_injected_tokens() {
    let mut out = [0; 256];
    for base in ["", "rdinit=/init", &format!("{BASE} console=ttyS0")] {
        assert!(
            compose(
                k0::config::request::Profile::Public,
                base,
                REQUIRED,
                &mut out
            )
            .is_none()
        );
    }
    for bad in [
        RAM,
        "mem=2006M@2048M androidboot.serialno=A",
        "lp0_vec=2896@0xfdfff000 androidboot.serialno=A",
        "mem=2006M@2048M lp0_vec=2896@0xfdfff000 -- androidboot.serialno=A",
        "mem=2006M@2048M lp0_vec=2896@0xfdfff000 foo=\"x androidboot.serialno=A y\"",
    ] {
        assert!(compose(k0::config::request::Profile::Public, BASE, bad, &mut out).is_none());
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
                k0::config::request::Profile::Public,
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
        assert!(compose(k0::config::request::Profile::Public, BASE, &line, &mut out).is_some());
    }
    for serial in ["", "-", "A=1", "é", "123456789012345678901234567890123"] {
        let line = format!("{RAM} androidboot.serialno={serial}");
        assert!(compose(k0::config::request::Profile::Public, BASE, &line, &mut out).is_none());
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
        assert!(compose(k0::config::request::Profile::Public, BASE, &line, &mut out).is_none());
        let line = format!("{} {key}!", REQUIRED.replace(key, ""));
        assert!(compose(k0::config::request::Profile::Public, BASE, &line, &mut out).is_none());
    }
}

#[test]
fn profiles_are_disjoint_and_both_preserve_reservations() {
    use k0::config::request::Profile::{Dev, Public};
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
