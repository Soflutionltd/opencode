use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(arc_settings)");
    println!("cargo:rerun-if-env-changed=OPENCODE_RUNE_BUNDLE_ID");
    let source = "src/assistant.swift";
    println!("cargo:rerun-if-changed={source}");
    if env::var_os("CARGO_CFG_TARGET_OS").is_none_or(|own| own != "macos")
        || env::var_os("OPENCODE_RUNE_BUNDLE_ID").is_none_or(|own| own != "com.soflution.opencode.live")
    {
        return;
    }
    let arch = match env::var_os("CARGO_CFG_TARGET_ARCH").as_deref().and_then(|own| own.to_str()) {
        Some("aarch64") => "arm64",
        Some("x86_64") => "x86_64",
        _ => panic!("Unsupported ArcCode macOS architecture"),
    };
    let target = format!("{arch}-apple-macosx13.0");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let swift = || {
        let mut cmd = Command::new("xcrun");
        cmd.args(["swiftc", "-target", &target]);
        cmd
    };
    let info = swift()
        .arg("-print-target-info")
        .output()
        .expect("Swift toolchain");
    assert!(info.status.success(), "Cannot find Swift runtime");
    let paths: serde_json::Value = serde_json::from_slice(&info.stdout).expect("Swift target info");
    for path in paths["paths"]["runtimeLibraryPaths"]
        .as_array()
        .expect("Swift runtime paths")
    {
        println!(
            "cargo:rustc-link-search=native={}",
            path.as_str().expect("Swift library path")
        );
    }
    let status = swift()
        .args([
            "-parse-as-library",
            "-O",
            "-warnings-as-errors",
            "-emit-library",
            "-static",
            "-module-name",
            "ArcSettings",
            source,
            "-o",
        ])
        .arg(out.join("libArcSettings.a"))
        .status()
        .expect("Cannot run swiftc");
    assert!(status.success(), "Cannot compile ArcCode settings");
    println!("cargo:rustc-cfg=arc_settings");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ArcSettings");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=AppKit");
}
