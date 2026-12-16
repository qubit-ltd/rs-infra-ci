// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Integration tests for the public matrix planning entry point.

use std::fs;

use qubit_infra_ci::plan_github_matrix;
use qubit_infra_ci::run_matrix_check;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn test_public_matrix_plan_returns_empty_include_for_missing_matrix() {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("shared tool defaults");
    let plan = plan_github_matrix(project.path()).expect("empty matrix plan");
    assert_eq!(plan, json!({"include": []}));
}

#[test]
fn test_public_matrix_plan_maps_configured_check_to_include_entry() {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("shared tool defaults");
    fs::write(
        project.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"minimal","commands":["check","clippy"],"locked":true}]}"#,
    )
    .expect("matrix");
    let plan = plan_github_matrix(project.path()).expect("configured matrix plan");
    assert_eq!(plan["include"][0]["name"], "minimal");
    assert_eq!(plan["include"][0]["needs_clippy"], false);
}

#[test]
fn test_matrix_plan_rejects_unknown_fields_unsafe_commands_and_manifest_paths() {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tools directory");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("tool defaults");
    fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = \"matrix-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("manifest");
    fs::create_dir(project.path().join("src")).expect("source directory");
    fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("library source");

    for row in [
        r#"{"name":"bad","commands":["bash"]}"#,
        r#"{"name":"bad","commands":["test"],"script":".infra/a.sh"}"#,
        r#"{"name":"bad","commands":["test"],"extra":true}"#,
        r#"{"name":"bad","commands":["test"],"locked":"yes"}"#,
        r#"{"name":"bad","commands":["test"],"manifestPath":"../other/Cargo.toml"}"#,
        r#"{"name":"bad","commands":["test"],"manifestPath":"missing/Cargo.toml"}"#,
    ] {
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            format!("{{\"version\":1,\"checks\":[{row}]}}"),
        )
        .expect("matrix");
        assert!(
            plan_github_matrix(project.path()).is_err(),
            "row should be rejected: {row}"
        );
    }
}

#[test]
fn test_matrix_rejects_non_boolean_feature_switch() {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("shared tool defaults");
    fs::write(
        project.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"minimal","commands":["check"],"allFeatures":"yes"}]}"#,
    )
    .expect("matrix");

    let result = plan_github_matrix(project.path());
    assert!(result.is_err());
    assert!(
        format!("{:#}", result.expect_err("non-boolean switch is invalid")).contains("allFeatures must be boolean")
    );
}

#[test]
fn test_matrix_rejects_non_string_command_entry() {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("shared tool defaults");
    fs::write(
        project.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"minimal","commands":["check",7]}]}"#,
    )
    .expect("matrix");

    let result = plan_github_matrix(project.path());
    assert!(result.is_err());
    assert!(
        format!("{:#}", result.expect_err("non-string command is invalid"))
            .contains("commands entries must be strings")
    );
}

#[test]
fn test_public_matrix_run_reports_unknown_check() {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("shared tool defaults");
    fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = \"matrix-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("manifest");
    fs::create_dir(project.path().join("src")).expect("source directory");
    fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
    let result = run_matrix_check(project.path(), "missing");
    assert!(result.is_err());
    assert!(format!("{:#}", result.expect_err("unknown check fails")).contains("unknown"));
}

#[test]
fn test_serial_locked_check_rejects_lockfile_mismatch_without_changing_lockfile() {
    let project = tempdir().expect("project");
    let package = project.path().join("consumer");
    fs::create_dir_all(package.join(".infra/tools")).expect("tool defaults directory");
    fs::create_dir_all(package.join(".infra/ci")).expect("CI directory");
    fs::write(
        package.join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("tool defaults");
    fs::write(
        package.join("Cargo.toml"),
        "[package]\nname = \"matrix-locked-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nfixture-dep = { path = \"../fixture-dep\" }\n",
    )
    .expect("manifest");
    fs::create_dir_all(package.join("src")).expect("source directory");
    fs::write(package.join("src/lib.rs"), "//! Fixture.\n").expect("source");
    let dependency = project.path().join("fixture-dep");
    fs::create_dir_all(dependency.join("src")).expect("dependency source directory");
    fs::write(
        dependency.join("Cargo.toml"),
        "[package]\nname = \"fixture-dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("dependency manifest");
    fs::write(dependency.join("src/lib.rs"), "//! Fixture dependency.\n").expect("dependency source");
    fs::write(package.join("Cargo.lock"), "version = 4\n\n").expect("stale lockfile");
    let original_lock = fs::read(package.join("Cargo.lock")).expect("original lockfile");
    fs::write(
        package.join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"locked","commands":["check"],"locked":true}]}"#,
    )
    .expect("matrix");

    let result = run_matrix_check(&package, "locked");

    assert!(result.is_err(), "--locked must reject an incomplete lockfile");
    assert_eq!(
        fs::read(package.join("Cargo.lock")).expect("lockfile after run"),
        original_lock
    );
}
