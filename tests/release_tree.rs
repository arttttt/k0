#![forbid(unsafe_code)]

// Supply the unpacked release DTB and an output path to run this fixture.
// The normal test suite exercises the writer on synthetic trees.
#[path = "../src/board/mocha/args.rs"]
mod args;
#[path = "../src/board/mocha/tree.rs"]
mod tree;

#[test]
#[ignore = "requires a release DTB"]
fn prepare_mocha_tree() {
    let original = std::fs::read(std::env::var("K0_TEST_DTB").unwrap()).unwrap();
    assert!(tree::compatible(&original, None));
    for field in [
        b"xiaomi,mocha".as_slice(),
        b"arm,psci-0.2",
        b"ramoops@fd400000",
        b"memory@80000000",
    ] {
        let mut bad = original.clone();
        let pos = bad.windows(field.len()).position(|s| s == field).unwrap();
        bad[pos] ^= 1;
        assert!(!tree::compatible(&bad, None));
    }
    let mut copy = original.clone();
    copy.resize(copy.len() + 16 * 1024, 0);
    let mut buffer = [0; 512];
    let command = args::compose(
        k0::config::request::Profile::Public,
        "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet",
        "mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=TEST root=/ignore",
        &mut buffer,
    )
    .unwrap();
    let size = k0::linux::chosen::prepare(
        &mut copy,
        command,
        0x847b4000..0x84967981,
        Some((c"k0,probe", "1-01234567")),
    )
    .unwrap();
    std::fs::write(std::env::var("K0_TEST_OUTPUT").unwrap(), &copy[..size]).unwrap();
}

#[cfg(all(feature = "logo", feature = "split"))]
mod framebuffer {
    use super::tree;
    use k0::linux::{framebuffer::Rgba, visit_nodes};

    const DC: u32 = 17;
    const SCREEN: Rgba = Rgba {
        address: 0x8740_0000,
        width: 1536,
        height: 2048,
    };

    fn fixture(request: &[u8], dc: u32, chosen_first: bool) -> Vec<u8> {
        let mut blob = vec![0; 56];
        let mut names = Vec::new();
        let mut prop = |out: &mut Vec<u8>, name: &str, value: &[u8]| {
            out.extend(3u32.to_be_bytes());
            out.extend((value.len() as u32).to_be_bytes());
            out.extend((names.len() as u32).to_be_bytes());
            out.extend(value);
            out.resize(out.len().next_multiple_of(4), 0);
            names.extend(name.as_bytes());
            names.push(0);
        };
        fn begin(out: &mut Vec<u8>, name: &str) {
            out.extend(1u32.to_be_bytes());
            out.extend(name.as_bytes());
            out.push(0);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        let end = 2u32.to_be_bytes();
        begin(&mut blob, "");
        prop(&mut blob, "k0,framebuffer-handoff-v1", request);
        for chosen in [chosen_first, !chosen_first] {
            if chosen {
                begin(&mut blob, "chosen");
            } else {
                begin(&mut blob, "reserved-memory");
                for key in ["#address-cells", "#size-cells"] {
                    prop(&mut blob, key, &2u32.to_be_bytes());
                }
                prop(&mut blob, "ranges", &[]);
                begin(&mut blob, "existing");
                blob.extend(end);
            }
            blob.extend(end);
        }
        begin(&mut blob, "host1x@50000000");
        begin(&mut blob, "dc@54200000");
        prop(&mut blob, "compatible", b"nvidia,tegra124-dc\0");
        prop(&mut blob, "phandle", &dc.to_be_bytes());
        for _ in 0..3 {
            blob.extend(end);
        }
        blob.extend(9u32.to_be_bytes());
        let strings = blob.len() as u32;
        blob.extend(names.iter().copied());
        let words = [
            0xd00d_feed,
            blob.len() as u32,
            56,
            strings,
            40,
            17,
            16,
            0,
            names.len() as u32,
            strings - 56,
        ];
        for (out, v) in blob.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            out.copy_from_slice(&v.to_be_bytes());
        }
        blob
    }

    #[test]
    fn only_a_matching_display_reference_requests_scanout() {
        for value in [0, u32::MAX, DC + 1] {
            assert_eq!(
                tree::display(&fixture(&value.to_be_bytes(), DC, true), None),
                None
            );
            if value != DC + 1 {
                assert_eq!(
                    tree::display(&fixture(&value.to_be_bytes(), value, true), None),
                    None
                );
            }
        }
        for bytes in [&[][..], &[0, 0, 17], &[0, 0, 0, 17, 0]] {
            assert_eq!(tree::display(&fixture(bytes, DC, false), None), None);
        }
    }

    #[test]
    fn both_orders_preserve_the_plain_tree_and_reserve_exact_pixels() {
        for order in [false, true] {
            let plain = fixture(&DC.to_be_bytes(), DC, order);
            assert_eq!(tree::display(&plain, None), Some(DC));
            let mut out = vec![0; 4096];
            let n = SCREEN.publish(&plain, DC, &mut out).unwrap();
            assert!(SCREEN.publish(&plain, DC, &mut out[..n - 1]).is_none());
            assert_eq!(SCREEN.publish(&plain, DC, &mut out[..n]), Some(n));
            let mut found = (false, false, false);
            visit_nodes(&out[..n], |node| {
                if node.name == b"existing" {
                    found.2 = true;
                }
                if node.name == b"framebuffer@87400000" {
                    let [reg, no_map, display] =
                        node.properties([b"reg", b"no-map", b"display"])?;
                    assert_eq!(reg?, &0x87400000_0000000000c00000u128.to_be_bytes());
                    match (no_map, display) {
                        (Some([]), None) => found.0 = true,
                        (None, Some(handle)) if handle == DC.to_be_bytes() => found.1 = true,
                        _ => panic!(),
                    }
                }
                Some(())
            })
            .unwrap();
            assert_eq!(found, (true, true, true));
            assert_eq!(plain, fixture(&DC.to_be_bytes(), DC, order));
        }
    }
}
