//! The Mocha port selects its SoC adapter and linker layout.
pub fn configure(verify: bool) {
    #[cfg(feature = "storage")]
    super::compile_tree("src/board/mocha/mocha.dts");
    println!("cargo::rustc-check-cfg=cfg(soc, values(\"tegra124\"))");
    println!("cargo::rustc-cfg=soc=\"tegra124\"");
    const NORMAL_STACK: usize = 8 * 1024;
    const VERIFY_STACK: usize = 32 * 1024;
    let stack = if verify { VERIFY_STACK } else { NORMAL_STACK };
    println!("cargo::rustc-link-arg-bin=k0=--defsym=__stack_bytes={stack}");
    // LLD requires a literal for FILL. Render it and the scanner symbol
    // from one repeated byte (FILL and LONG have different byte orders).
    const STACK_FILL_BYTE: u8 = 0xa5;
    let fill = u32::from_ne_bytes([STACK_FILL_BYTE; size_of::<u32>()]);
    let script = include_str!("layout.ld").replace("@STACK_FILL@", &format!("{fill:#010x}"));
    let path = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("layout.ld");
    std::fs::write(&path, script).expect("write Mocha linker script");
    println!("cargo::rerun-if-changed=src/board/mocha/layout.ld");
    println!("cargo::rustc-link-arg-bin=k0=-T{}", path.display());
    println!("cargo::rustc-link-arg-bin=k0=--no-pie");
}
