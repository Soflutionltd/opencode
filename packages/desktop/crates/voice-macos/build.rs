//! Compiles the one part Apple offers to Swift alone, its speech recogniser.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let source = "src/ears.swift";
    println!("cargo:rerun-if-changed={source}");
    if env::var_os("CARGO_CFG_TARGET_OS").is_none_or(|own| own != "macos") {
        return;
    }
    let arch = match env::var_os("CARGO_CFG_TARGET_ARCH").as_deref().and_then(|own| own.to_str()) {
        Some("aarch64") => "arm64",
        Some("x86_64") => "x86_64",
        _ => panic!("Unsupported macOS architecture"),
    };
    let target = format!("{arch}-apple-macosx13.0");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let swift = || {
        let mut cmd = Command::new("xcrun");
        cmd.args(["swiftc", "-target", &target]);
        cmd
    };
    let info = swift().arg("-print-target-info").output().expect("Swift toolchain");
    assert!(info.status.success(), "Cannot find Swift runtime");
    let paths: serde_json::Value = serde_json::from_slice(&info.stdout).expect("Swift target info");
    for path in paths["paths"]["runtimeLibraryPaths"].as_array().expect("Swift runtime paths") {
        println!("cargo:rustc-link-search=native={}", path.as_str().expect("Swift library path"));
    }
    let status = swift()
        .args(["-parse-as-library", "-O", "-warnings-as-errors", "-emit-library", "-static"])
        .args(["-module-name", "ArcEars", source, "-o"])
        .arg(out.join("libArcEars.a"))
        .status()
        .expect("Cannot run swiftc");
    assert!(status.success(), "Cannot compile the speech recogniser");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ArcEars");
    println!("cargo:rustc-link-lib=framework=Speech");
    println!("cargo:rustc-link-lib=framework=AVFoundation");
}
