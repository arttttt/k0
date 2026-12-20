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
    if env::var_os("CARGO_FEATURE_LOGO").is_some() {
        println!("cargo::rerun-if-env-changed=K0_LOGO");
        let source = env::var_os("K0_LOGO").unwrap_or_else(|| "assets/k0.svg".into());
        let source = PathBuf::from(source).canonicalize().expect("invalid logo");
        println!("cargo::rerun-if-changed={}", source.display());
        println!("cargo::rerun-if-changed=tools/logo.py");
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        println!("cargo::rerun-if-env-changed=K0_LOGO_REVISION");
        println!("cargo::rerun-if-changed=Cargo.toml");
        let revision = env::var("K0_LOGO_REVISION").unwrap_or_default();
        let status = std::process::Command::new("python3")
            .args(["-B", "tools/logo.py", "--rle"])
            .arg(source)
            .arg(out.join("logo.rle"))
            .arg("--footer-out")
            .arg(out.join("version.rle"))
            .arg("--revision")
            .arg(revision)
            .arg("--package-version")
            .arg(env!("CARGO_PKG_VERSION"))
            .status()
            .expect("cannot start the logo converter");
        assert!(status.success(), "logo conversion failed");
    }
    let verify = env::var_os("CARGO_FEATURE_VERIFY").is_some();
    if verify {
        println!("cargo::rerun-if-env-changed=K0_PUBLIC_KEY");
        let key = PathBuf::from(
            env::var_os("K0_PUBLIC_KEY").expect("set K0_PUBLIC_KEY to the 32-byte public key"),
        )
        .canonicalize()
        .expect("invalid K0_PUBLIC_KEY");
        assert_eq!(std::fs::metadata(&key).unwrap().len(), 32);
        println!("cargo::rerun-if-changed={}", key.display());
        println!("cargo::rustc-env=K0_PUBLIC_KEY={}", key.display());
    }
    if env::var_os("CARGO_FEATURE_MOCHA").is_some() {
        let stack = if verify { 32768 } else { 8192 };
        println!("cargo::rustc-link-arg-bin=k0=--defsym=__stack_bytes={stack}");
        let script = "src/board/mocha/layout.ld";
        println!("cargo::rerun-if-changed={script}");
        println!("cargo::rustc-link-arg-bin=k0=-T{script}");
        println!("cargo::rustc-link-arg-bin=k0=--no-pie");
    }
}
