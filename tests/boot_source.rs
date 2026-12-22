#![forbid(unsafe_code)]

#[path = "boot_source/probe_abi.rs"]
mod probe_abi;

use k0::config::request::{ReleaseMode, parse};

#[cfg(feature = "split")]
#[path = "../src/board/mocha/reporting.rs"]
mod reporting;

fn tree(properties: &[(&str, &[u8])]) -> Vec<u8> {
    let mut blob = vec![0; 56];
    let mut names = Vec::new();
    blob.extend(1u32.to_be_bytes());
    blob.extend([0; 4]);
    blob.extend(1u32.to_be_bytes());
    blob.extend(b"chosen\0\0");
    for &(key, value) in properties {
        blob.extend(3u32.to_be_bytes());
        blob.extend((value.len() as u32).to_be_bytes());
        blob.extend((names.len() as u32).to_be_bytes());
        blob.extend(value);
        blob.resize(blob.len().next_multiple_of(4), 0);
        names.extend(key.as_bytes());
        names.push(0);
    }
    for token in [2u32, 2, 9] {
        blob.extend(token.to_be_bytes());
    }
    let start = blob.len() as u32;
    let size = names.len() as u32;
    blob.extend(names);
    for (i, n) in [
        0xd00d_feed,
        start + size,
        56,
        start,
        40,
        17,
        16,
        0,
        size,
        start - 56,
    ]
    .into_iter()
    .enumerate()
    {
        blob[i * 4..i * 4 + 4].copy_from_slice(&n.to_be_bytes());
    }
    blob
}

const MARKER: (&str, &[u8]) = ("k0,probe", b"0-0123abcd\0");
const SOURCE: &str = "k0,boot-source";

