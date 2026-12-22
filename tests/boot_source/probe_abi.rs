//! Exercise the producer and consumer against an independent wire contract.
use super::{MARKER, SOURCE, parse, tree};
use std::process::{Command, Output};

fn field(name: &str, options: &[&str]) -> Output {
    let python = std::env::var_os("PYTHON").unwrap_or_else(|| "python3".into());
    Command::new(python)
        .args(["-B", "tests/boot_source/field.py", name])
        .args(options)
        .output()
        .unwrap()
}

fn generated(name: &str, options: &[&str]) -> Vec<u8> {
    let result = field(name, options);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn check(properties: &[(&str, &[u8])], expected: bool) {
    let mut blob = tree(properties);
    let before = blob.clone();
    let result = parse(&mut blob);
    assert_eq!(
        result.is_ok(),
        expected,
        "last field {:?}",
        properties.last().map(|p| p.0)
    );
    if !expected {
        assert_eq!(blob, before, "invalid request changed the marker");
    }
}

#[test]
fn probe_fields_match_firmware_with_and_without_modules() {
    const FILE: &[&str] = &["--read-app", "--file", "/boot.img"];
    const PLAN: &[&str] = &["--read-app", "--file", "/boot.img", "--sections", "--plan"];
    const VERIFY: &[&str] = &[
        "--boot-source",
        "APP",
        "/kernel.zip",
        "boot.img",
        "--verify",
        "/latest.json",
    ];
    const STAGE: &[&str] = &["--boot-source", "APP", "/kernel.zip", "boot.img", "--stage"];
    const SELECTED: [u8; 4] = 1u32.to_be_bytes();
    const STORAGE: bool = cfg!(feature = "storage");
    const EXT4: bool = cfg!(feature = "ext4");
    let trace = generated("k0,trace", &["--trace"]);
    assert_eq!(trace, [b"-------- ".repeat(40), vec![0]].concat());
    let source = generated(SOURCE, VERIFY);
    assert_eq!(source, b"APP\0/kernel.zip\0boot.img\0");
    let sector = generated("k0,app", FILE);
    let file = generated("k0,file-data", FILE);
    for (name, options, size, enabled) in [
        ("k0,plan", PLAN, 24, EXT4),
        ("k0,verify", VERIFY, 40, cfg!(feature = "verify")),
        ("k0,stage", STAGE, 120, cfg!(feature = "stage")),
        ("k0,entry-map", &["--entry-map"][..], 20, true),
        ("k0,trace", &["--trace"][..], 361, true),
        ("k0,sector", &["--read-emmc"][..], 512, STORAGE),
        ("k0,app", FILE, 512, STORAGE),
        ("k0,file-data", FILE, 4100, EXT4),
    ] {
        let bytes = generated(name, options);
        assert_eq!(bytes.len(), size, "{name}");
        if name != "k0,trace" {
            assert_eq!(bytes, vec![0; size], "{name}");
        }
        let mut props = vec![MARKER];
        if enabled {
            match name {
                "k0,stage" | "k0,verify" => {
                    props.extend([("k0,trace", trace.as_slice()), (SOURCE, source.as_slice())]);
                    if name == "k0,verify" {
                        props.push(("k0,manifest", b"/latest.json\0"));
                    }
                }
                "k0,app" => props.push(("k0,partition", b"APP\0")),
                "k0,file-data" | "k0,plan" => {
                    props.push(("k0,trace", &trace));
                    props.push(("k0,partition", b"APP\0"));
                    props.push(("k0,app", &sector));
                    props.push(("k0,file", b"/boot.img\0"));
                    if name == "k0,plan" {
                        props.push(("k0,file-data", &file));
                        props.push(("k0,sections", &SELECTED));
                    }
                }
                _ => {}
            }
        }
        // Disabled storage probes are ignored after marker validation.
        // Disabled stage and verify requests are always rejected.
        let ignored = !enabled && !matches!(name, "k0,stage" | "k0,verify");
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() = 1;
        let mut long = bytes.clone();
        long.push(0);
        let attempt = |value: &[u8], accepted| {
            let mut request = props.clone();
            request.push((name, value));
            check(&request, accepted);
        };
        attempt(&bytes[..size - 1], ignored);
        attempt(&long, ignored);
        attempt(&bad, ignored || matches!(name, "k0,sector" | "k0,app"));
        props.push((name, &bytes));
        check(&props, enabled || ignored);
        check(&props[1..], false);
        check(&[(name, &bytes)], false);
        props.push((name, &bytes));
        check(&props, ignored);
    }
}

#[test]
fn boot_source_is_a_bounded_string_list_without_a_required_marker() {
    let label = "p".repeat(36);
    let path = format!("/{}", "x".repeat(254));
    let member = "m".repeat(64);
    for with_member in [false, true] {
        let mut args = vec!["--boot-source", &label, &path];
        let mut expected = format!("{label}\0{path}\0");
        if with_member {
            args.push(&member);
            expected.push_str(&member);
            expected.push('\0');
        }
        let bytes = generated(SOURCE, &args);
        assert_eq!(bytes, expected.as_bytes());
        let enabled = cfg!(feature = "ext4") && (!with_member || cfg!(feature = "zip"));
        check(&[(SOURCE, &bytes)], enabled);
        check(&[MARKER, (SOURCE, &bytes), (SOURCE, &bytes)], false);
        check(&[MARKER, (SOURCE, &bytes[..bytes.len() - 1])], false);
        for index in 1..args.len() {
            let oversized = format!("{}x", args[index]);
            let mut invalid = args.clone();
            invalid[index] = &oversized;
            assert_eq!(field(SOURCE, &invalid).status.code(), Some(2));
            let list = invalid[1..].join("\0") + "\0";
            check(&[MARKER, (SOURCE, list.as_bytes())], false);
        }
    }
}
