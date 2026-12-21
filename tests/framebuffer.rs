#![forbid(unsafe_code)]
#![cfg(feature = "display")]

use k0::{
    boot::framebuffer::{Framebuffer, PixelFormat},
    formats::fdt::{Device, visit_nodes},
    linux::handoff,
};

const DC: u32 = 17;
struct Controller;

impl Device for Controller {
    const PATH: &'static str = "/bus@1/display@2";
    const COMPATIBLE: &'static str = "test,display";
}

const SCREEN: Framebuffer = Framebuffer {
    address: 0x8740_0000,
    width: 1536,
    height: 2048,
    stride: 6144,
    format: PixelFormat::Rgba8888,
};

fn publish(tree: &mut [u8]) -> Option<usize> {
    handoff::publish::<Controller>(tree, SCREEN)
}

fn fixture(request: &[u8], dc: u32, chosen_first: bool) -> Vec<u8> {
    tree(request, dc, chosen_first, None)
}

fn tree(request: &[u8], dc: u32, chosen_first: bool, child: Option<&str>) -> Vec<u8> {
    controller_tree(request, dc, chosen_first, child, b"test,display\0", dc)
}

fn controller_tree(
    request: &[u8],
    dc: u32,
    chosen_first: bool,
    child: Option<&str>,
    compatible: &[u8],
    alias: u32,
) -> Vec<u8> {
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
    prop(&mut blob, "phandle", &(DC + 2).to_be_bytes());
    prop(&mut blob, "k0,framebuffer-handoff-v1", request);
    for chosen in [chosen_first, !chosen_first] {
        if chosen {
            begin(&mut blob, "chosen");
            if let Some(name) = child {
                begin(&mut blob, name);
                blob.extend(end);
            }
        } else {
            begin(&mut blob, "reserved-memory");
            for key in ["#address-cells", "#size-cells"] {
                prop(&mut blob, key, &2u32.to_be_bytes());
            }
            prop(&mut blob, "ranges", &[]);
            begin(&mut blob, "existing");
            prop(
                &mut blob,
                "reg",
                &0x90000000_0000000000001000u128.to_be_bytes(),
            );
            blob.extend(end);
        }
        blob.extend(end);
    }
    begin(&mut blob, "bus@1");
    prop(&mut blob, "status", b"okay\0");
    begin(&mut blob, "display@2");
    prop(&mut blob, "compatible", compatible);
    prop(&mut blob, "phandle", &dc.to_be_bytes());
    prop(&mut blob, "linux,phandle", &alias.to_be_bytes());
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
    blob.resize(4096, 0);
    blob
}

#[test]
fn only_a_matching_display_reference_requests_scanout() {
    for value in [0, u32::MAX, DC + 1] {
        assert_eq!(publish(&mut fixture(&value.to_be_bytes(), DC, true)), None);
        if value != DC + 1 {
            assert_eq!(
                publish(&mut fixture(&value.to_be_bytes(), value, true)),
                None
            );
        }
    }
    for bytes in [&[][..], &[0, 0, 17], &[0, 0, 0, 17, 0]] {
        assert_eq!(publish(&mut fixture(bytes, DC, false)), None);
    }
}

#[test]
fn either_node_order_preserves_siblings_and_reserves_exact_pixels() {
    for order in [false, true] {
        let plain = fixture(&DC.to_be_bytes(), DC, order);
        let mut out = plain.clone();
        let n = publish(&mut out).unwrap();
        let mut short = plain.clone();
        assert!(publish(&mut short[..n - 1]).is_none());
        assert_eq!(short, plain);
        assert_eq!(publish(&mut short[..n]), Some(n));
        assert_eq!(short, out);
        let mut found = (false, false, false);
        visit_nodes(&out[..n], |node| {
            if node.name == b"existing" {
                found.2 = true;
            }
            if node.name == b"framebuffer@87400000" {
                let [reg, no_map, display] = node.properties([b"reg", b"no-map", b"display"])?;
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
        let prior = out.clone();
        assert!(publish(&mut out).is_none());
        assert_eq!(out, prior);
    }
}

#[test]
fn refusal_is_atomic_for_disabled_parent_handle_collision_and_reserved_memory() {
    for (old, new) in [
        (b"okay\0".as_slice(), b"fail\0".as_slice()),
        (&(DC + 2).to_be_bytes()[..], &DC.to_be_bytes()[..]),
        (
            &0x90000000u32.to_be_bytes()[..],
            &SCREEN.address.to_be_bytes()[..],
        ),
    ] {
        let mut bad = fixture(&DC.to_be_bytes(), DC, true);
        let at = bad.windows(old.len()).position(|v| v == old).unwrap();
        bad[at..at + new.len()].copy_from_slice(new);
        let before = bad.clone();
        assert_eq!(publish(&mut bad), None);
        assert_eq!(bad, before);
    }
}

#[test]
fn an_existing_chosen_child_cannot_be_shadowed() {
    let mut blob = tree(&DC.to_be_bytes(), DC, true, Some("framebuffer@87400000"));
    let before = blob.clone();
    assert_eq!(publish(&mut blob), None);
    assert_eq!(blob, before);
}

#[test]
fn padded_rows_are_reserved_in_full() {
    let frame = Framebuffer {
        width: 10,
        height: 3,
        stride: 64,
        ..SCREEN
    };
    let mut blob = fixture(&DC.to_be_bytes(), DC, true);
    let len = handoff::publish::<Controller>(&mut blob, frame).unwrap();
    let mut nodes = 0;
    visit_nodes(&blob[..len], |node| {
        if node.name == b"framebuffer@87400000" {
            let [reg, stride] = node.properties([b"reg", b"stride"])?;
            assert_eq!(reg?, &0x87400000_00000000000000c0u128.to_be_bytes());
            if let Some(value) = stride {
                assert_eq!(value, &frame.stride.to_be_bytes());
            }
            nodes += 1;
        }
        Some(())
    })
    .unwrap();
    assert_eq!(nodes, 2);
}

#[test]
fn invalid_frame_extents_are_rejected_before_publication() {
    let original = fixture(&DC.to_be_bytes(), DC, true);
    for frame in [
        Framebuffer {
            stride: SCREEN.stride - 1,
            ..SCREEN
        },
        Framebuffer {
            address: u32::MAX,
            ..SCREEN
        },
        Framebuffer {
            stride: u32::MAX,
            ..SCREEN
        },
        Framebuffer { width: 0, ..SCREEN },
        Framebuffer {
            height: 0,
            ..SCREEN
        },
        Framebuffer {
            address: 0,
            ..SCREEN
        },
    ] {
        let mut blob = original.clone();
        assert_eq!(handoff::publish::<Controller>(&mut blob, frame), None);
        assert_eq!(blob, original);
    }
}

#[test]
fn controller_identity_requires_matching_compatible_and_alias() {
    for (compatible, alias) in [
        (b"other,display\0".as_slice(), DC),
        (b"test,display\0", DC + 1),
    ] {
        let mut blob = controller_tree(&DC.to_be_bytes(), DC, true, None, compatible, alias);
        let before = blob.clone();
        assert_eq!(publish(&mut blob), None);
        assert_eq!(blob, before);
    }
}
