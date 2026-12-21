//! Board selection for the Cargo build script. Keep host tests board-free.
#[cfg(feature = "mocha")]
#[path = "mocha/link.rs"]
mod port;
pub use port::configure;

#[cfg(feature = "storage")]
fn compile_tree(source: &str) {
    use std::{env, path::PathBuf, process::Command};
    println!("cargo::rerun-if-changed={source}");
    println!("cargo::rerun-if-env-changed=DTC");
    let compiler = env::var_os("DTC").unwrap_or_else(|| "dtc".into());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("board.dtb");
    let status = Command::new(compiler)
        .args(["-I", "dts", "-O", "dtb", "-o"])
        .arg(&out)
        .arg(source)
        .status()
        .expect("install the device tree compiler or set DTC");
    assert!(status.success(), "failed to compile {source}");
}
