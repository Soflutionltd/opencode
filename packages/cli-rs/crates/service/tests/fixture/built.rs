//! Builds a fake program, an `[[example]]`, for the tests that start it.

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// The path of `example`. Cargo builds the examples before a whole `cargo test`, but not for a single test target, and
/// would leave an old one there: this asks for it each time, once per test program.
pub fn built(package: &str, example: &str) -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    let path = BUILT.get_or_init(|| {
        let mut build = Command::new(env!("CARGO"));
        build.args(["build", "--quiet", "--package", package, "--example", example]);
        build.current_dir(env!("CARGO_MANIFEST_DIR"));
        if !cfg!(debug_assertions) {
            build.arg("--release");
        }
        assert!(build.status().unwrap().success(), "cargo could not build {example}");
        // `<target>/<profile>/deps/<test>` is this program.
        let own = std::env::current_exe().unwrap();
        own.ancestors().nth(2).unwrap().join("examples").join(example)
    });
    path.clone()
}
