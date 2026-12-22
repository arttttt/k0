#![forbid(unsafe_code)]

use k0::linux::chosen::{Error, prepare};

const TOTAL: usize = 4;
const STRINGS: usize = 12;
const CELL: usize = size_of::<u32>();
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

#[test]
fn dev_requires_one_exact_stdout_path_and_no_prior_result() {
    use k0::linux::chosen::prepare_with;
    let stdout = Some(c"serial0:115200n8");
    let path = ("stdout-path", b"serial0:115200n8\0".as_slice());
    let report = [0x55; k0::formats::k0br::SIZE];
    let write = |blob: &mut [u8]| {
        prepare_with(
            blob,
            "dev",
            1..2,
            None,
            stdout,
            Some((c"k0,boot-result", &report)),
        )
    };
    for props in [
        vec![],
        vec![path, path],
        vec![("stdout-path", b"serial1:115200n8\0")],
        vec![("stdout-path", b"serial0:115200n8")],
        vec![path, ("k0,boot-result", &report)],
        vec![path, ("bootargs", b"init=/bad\0")],
    ] {
        let mut blob = tree(1, &props);
        blob.resize(blob.len() + 1024, 0);
        let before = blob.clone();
        assert!(inspect(&blob, stdout).is_err());
        assert!(write(&mut blob).is_err());
        assert_eq!(blob, before);
    }
    let mut original = tree(1, &[path]);
    assert!(inspect(&original, stdout).is_ok());
    assert!(inspect(&original, None).is_err());
    let before = original.clone();
    assert_eq!(write(&mut original), Err(Error::Space));
    assert_eq!(original, before);
    original.resize(original.len() + 1024, 0);
    let n = write(&mut original).unwrap();
    assert_eq!(
        original[..n]
            .windows(report.len())
            .filter(|b| *b == report)
            .count(),
        1
    );
    assert_eq!(
        original[..n]
            .windows(path.1.len())
            .filter(|b| *b == path.1)
            .count(),
        1
    );
}

#[test]
fn binary_property_is_independent_of_the_loader() {
    use k0::linux::chosen::prepare_with;
    let mut blob = tree(1, &[]);
    blob.extend([0; 512]);
    let extra = Some((c"test,marker", "ok"));
    for key in [
        c"",
        c"test,marker",
        c"bad/key",
        c"bootargs",
        c"stdout-path",
        c"linux,initrd-start",
    ] {
        let before = blob.clone();
        assert_eq!(
            prepare_with(&mut blob, "x", 1..2, extra, None, Some((key, &[1]))),
            Err(Error::String)
        );
        assert_eq!(blob, before);
    }
    let key = c"test,binary";
    assert_eq!(
        prepare_with(&mut blob, "x", 1..2, extra, None, Some((key, &[]))),
        Err(Error::String)
    );
    for size in [3, 128, 176] {
        let mut copy = blob.clone();
        let data = vec![0x99; size];
        let n = prepare_with(&mut copy, "x", 1..2, extra, None, Some((key, &data))).unwrap();
        assert!(copy[..n].windows(size).any(|bytes| bytes == data));
    }
}

#[test]
fn edited_tree_limit_includes_inserted_properties() {
    let mut sample = tree(1, &[]);
    let size = sample.len();
    sample.resize(size + 1024, 0);
    let growth = populate(&mut sample).unwrap() - size;
    let limit = 2 * 1024 * 1024;
    for (input, expected) in [
        (limit - 16 * 1024, Ok(limit - 16 * 1024 + growth)),
        (limit - growth, Ok(limit)),
        (limit - growth + 1, Err(Error::Space)),
    ] {
        let mut blob = tree(1, &[]);
        let strings = u32::from_be_bytes(blob[12..16].try_into().unwrap());
        blob[4..8].copy_from_slice(&(input as u32).to_be_bytes());
        blob[32..36].copy_from_slice(&(input as u32 - strings).to_be_bytes());
        blob.resize(input + 16 * 1024, 0);
        assert_eq!(populate(&mut blob), expected);
    }
}