#[test]
fn node_properties_distinguish_missing_empty_and_duplicate_values() {
    use k0::formats::fdt::visit_nodes;
    let blob = tree(&[MARKER, ("flag", b""), ("repeat", b"a"), ("repeat", b"b")]);
    let mut count = 0;
    visit_nodes(&blob, |node| {
        let [flag, missing] = node.properties([b"flag", b"missing"])?;
        assert_eq!(missing, None);
        match node.depth {
            0 => assert_eq!(flag, None),
            1 => {
                assert_eq!(node.name, b"chosen");
                assert_eq!(flag, Some(b"".as_slice()));
                assert!(node.properties([b"repeat"]).is_none());
            }
            _ => panic!("unexpected descendant"),
        }
        count += 1;
        Some(())
    })
    .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn separate_location_from_probe_buffers() {
    for (value, member) in [
        (b"OS\0/one.img\0".as_slice(), None),
        (b"OS\0/one.img\0two\0".as_slice(), Some("two")),
    ] {
        let mut blob = tree(&[MARKER, (SOURCE, value)]);
        let original = blob.clone();
        let result = parse(&mut blob);
        if cfg!(feature = "ext4") && (member.is_none() || cfg!(feature = "zip")) {
            let inputs = result.unwrap();
            let source = inputs.source.unwrap();
            assert_eq!(source.partition(), "OS");
            assert_eq!(source.path(), "/one.img");
            assert_eq!(source.member(), member);
            assert!(inputs.probe.partition.is_none());
            assert!(inputs.probe.trace.is_none());
        } else {
            assert!(result.is_err());
            assert_eq!(blob, original);
        }
    }
}

#[test]
fn reject_invalid_or_ambiguous_sources_before_marking() {
    let valid = (SOURCE, b"APP\0/file\0".as_slice());
    for property in [
        valid,
        ("k0,partition", b"APP\0"),
        ("k0,sector", &[0; 512]),
        ("k0,file", b"/path\0"),
    ] {
        for mut blob in [
            tree(&[MARKER, valid, property]),
            tree(&[property, valid, MARKER]),
        ] {
            let original = blob.clone();
            assert!(parse(&mut blob).is_err());
            assert_eq!(blob, original);
        }
    }
    for value in [
        b"".as_slice(),
        b"OS\0",
        b"OS\0/file",
        b"\0/file\0",
        b"OS\0../file\0",
        b"OS\0/../file\0",
        b"OS\0/file\0\0",
        b"OS\0/file\0bad/path\0",
        b"OS\0/file\0name\0extra\0",
        b"OS\0/\xff\0",
        &[0; 359],
    ] {
        let mut blob = tree(&[MARKER, (SOURCE, value)]);
        let original = blob.clone();
        assert!(parse(&mut blob).is_err());
        assert_eq!(blob, original);
    }
}

#[test]
fn initrd_requires_one_representable_ordered_pair() {
    let start = ("linux,initrd-start", 0x8200_0000u32.to_be_bytes());
    let end = ("linux,initrd-end", 0x820b_b424u64.to_be_bytes());
    let a = (start.0, start.1.as_slice());
    let b = (end.0, end.1.as_slice());
    let mut blob = tree(&[MARKER, a, b]);
    assert_eq!(
        parse(&mut blob).unwrap().initrd,
        Some(0x8200_0000..0x820b_b424)
    );
    for mut blob in [
        tree(&[MARKER, a]),
        tree(&[MARKER, b]),
        tree(&[MARKER, a, a, b]),
        tree(&[MARKER, a, b, b]),
        tree(&[MARKER, a, (b.0, a.1)]),
        tree(&[MARKER, a, (b.0, &[1; 8])]),
        tree(&[MARKER, (a.0, &[0; 3]), b]),
    ] {
        assert!(parse(&mut blob).unwrap().initrd.is_none());
    }
}

#[cfg(feature = "verify")]
#[test]
fn bootargs_are_bounded_by_the_property_and_invalid_input_preserves_fallback() {
    use k0::config::firmware::BootArgsStatus::*;
    let source = (SOURCE, b"APP\0/kernel.zip\0boot.img\0".as_slice());
    let trace = [0; 361];
    for (args, status) in [
        (b"mem=1\0\0".as_slice(), Valid),
        (b"mem=1", Valid),
        (b"", InvalidText),
        (b"\xff", InvalidText),
        (b"mem=1\0extra", NonzeroPadding),
        (b"\xff\0", InvalidText),
    ] {
        let properties = [
            MARKER,
            source,
            ("k0,trace", &trace),
            ("k0,manifest", b"/latest.json\0"),
            ("k0,verify", &[0; 40]),
            ("bootargs", args),
        ];
        let mut blob = tree(&properties);
        let inputs = parse(&mut blob).unwrap();
        assert_eq!(inputs.probe.marker, Some("1-0123abcd"));
        let v = inputs.verification.unwrap();
        assert_eq!(inputs.probe.args_info.status, status);
        assert_eq!(v.bootargs, (status == Valid).then_some("mem=1"));
        let mut duplicate = properties.to_vec();
        duplicate.push(("bootargs", b"mem=2\0"));
        let mut blob = tree(&duplicate);
        let inputs = parse(&mut blob).unwrap();
        let v = inputs.verification.unwrap();
        assert_eq!(inputs.probe.args_info.status, Duplicate);
        assert!(v.bootargs.is_none());
    }
}

#[test]
fn archive_pin_requires_a_single_digest_and_verification() {
    let name = "k0,archive-sha256";
    let pin = (name, [0x73; 32].as_slice());
    let request = [
        MARKER,
        (SOURCE, b"APP\0/trial/kernel.zip\0boot.img\0"),
        ("k0,trace", &[0; 361]),
        ("k0,manifest", b"/trial/latest.json\0"),
        ("k0,verify", &[0; 40]),
    ];
    let mut pinned = request.to_vec();
    pinned.push(pin);
    let mut blob = tree(&pinned);
    if cfg!(feature = "verify") {
        let v = parse(&mut blob).unwrap().verification.unwrap();
        assert_eq!(v.archive_sha256, Some([0x73; 32]));
        assert_eq!(v.mode, ReleaseMode::Inspect);
    } else {
        assert!(parse(&mut blob).is_err());
    }
    let mut blob = tree(&[MARKER, pin]);
    assert!(parse(&mut blob).is_err());
    for bytes in [&[][..], &[0; 31], &[0; 33], pin.1] {
        let mut props = request.to_vec();
        if bytes == pin.1 {
            props.push(pin);
        }
        props.push((name, bytes));
        let mut blob = tree(&props);
        let original = blob.clone();
        assert!(parse(&mut blob).is_err());
        assert_eq!(blob, original);
    }
}

#[test]
fn split_requires_both_pins_and_rejects_a_kit_pin_on_other_requests() {
    let source = (SOURCE, b"APP\0/trial/zImage\0".as_slice());
    let archive = ("k0,archive-sha256", [0x73; 32].as_slice());
    let kit = ("k0,kit-sha256", [0x42; 32].as_slice());
    let request = [
        MARKER,
        source,
        ("k0,trace", &[0; 361]),
        ("k0,manifest", b"/trial/kit.bin\0"),
        ("k0,verify", &[0; 40]),
    ];
    let mut pinned = request.to_vec();
    pinned.extend([archive, kit]);
    let mut blob = tree(&pinned);
    if cfg!(feature = "split") {
        let v = parse(&mut blob).unwrap().verification.unwrap();
        assert_eq!(v.archive_sha256, Some([0x73; 32]));
        assert_eq!(v.kit_sha256, Some([0x42; 32]));
    } else {
        assert!(parse(&mut blob).is_err());
        assert_eq!(blob, tree(&pinned));
    }
    let reject = |props: &[(&str, &[u8])]| {
        let mut blob = tree(props);
        let original = blob.clone();
        assert!(parse(&mut blob).is_err());
        assert_eq!(blob, original);
    };
    reject(&[MARKER, kit]);
    reject(&[MARKER, source, kit]);
    reject(&request);
    for pin in [archive, kit] {
        let mut props = request.to_vec();
        props.push(pin);
        reject(&props);
    }
    for bytes in [&[][..], &[0; 31], &[0; 33], kit.1] {
        let mut props = request.to_vec();
        props.push(archive);
        if bytes == kit.1 {
            props.push(kit);
        }
        props.push((kit.0, bytes));
        reject(&props);
    }
    pinned[1] = (SOURCE, b"APP\0/trial/kernel.zip\0boot.img\0");
    pinned[3] = ("k0,manifest", b"/trial/latest.json\0");
    reject(&pinned);
}

#[cfg(feature = "display")]
#[test]
fn standalone_display_requests_require_their_own_trace() {
    use k0::config::request::DisplayRequest;
    let trace = ("k0,trace", [0; 361].as_slice());
    for (code, expected) in [
        (2u32, DisplayRequest::Inspect),
        (3, DisplayRequest::Logo),
        (4, DisplayRequest::PanelState),
    ] {
        let value = code.to_be_bytes();
        let request = ("k0,display", value.as_slice());
        let mut blob = tree(&[MARKER, trace, request]);
        let result = parse(&mut blob);
        if code == 3 && !cfg!(feature = "logo") {
            assert!(result.is_err());
        } else {
            assert!(result.unwrap().display == expected);
        }
        for mut invalid in [
            tree(&[MARKER, request]),
            tree(&[MARKER, trace, request, request]),
            tree(&[MARKER, trace, request, (SOURCE, b"APP\0/file\0")]),
        ] {
            let original = invalid.clone();
            assert!(parse(&mut invalid).is_err());
            assert_eq!(invalid, original);
        }
        #[cfg(feature = "storage")]
        {
            let mut mixed = tree(&[MARKER, trace, request, ("k0,sector", &[0; 512])]);
            assert!(parse(&mut mixed).is_err());
        }
    }
    let mut invalid = tree(&[MARKER, trace, ("k0,display", &5u32.to_be_bytes())]);
    assert!(parse(&mut invalid).is_err());
}

#[test]
fn firmware_tree_without_diagnostics_is_read_only() {
    for mut blob in [tree(&[]), tree(&[("bootargs", b"quiet\0")])] {
        let original = blob.clone();
        let inputs = parse(&mut blob).unwrap();
        assert!(inputs.verification.is_none());
        assert!(inputs.probe.marker.is_none());
        assert!(inputs.probe.trace.is_none());
        assert_eq!(blob, original);
    }
}

#[test]
fn incomplete_diagnostics_never_become_normal_boot_requests() {
    let source = (SOURCE, b"APP\0/kernel.zip\0boot.img\0".as_slice());
    let manifest = ("k0,manifest", b"/latest.json\0".as_slice());
    let handoff = ("k0,handoff", [0, 0, 0, 1].as_slice());
    let report = ("k0,verify", [0; 40].as_slice());
    let trace = ("k0,trace", [0; 361].as_slice());
    for mut blob in [
        tree(&[("k0,entry-map", &[0; 20])]),
        tree(&[("k0,sector", &[0; 512])]),
        tree(&[trace]),
        tree(&[source, manifest]),
        tree(&[source, handoff]),
        tree(&[manifest, handoff]),
        tree(&[source, manifest, handoff, report]),
        tree(&[source, manifest, handoff, trace]),
        tree(&[source, manifest, handoff, MARKER]),
        tree(&[source, manifest, handoff, MARKER, trace]),
        tree(&[source, manifest, handoff, MARKER, report]),
        tree(&[
            source,
            manifest,
            handoff,
            MARKER,
            trace,
            report,
            ("k0,stage", &[0; 120]),
        ]),
        tree(&[MARKER, trace, trace]),
        tree(&[MARKER, ("k0,trace", &[0; 360])]),
        tree(&[MARKER, ("k0,trace", &[1; 361])]),
    ] {
        let before = blob.clone();
        assert!(parse(&mut blob).is_err());
        assert_eq!(blob, before);
    }
}

#[test]
fn unmarked_release_still_requires_explicit_handoff_and_compiled_features() {
    let request = [
        (SOURCE, b"APP\0/kernel.zip\0boot.img\0".as_slice()),
        ("k0,manifest", b"/latest.json\0"),
        ("k0,handoff", &[0, 0, 0, 1]),
        ("bootargs", b"quiet"),
    ];
    for display in [0u32, 1, 2, 3, 4] {
        let mut properties = request.to_vec();
        let code = display.to_be_bytes();
        if display != 0 {
            properties.push(("k0,display", &code));
        }
        let mut blob = tree(&properties);
        let before = blob.clone();
        let result = parse(&mut blob);
        if cfg!(feature = "handoff") && (display == 0 || (display == 3 && cfg!(feature = "logo"))) {
            let inputs = result.unwrap();
            let request = inputs.verification.unwrap();
            assert_eq!(request.mode, ReleaseMode::UsbControl);
            assert_eq!(request.bootargs, Some("quiet"));
            assert!(inputs.probe.marker.is_none());
            assert!(inputs.probe.trace.is_none());
            assert!(inputs.probe.verification.is_none());
        } else {
            assert!(result.is_err());
        }
        assert_eq!(blob, before);
    }
}

#[test]
fn unmarked_split_still_needs_both_pins() {
    let request = [
        (SOURCE, b"APP\0/stable/zImage\0".as_slice()),
        ("k0,manifest", b"/stable/kit.bin\0"),
        ("k0,handoff", &[0, 0, 0, 1]),
    ];
    let archive = ("k0,archive-sha256", [1; 32].as_slice());
    let kit = ("k0,kit-sha256", [2; 32].as_slice());
    for pins in [&[][..], &[archive], &[kit], &[archive, kit]] {
        let mut properties = request.to_vec();
        properties.extend_from_slice(pins);
        let mut blob = tree(&properties);
        let before = blob.clone();
        assert_eq!(
            parse(&mut blob).is_ok(),
            cfg!(all(feature = "split", feature = "handoff")) && pins.len() == 2
        );
        assert_eq!(blob, before);
    }
}

#[test]
fn kit_handoff_requires_a_pinned_archive_and_one_kernel_version() {
    let source = (SOURCE, b"APP\0/kernel.zip\0boot.img\0".as_slice());
    let manifest = ("k0,manifest", b"/latest.json\0".as_slice());
    let pin = ("k0,archive-sha256", [1; 32].as_slice());
    let version = ("k0,kernel-version", b"7.3.9-smoke\0".as_slice());
    let kit = ("k0,handoff", [0, 0, 0, 2].as_slice());
    let mut too_long = [b'a'; 65];
    too_long[64] = 0;
    let usb = ("k0,handoff", [0, 0, 0, 1].as_slice());
    let mut blob = tree(&[source, manifest, version, kit, pin]);
    let before = blob.clone();
    if cfg!(feature = "handoff") {
        let v = parse(&mut blob).unwrap().verification.unwrap();
        assert_eq!(v.mode, ReleaseMode::Kit);
        assert_eq!(v.kernel_version, Some("7.3.9-smoke"));
    } else {
        assert!(parse(&mut blob).is_err());
    }
    assert_eq!(blob, before);
    for mut blob in [
        tree(&[source, manifest, kit, pin]),
        tree(&[source, manifest, kit, version]),
        tree(&[source, manifest, usb, pin, version]),
        tree(&[source, manifest, kit, usb, pin, version]),
        tree(&[source, manifest, kit, pin, version, version]),
        tree(&[source, manifest, kit, pin, (version.0, b"\0")]),
        tree(&[source, manifest, kit, pin, (version.0, b"a\0b\0")]),
        tree(&[source, manifest, kit, pin, (version.0, b"bad version\0")]),
        tree(&[source, manifest, kit, pin, (version.0, b"7.3.9")]),
        tree(&[source, manifest, kit, pin, (version.0, &too_long)]),
        tree(&[source, manifest, (kit.0, &[0, 0, 0, 3]), pin, version]),
        tree(&[
            MARKER,
            ("k0,trace", &[0; 361]),
            ("k0,verify", &[0; 40]),
            source,
            manifest,
            pin,
            version,
        ]),
    ] {
        let before = blob.clone();
        assert!(parse(&mut blob).is_err());
        assert_eq!(blob, before);
    }
}

#[test]
fn explicit_removable_medium_cannot_fall_back_to_emmc() {
    let sd = ("k0,boot-device", b"sd\0".as_slice());
    let source = (SOURCE, b"APP\0/file\0".as_slice());
    for fields in [
        vec![sd],
        vec![source, sd, sd],
        vec![source, ("k0,boot-device", b"other\0")],
    ] {
        assert!(parse(&mut tree(&fields)).is_err());
    }
    let mut blob = tree(&[source, sd]);
    #[cfg(all(feature = "sd", feature = "ext4"))]
    assert_eq!(
        parse(&mut blob).unwrap().device,
        k0::config::request::BootDevice::Sd
    );
    #[cfg(not(all(feature = "sd", feature = "ext4")))]
    assert!(parse(&mut blob).is_err());
}

#[test]
fn reset_policy_is_confined_to_an_explicit_full_handoff() {
    let policy = ("k0,on-failure", b"bootloader\0".as_slice());
    let mut fields = vec![
        policy,
        (SOURCE, b"APP\0/os/kernel.zip\0boot.img\0"),
        ("k0,manifest", b"/os/latest.json\0"),
        ("k0,handoff", &[0, 0, 0, 2]),
        ("k0,archive-sha256", &[1; 32]),
        ("k0,kernel-version", b"test\0"),
    ];
    assert_eq!(parse(&mut tree(&fields)).is_ok(), cfg!(feature = "handoff"));
    for extra in [MARKER, policy] {
        fields.push(extra);
        assert!(parse(&mut tree(&fields)).is_err());
        fields.pop();
    }
    assert!(parse(&mut tree(&[policy])).is_err());
}

#[cfg(feature = "ext4")]
#[test]
fn diagnostic_member_errors_are_reported_by_the_probe() {
    for name in [b"boot.img\0".as_slice(), b"../bad\0"] {
        let mut blob = tree(&[
            MARKER,
            ("k0,trace", &[0; 361]),
            ("k0,partition", b"APP\0"),
            ("k0,app", &[0; 512]),
            ("k0,file", b"/file.zip\0"),
            ("k0,member", name),
            ("k0,file-data", &[0; 4100]),
        ]);
        let partition = parse(&mut blob).unwrap().probe.partition.unwrap();
        assert!(partition.file.unwrap().member.is_some());
    }
}

#[test]
fn source_boundaries_leave_room_for_the_working_override_only_on_plans() {
    for extra in [0, 1] {
        let label = "p".repeat(36 + extra);
        let path = "p".repeat(254 + extra);
        let member = "m".repeat(64 + extra);
        for (location, enabled) in [
            (
                format!("{label}\0/{path}\0{member}\0"),
                cfg!(all(feature = "ext4", feature = "zip")),
            ),
            (format!("{label}\0/a\0"), cfg!(feature = "ext4")),
            (format!("APP\0/{path}\0"), cfg!(feature = "ext4")),
            (
                format!("APP\0/a\0{member}\0"),
                cfg!(all(feature = "ext4", feature = "zip")),
            ),
        ] {
            let mut blob = tree(&[MARKER, (SOURCE, location.as_bytes())]);
            assert_eq!(parse(&mut blob).is_ok(), enabled && extra == 0);
        }
        let plan = format!("APP\0/{}\0", "p".repeat(246 + extra));
        let mut blob = tree(&[
            (SOURCE, plan.as_bytes()),
            ("k0,handoff", &[0, 0, 0, 2]),
            ("k0,signed-plan", &[]),
        ]);
        assert_eq!(
            parse(&mut blob).is_ok(),
            cfg!(all(feature = "split", feature = "handoff")) && extra == 0
        );
    }
}

#[test]
fn signed_plan_excludes_per_kit_and_diagnostic_overrides() {
    let source = (SOURCE, b"APP\0/kernels/plan.bin\0".as_slice());
    let request = [
        source,
        ("k0,handoff", &[0, 0, 0, 2]),
        ("k0,signed-plan", &[]),
    ];
    let mut blob = tree(&request);
    if cfg!(all(feature = "split", feature = "handoff")) {
        let request = parse(&mut blob).unwrap().verification.unwrap();
        assert!(request.signed_plan && request.kernel_version.is_none());
    } else {
        assert!(parse(&mut blob).is_err());
    }
    for conflict in [
        MARKER,
        ("k0,manifest", b"/kernels/kit.bin\0"),
        ("k0,kernel-version", b"version\0"),
        ("k0,kit-sha256", &[1; 32]),
        ("k0,archive-sha256", &[2; 32]),
        ("k0,signed-plan", &[]),
        ("k0,wdt-probe", b"service\0"),
        ("k0,trace", &[0; 361]),
    ] {
        let mut fields = request.to_vec();
        fields.push(conflict);
        let mut input = tree(&fields);
        let before = input.clone();
        assert!(parse(&mut input).is_err());
        assert_eq!(input, before);
    }
    let mut fields = request;
    fields[0] = (SOURCE, b"APP\0/os/kernel.zip\0boot.img\0");
    assert!(parse(&mut tree(&fields)).is_err());
}

#[test]
fn signed_result_needs_an_exclusive_zeroed_field_and_embedded_fallback() {
    use k0::config::request::{Profile, TrialState};
    use k0::formats::k0br::SIZE as RESULT_SIZE;
    let fields = [
        (SOURCE, b"APP\0/kernels/plan.bin\0".as_slice()),
        ("k0,handoff", &[0, 0, 0, 2]),
        ("k0,signed-plan", &[]),
        ("k0,profile", b"dev\0"),
        ("k0,boot-result", &[0; RESULT_SIZE]),
        ("k0,trial-state", b"app-tail-v1\0"),
    ];
    let mut blob = tree(&fields);
    let before = blob.clone();
    if cfg!(all(feature = "split", feature = "handoff")) {
        let inputs = parse(&mut blob).unwrap();
        #[cfg(feature = "split")]
        reporting::for_request(&inputs).unwrap();
        let request = inputs.verification.unwrap();
        assert_eq!(request.profile, Profile::Dev);
        assert_eq!(request.trial_state, Some(TrialState::AppTailV1));
        assert_eq!(inputs.boot_result.unwrap(), &[0; RESULT_SIZE]);
        assert_eq!(blob, before);
    } else {
        assert!(parse(&mut blob).is_err());
    }
    let invalid = |props: &[(&str, &[u8])]| {
        let mut blob = tree(props);
        let before = blob.clone();
        assert!(parse(&mut blob).is_err());
        assert_eq!(blob, before);
    };
    for extra in [
        fields[3],
        fields[4],
        fields[5],
        ("k0,on-failure", b"bootloader\0"),
    ] {
        let mut props = fields.to_vec();
        props.push(extra);
        invalid(&props);
    }
    for (index, data) in [
        (3, b"dev".as_slice()),
        (3, b"Dev\0"),
        (4, &[0; 128]), // Obsolete report reservation.
        (4, &[1; RESULT_SIZE]),
        (4, &[0; RESULT_SIZE - 1]),
        (4, &[0; RESULT_SIZE + 1]),
        (5, b"automatic\0"),
    ] {
        let mut props = fields;
        props[index].1 = data;
        invalid(&props);
    }
    let mut props = fields.to_vec();
    props.remove(4);
    invalid(&props);
    for field in &fields[3..] {
        invalid(&[*field]);
    }
}

#[cfg(all(feature = "split", feature = "handoff"))]
#[test]
fn mocha_report_checks_the_medium_and_partition_without_pinning_a_path() {
    use k0::formats::k0br::SIZE as RESULT_SIZE;
    for (location, device, medium) in [
        (b"APP\0/new/plan\0".as_slice(), b"emmc\0".as_slice(), 1),
        (b"OS-B\0/boot/next\0", b"emmc\0", 1),
        (b"APP\0/new/plan\0", b"sd\0", 2),
    ] {
        if device == b"sd\0" && !cfg!(feature = "sd") {
            continue;
        }
        let mut props = vec![
            (SOURCE, location),
            ("k0,boot-device", device),
            ("k0,handoff", &[0, 0, 0, 2]),
            ("k0,signed-plan", &[]),
        ];
        for report in [false, true] {
            if report {
                props.push(("k0,boot-result", &[0; RESULT_SIZE]));
            }
            let mut blob = tree(&props);
            let before = blob.clone();
            let inputs = parse(&mut blob).unwrap();
            let output = reporting::for_request(&inputs).unwrap();
            assert_eq!(inputs.boot_result.is_some(), report);
            if report {
                use k0::formats::k0br::field;
                let bytes = output.embedded(b"kernel");
                let label = location.split(|b| *b == 0).next().unwrap();
                assert_eq!(bytes[field::MEDIUM], medium);
                assert_eq!(usize::from(bytes[field::LABEL_SIZE]), label.len());
                assert_eq!(&bytes[field::LABEL..][..label.len()], label);
            }
            assert_eq!(blob, before);
        }
    }
}

#[cfg(all(feature = "split", feature = "handoff"))]
#[test]
fn report_v2_preserves_requested_storage_on_fallback() {
    use k0::formats::k0br::SIZE as RESULT_SIZE;
    for (device, medium) in [(b"emmc\0".as_slice(), 1), (b"sd\0", 2)] {
        if medium == 2 && !cfg!(feature = "sd") {
            continue;
        }
        let mut props = [
            (SOURCE, b"OS-B\0/boot/boot-plan.bin\0".as_slice()),
            ("k0,boot-device", device),
            ("k0,handoff", &[0, 0, 0, 2]),
            ("k0,signed-plan", &[]),
            ("k0,boot-result", &[0; RESULT_SIZE]),
        ];
        let mut blob = tree(&props);
        let inputs = parse(&mut blob).unwrap();
        let report = reporting::for_request(&inputs).unwrap().embedded(b"kernel");
        assert_eq!(report.len(), RESULT_SIZE);
        assert_eq!(&report[..7], b"K0BR\x02\x02\x00");
        assert_eq!(&report[128..130], &[medium, 4]);
        assert_eq!(&report[130..134], b"OS-B");
        assert!(report[134..].iter().all(|&b| b == 0));
        for bad in [
            &[0; RESULT_SIZE - 1][..],
            &[0; RESULT_SIZE + 1],
            &[1; RESULT_SIZE],
        ] {
            props[4].1 = bad;
            assert!(parse(&mut tree(&props)).is_err());
        }
    }
}
