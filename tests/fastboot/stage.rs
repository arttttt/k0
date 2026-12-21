//! Exercise the real board checks on a trusted local control image.
use super::*;
use k0::{
    boot::buffers::Buffers, config::request::Profile, linux::chosen, loader::stage::downloaded,
};
#[path = "../../src/board/mocha/args.rs"]
mod args;
#[path = "../../src/board/mocha/tree.rs"]
mod tree;

pub(super) fn prepare(data: &[u8]) -> bool {
    const FIRMWARE: &str = "mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=TEST";
    const TREE_ROOM: usize = 16 * 1024;
    let mut kernel = Vec::new();
    let mut initrd = Vec::new();
    let mut dt = Vec::new();
    let prepared = downloaded(
        data,
        |[k, r, t]| {
            kernel.resize(k as usize, 0);
            initrd.resize(r as usize, 0);
            dt.resize(t as usize + TREE_ROOM, 0);
            let kernel_base = 0x8400_0000;
            let initrd_base = kernel_base + k.next_multiple_of(4096);
            let tree_base = initrd_base + r.next_multiple_of(4096);
            Some(Buffers {
                starts: [kernel_base, initrd_base, tree_base],
                parts: [&mut kernel, &mut initrd, &mut dt],
            })
        },
        |base, buffers| {
            let mut line = [0; 512];
            let stdout = Some(c"serial0:115200n8");
            let Some(command) = args::compose(Profile::Dev, base, FIRMWARE, &mut line) else {
                return false;
            };
            let Some(rd) = buffers.ramdisk() else {
                return false;
            };
            let tree = &mut buffers.parts[2];
            tree::compatible(tree, stdout)
                && chosen::prepare_with(tree, command, rd, None, stdout, None).is_ok()
        },
    );
    if prepared.is_none() {
        assert!(kernel.iter().chain(&initrd).chain(&dt).all(|&b| b == 0));
        return false;
    }
    true
}

#[test]
#[ignore = "requires a trusted Mocha K0_CONTROL"]
fn pinned_image_must_also_match_the_board() {
    let source = std::fs::read(std::env::var("K0_CONTROL").unwrap()).unwrap();
    for field in [
        None,
        Some(b"xiaomi,mocha".as_slice()),
        Some(b"rdinit=/init"),
    ] {
        let mut image = source.clone();
        if let Some(name) = field {
            let at = image.windows(name.len()).rposition(|w| w == name).unwrap();
            let at = if name == b"rdinit=/init" {
                image.windows(name.len()).position(|w| w == name).unwrap()
            } else {
                at
            };
            image[at] ^= 1;
        }
        let mut ram = vec![0; image.len()];
        let mut session = Session::new("mocha", &mut ram, Sha256::digest(&image).into()).unwrap();
        let command = format!("download:{:08x}", image.len());
        assert!(matches!(
            session.receive(command.as_bytes(), reject),
            Reply::Data(_)
        ));
        assert_eq!(session.receive(&image, reject), Reply::Okay(b""));
        let mut checked = false;
        let reply = session.receive(b"boot", |data| {
            checked = true;
            prepare(data).then_some(())
        });
        assert!(checked);
        assert_eq!(matches!(reply, Reply::Boot(())), field.is_none());
    }
}
