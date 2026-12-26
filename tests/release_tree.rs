#![forbid(unsafe_code)]

// Supply the unpacked release DTB and an output path to run this fixture.
// The normal test suite exercises the writer on synthetic trees.
#[path = "../src/board/mocha/args.rs"]
mod args;
#[path = "../src/board/mocha/ram.rs"]
mod ram;
#[path = "../src/board/mocha/tree.rs"]
mod tree;

const TWO_GIB: u32 = 2048; // In MiB.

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
    let platform = args::CheckedArguments::new(
        "mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=TEST root=/ignore",
        &ram::layout(TWO_GIB).unwrap(),
    )
    .and_then(|checked| checked.platform())
    .unwrap();
    let command = args::compose(
        k0::config::request::Profile::Public,
        "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet",
        &platform,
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
    assert!(!tree::compatible(&copy[..size], None));

    // Exercise the board policy with a real dev tree as well as a public one.
    let output = std::env::var("K0_TEST_OUTPUT").unwrap();
    let stdout = c"serial0:115200n8";
    std::fs::write(&output, &original).unwrap();
    assert!(
        std::process::Command::new("fdtput")
            .args([
                "-t",
                "s",
                &output,
                "/chosen",
                "stdout-path",
                stdout.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success()
    );
    let dev = std::fs::read(&output).unwrap();
    assert!(tree::compatible(&dev, Some(stdout)));
    assert!(!tree::compatible(&dev, None));
    assert!(!tree::compatible(&original, Some(stdout)));
    std::fs::write(&output, &copy[..size]).unwrap();
}
