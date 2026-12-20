#![cfg(feature = "verify")]
#![forbid(unsafe_code)]

use k0::loader::release::manifest::verify;
use std::{env, fs};

const DEVICE: &str = "mocha";
const SYSTEM: &str = "smokemainline-armhf-v1";

#[test]
fn malformed_envelopes_fail_closed() {
    let placeholder = [0; 32];
    for data in [
        b"".as_slice(),
        b"{}",
        b"{\"payload\": \"\"}\n",
        b"{\"payload\": \"{}\", \"signature\": \"\"}\n",
        &[0xff; 1025],
    ] {
        assert!(verify(data, &placeholder, DEVICE, SYSTEM, None).is_none());
    }
}

#[test]
fn original_kernel_1_release() {
    let (path, public) = match (env::var_os("K0_TEST_MANIFEST"), env::var_os("K0_TEST_KEY")) {
        (None, None) => return,
        (Some(path), Some(public)) => (path, public),
        _ => panic!("Set both K0_TEST_MANIFEST and K0_TEST_KEY"),
    };
    let raw = fs::read(public).unwrap();
    let key: &[u8; 32] = raw.as_slice().try_into().expect("raw public key");
    let envelope = fs::read_to_string(path).unwrap();
    let signed = envelope.as_bytes();
    let manifest = verify(signed, key, DEVICE, SYSTEM, None).unwrap();
    assert_eq!(manifest.size, 10_743_146);
    assert_eq!(
        verify(
            signed,
            key,
            DEVICE,
            SYSTEM,
            Some("7.3.9-smoke-f4277af8b3ed")
        )
        .as_ref(),
        Some(&manifest)
    );
    assert!(verify(signed, key, DEVICE, SYSTEM, Some("7.3.9")).is_none());
    assert_eq!(
        manifest.sha256,
        [
            0xc4, 0x8f, 0xd1, 0xad, 0xc9, 0x7a, 0x6a, 0xd9, 0x2a, 0xf7, 0xe3, 0x52, 0x37, 0x9b,
            0x17, 0x1f, 0x0d, 0x79, 0xa7, 0xcb, 0xb8, 0x9a, 0xea, 0xb9, 0x6a, 0x01, 0xa6, 0xeb,
            0x78, 0xc2, 0x40, 0x23,
        ]
    );
    assert!(verify(signed, key, "other", SYSTEM, None).is_none());
    assert!(verify(signed, key, DEVICE, "other", None).is_none());

    // Keep valid Base64 syntax while changing the signature itself.
    let marker = "\"signature\": \"";
    let i = envelope.find(marker).unwrap() + marker.len();
    let mut changed = signed.to_vec();
    changed[i] = if changed[i] == b'A' { b'B' } else { b'A' };
    assert!(verify(&changed, key, DEVICE, SYSTEM, None).is_none());

    for (from, to) in [
        ("10743146", "10743147"),
        ("10743146", "20971521"),
        ("10743146", "0"),
        ("10743146", r#"10743146,\"size\":1"#),
        ("10743146", r#"10743146,\"tag\":\"kernel-1\""#),
        ("kernel-1/", "kernel-2/"),
        ("\"payload\": ", "\"payload\":"),
        ("\"}\n", "\", \"extra\": 0}\n"),
        ("\"}\n", "\"}"),
        ("==", "!!"),
    ] {
        let changed = envelope.replacen(from, to, 1);
        assert_ne!(changed, envelope);
        assert!(verify(changed.as_bytes(), key, DEVICE, SYSTEM, None).is_none());
    }
}
