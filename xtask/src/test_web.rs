//! `cargo xtask test-web`: run the egui_kittest browser tests in a visible Chrome, automatically.
//!
//! Builds the `headful_wasm_driver` and points cargo's wasm test runner at it, so a normal
//! `cargo test` run drives a real Chrome window and reports pass/fail. Any extra args are forwarded
//! to `cargo test` (e.g. `cargo xtask test-web checkbox` to filter).
//!
//! Requires `chromedriver` on `PATH` and the `wasm32-unknown-unknown` target.

use std::{path::PathBuf, process::Command};

use super::{utils::print_cmd, DynError};

pub fn test_web(extra_args: &[&str]) -> Result<(), DynError> {
    // xtask/ -> repo root
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask has a parent dir")
        .to_path_buf();
    let driver_manifest = repo_root.join("tools/headful_wasm_driver/Cargo.toml");
    let driver_bin = repo_root.join("tools/headful_wasm_driver/target/debug/headful_wasm_driver");

    // 1. Build the driver (separate workspace, so it isn't built by the egui workspace).
    let mut build = Command::new("cargo");
    build
        .arg("build")
        .arg("--manifest-path")
        .arg(&driver_manifest);
    print_cmd(&build);
    if !build.status()?.success() {
        return Err("failed to build headful_wasm_driver".into());
    }

    // 2. Run the browser tests with the driver as cargo's wasm test runner.
    let mut test = Command::new("cargo");
    test.current_dir(&repo_root)
        .env(
            "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER",
            &driver_bin,
        )
        .args([
            "test",
            "-p",
            "egui_kittest",
            "--target",
            "wasm32-unknown-unknown",
            "--test",
            "wasm",
        ])
        .args(extra_args);
    print_cmd(&test);
    if !test.status()?.success() {
        return Err("browser tests failed".into());
    }
    Ok(())
}
