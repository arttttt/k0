#![forbid(unsafe_code)]

use k0::linux::mark_handoff;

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
fn separate_location_from_probe_buffers() {
    for (value, member) in [
        (b"OS\0/one.img\0".as_slice(), None),
        (b"OS\0/one.img\0two\0".as_slice(), Some("two")),
    ] {
        let mut blob = tree(&[MARKER, (SOURCE, value)]);
        let original = blob.clone();
        let result = mark_handoff(&mut blob);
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
            assert!(mark_handoff(&mut blob).is_err());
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
        assert!(mark_handoff(&mut blob).is_err());
        assert_eq!(blob, original);
    }
}
