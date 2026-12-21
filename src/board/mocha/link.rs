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
    let script = "src/board/mocha/layout.ld";
    println!("cargo::rerun-if-changed={script}");
    println!("cargo::rustc-link-arg-bin=k0=-T{script}");
    println!("cargo::rustc-link-arg-bin=k0=--no-pie");
}
