// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::fs;
use std::process::Command;

use tempfile::tempdir;

const SHARED_DEFAULTS: &str = r#"
build_toolchain = "1.94.0"
clippy_toolchain = "nightly-2026-06-05"
nightly_toolchain = "nightly-2026-06-05"
fuzz_version = "0.13.2"
"#;

#[test]
fn test_matrix_plan_exports_its_dynamic_runner_binary() {
    let project = tempdir().expect("project directory");
    let output = tempdir().expect("output directory");
    let matrix = output.path().join("feature-matrix.json");
    let runner = output.path().join("bin/rs-infra-ci");

    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tools configuration directory");
    fs::write(project.path().join(".infra/ci/ci.toml"), "tasks = ['feature-matrix']\n").expect("CI configuration");
    fs::write(project.path().join(".infra/tools/defaults.toml"), SHARED_DEFAULTS).expect("shared defaults");

    let result = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args([
            "--project",
            project.path().to_str().expect("project path"),
            "matrix",
            "plan",
            "--output",
            matrix.to_str().expect("matrix output path"),
            "--runner-output",
            runner.to_str().expect("runner output path"),
        ])
        .output()
        .expect("run matrix planning");

    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(fs::read_to_string(matrix).unwrap(), "{\"include\":[]}\n");
    assert!(runner.is_file(), "matrix runner binary should be exported");
    assert_eq!(
        fs::read(runner).unwrap(),
        fs::read(env!("CARGO_BIN_EXE_rs-infra-ci")).unwrap()
    );
}

#[test]
fn test_local_matrix_accepts_a_positive_slot_override() {
    let project = tempdir().expect("project directory");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tools directory");
    fs::write(project.path().join(".infra/ci/ci.toml"), "tasks = ['feature-matrix']\n").expect("CI config");
    fs::write(project.path().join(".infra/tools/defaults.toml"), SHARED_DEFAULTS).expect("tools config");
    fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = 'local-matrix-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("manifest");
    fs::create_dir(project.path().join("src")).expect("source directory");
    fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("library");

    let run = |slots: &str| {
        Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
            .env("RS_INFRA_CARGO_RUN", "0")
            .args([
                "--project",
                project.path().to_str().unwrap(),
                "--matrix-jobs",
                slots,
                "check",
            ])
            .output()
            .expect("run local matrix")
    };
    let positive = run("4");
    assert!(
        positive.status.success(),
        "{}",
        String::from_utf8_lossy(&positive.stderr)
    );
    let zero = run("0");
    assert!(!zero.status.success());
    assert!(String::from_utf8_lossy(&zero.stderr).contains("--matrix-jobs"));
}
