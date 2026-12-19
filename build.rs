#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(embedded_kernel)");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("none") {
        return;
    }
    println!("cargo::rerun-if-env-changed=ZIMAGE");
    if let Some(path) = env::var_os("ZIMAGE").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path).canonicalize().expect("invalid ZIMAGE");
        println!("cargo::rerun-if-changed={}", path.display());
        println!("cargo::rustc-env=K0_ZIMAGE={}", path.display());
        println!("cargo::rustc-cfg=embedded_kernel");
    }
    if env::var_os("CARGO_FEATURE_MOCHA").is_some() {
        let script = "src/board/mocha/layout.ld";
        println!("cargo::rerun-if-changed={script}");
        println!("cargo::rustc-link-arg-bin=k0=-T{script}");
        println!("cargo::rustc-link-arg-bin=k0=--no-pie");
    }
}
