#![forbid(unsafe_code)]

use k0::linux::chosen::{Error, prepare};

const MARKER: &str = "1-1234abcd";

// A reservation before the root, and a sibling with a property after /chosen.
fn tree(count: usize, properties: &[(&str, &[u8])]) -> Vec<u8> {
    let mut blob = vec![0; 40];
    blob.extend(0x2000_0000u64.to_be_bytes());
    blob.extend(0x1000u64.to_be_bytes());
    blob.extend([0; 16]);
    let mut names = b"status\0".to_vec();
    blob.extend(1u32.to_be_bytes());
    blob.extend([0; 4]);
    for _ in 0..count {
        blob.extend(1u32.to_be_bytes());
        blob.extend(b"chosen\0\0");
        for (name, value) in properties {
            blob.extend(3u32.to_be_bytes());
            blob.extend((value.len() as u32).to_be_bytes());
            blob.extend((names.len() as u32).to_be_bytes());
            blob.extend_from_slice(value);
            blob.resize(blob.len().next_multiple_of(4), 0);
            names.extend(name.as_bytes());
            names.push(0);
        }
        blob.extend(2u32.to_be_bytes());
    }
    blob.extend(1u32.to_be_bytes());
    blob.extend(b"bus\0");
    for word in [3u32, 3, 0, 0x6f6b_0000, 2, 2, 9] {
        blob.extend(word.to_be_bytes());
    }
    let strings = blob.len() as u32;
    let len = names.len() as u32;
    blob.extend(names);
    let header = [
        0xd00d_feed,
        strings + len,
        72,
        strings,
        40,
        17,
        16,
        0,
        len,
        strings - 72,
    ];
    for (out, word) in blob.as_chunks_mut::<4>().0.iter_mut().zip(header) {
        out.copy_from_slice(&word.to_be_bytes());
    }
    blob
}

fn populate(blob: &mut [u8]) -> Result<usize, Error> {
    prepare(
        blob,
        "quiet",
        0x8100_0000..0x8112_3456,
        Some((c"k0,probe", MARKER)),
    )
}

#[test]
fn changes_only_chosen_and_preserves_unused_capacity() {
    let expected = tree(
        1,
        &[
            ("bootargs", b"quiet\0"),
            ("linux,initrd-start", &0x8100_0000u32.to_be_bytes()),
            ("linux,initrd-end", &0x8112_3456u32.to_be_bytes()),
            ("k0,probe", b"1-1234abcd\0"),
        ],
    );
    for extra in [0, 16_000] {
        let mut blob = tree(1, &[]);
        blob.resize(expected.len() + extra, 0xa5);
        let n = populate(&mut blob).unwrap();
        assert_eq!(&blob[..n], expected);
        assert!(blob[n..].iter().all(|&b| b == 0xa5));
        assert_unchanged(blob, Error::Chosen);
    }
    let mut short = tree(1, &[]);
    short.resize(expected.len() - 1, 0xa5);
    assert_unchanged(short, Error::Space);
}

fn assert_unchanged(mut blob: Vec<u8>, error: Error) {
    let before = blob.clone();
    assert_eq!(populate(&mut blob), Err(error));
    assert_eq!(blob, before);
}

#[test]
fn rejects_missing_duplicate_or_populated_chosen() {
    for mut blob in [tree(0, &[]), tree(2, &[]), tree(1, &[("test", b"")])] {
        blob.extend([0; 256]);
        assert_unchanged(blob, Error::Chosen);
    }
}

#[test]
fn validates_blocks_and_tokens_past_chosen_before_writing() {
    let mut blob = tree(1, &[]);
    for n in 0..blob.len() {
        assert_unchanged(blob[..n].to_vec(), Error::Tree);
    }
    blob.extend([0xa5; 256]);
    for i in [
        0, 4, 8, 12, 16, 20, 24, 32, 36, 56, 72, 76, 100, 104, 108, 112, 120, 124, 128, 138,
    ] {
        let mut bad = blob.clone();
        bad[i] = 0xff;
        assert_unchanged(bad, Error::Tree);
    }
    blob[40..48].fill(0xff);
    assert_unchanged(blob, Error::Tree);
}

#[test]
fn validates_callers_strings_and_initrd() {
    let mut blob = tree(1, &[]);
    blob.extend([0; 256]);
    let before = blob.clone();
    for (args, marker) in [("a\0b", MARKER), ("ok", "a\0b"), ("ok", "")] {
        assert_eq!(
            prepare(&mut blob, args, 1..2, Some((c"k0,probe", marker))),
            Err(Error::String)
        );
        assert_eq!(blob, before);
    }
    for start in [0, 2, 3] {
        let result = prepare(&mut blob, "ok", start..2, Some((c"k0,probe", MARKER)));
        assert_eq!(result, Err(Error::Initrd));
        assert_eq!(blob, before);
    }
}

#[test]
fn ordinary_release_has_only_linux_properties() {
    let expected = tree(
        1,
        &[
            ("bootargs", b"quiet\0"),
            ("linux,initrd-start", &0x8100_0000u32.to_be_bytes()),
            ("linux,initrd-end", &0x8112_3456u32.to_be_bytes()),
        ],
    );
    let mut blob = tree(1, &[]);
    blob.resize(expected.len(), 0);
    for name in [c"", c"bootargs", c"linux,initrd-end", c"bad/name"] {
        let original = blob.clone();
        assert_eq!(
            prepare(&mut blob, "quiet", 1..2, Some((name, "x"))),
            Err(Error::String)
        );
        assert_eq!(blob, original);
    }
    let size = prepare(&mut blob, "quiet", 0x8100_0000..0x8112_3456, None).unwrap();
    assert_eq!(size, expected.len());
    assert_eq!(blob, expected);
}