#[test]
fn firmware_padding_is_not_accepted_for_editing() {
    let mut blob = tree(1, &[]);
    let mut strings = 0;
    for at in [STRINGS, TOTAL] {
        let field = &mut blob[at..at + CELL];
        let old = u32::from_be_bytes(field.try_into().unwrap());
        if at == STRINGS {
            strings = old as usize;
        }
        field.copy_from_slice(&(old + CELL as u32).to_be_bytes());
    }
    blob.splice(strings..strings, [0; CELL]);
    assert!(k0::formats::fdt::visit_nodes(&blob, |_| Some(())).is_some());
    assert_unchanged(blob, Error::Tree);
}

fn inspect(blob: &[u8], stdout: Option<&core::ffi::CStr>) -> Result<usize, Error> {
    let mut policy = k0::linux::chosen::Policy::new(stdout);
    k0::formats::fdt::visit_packed(blob, |path, item| {
        policy.observe(path, item);
        true
    })
    .ok_or(Error::Tree)?;
    policy.finish()
}

#[test]
fn chosen_forbids_children_unit_addresses_and_padding_tokens() {
    const NOP: u32 = 4;
    const BEGIN_NODE: u32 = 1;
    const END_NODE: u32 = 2;
    const STRUCTURE_SIZE: usize = 36;
    const ROOT: usize = 72;
    fn insert(mut blob: Vec<u8>, at: usize, tokens: &[u8]) -> Vec<u8> {
        blob.splice(at..at, tokens.iter().copied());
        for pos in [TOTAL, STRINGS, STRUCTURE_SIZE] {
            let field = &mut blob[pos..pos + CELL];
            let length = u32::from_be_bytes(field.try_into().unwrap());
            field.copy_from_slice(&(length + tokens.len() as u32).to_be_bytes());
        }
        blob
    }
    let empty = tree(1, &[]);
    let start = inspect(&empty, None).unwrap();
    let nop = NOP.to_be_bytes();
    assert_unchanged(insert(empty.clone(), start, &nop), Error::Chosen);
    let mut child = BEGIN_NODE.to_be_bytes().to_vec();
    child.extend(b"foo\0");
    child.extend(END_NODE.to_be_bytes());
    assert_unchanged(insert(empty.clone(), start, &child), Error::Chosen);
    // Keep one valid /chosen so missing it cannot explain the rejection.
    let mut unit = insert(tree(2, &[]), start, &[0; CELL]);
    unit[start - 2..start].copy_from_slice(b"@0");
    assert_unchanged(unit, Error::Chosen);

    let stdout = c"serial0";
    let serial = tree(1, &[("stdout-path", stdout.to_bytes_with_nul())]);
    let end = start + serial.len() - empty.len() - b"stdout-path\0".len();
    for at in [start, end] {
        assert_eq!(
            inspect(&insert(serial.clone(), at, &nop), Some(stdout)),
            Err(Error::Chosen)
        );
    }
    let bus = empty.windows(CELL).position(|w| w == b"bus\0").unwrap() + CELL;
    let strings = u32::from_be_bytes(empty[STRINGS..STRINGS + CELL].try_into().unwrap()) as usize;
    for at in [ROOT, bus, strings - CELL] {
        let mut valid = insert(empty.clone(), at, &nop);
        valid.extend([0; 256]);
        assert!(populate(&mut valid).is_ok());
    }
}

#[cfg(feature = "app-profile")]
#[test]
fn profile_output_requires_a_unique_bounded_placeholder() {
    use k0::probe::profile::{EMPTY, PROPERTY, Slot};
    let name = PROPERTY.to_str().unwrap();
    let value = format!("{EMPTY}\0");
    let field = (name, value.as_bytes());
    assert!(Slot::locate(&tree(1, &[])).is_none());
    assert!(Slot::locate(&tree(1, &[field, field])).is_none());
    assert!(Slot::locate(&tree(1, &[(name, b"wrong\0")])).is_none());
    let blob = tree(1, &[field]);
    let slot = Slot::locate(&blob).unwrap();
    let actual = slot.range(0, blob.len() as u32).unwrap();
    assert_eq!(
        &blob[actual.start as usize..actual.end as usize],
        EMPTY.as_bytes()
    );
    assert!(slot.range(0, actual.end).is_none());
    assert!(slot.range(0, actual.end + 1).is_some());
    assert!(slot.range(u32::MAX, blob.len() as u32).is_none());
}
