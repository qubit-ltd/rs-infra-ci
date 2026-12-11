// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::fs;

use qubit_infra_ci::Task;
use qubit_infra_ci::plan_github_matrix;
use qubit_infra_ci::workflow;
use tempfile::TempDir;

fn matrix_project() -> TempDir {
    let project = tempfile::Builder::new()
        .tempdir_in("/tmp")
        .expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tools directory");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::create_dir_all(project.path().join("src")).expect("source directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("tool defaults");
    fs::write(
        project.path().join(".infra/ci/ci.toml"),
        "tasks = [\"feature-matrix\"]\n",
    )
    .expect("CI tasks");
    fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = \"matrix-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("manifest");
    fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("library source");
    project
}

#[test]
fn os_selectors_expand_to_fixed_github_runners() {
    let project = matrix_project();
    fs::write(
        project.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"default","commands":["test"]},{"name":"all-os","commands":["test"],"os":["linux","macos","windows"]}]}"#,
    )
    .expect("matrix");

    let plan = plan_github_matrix(project.path()).expect("remote matrix plan");
    let include = plan["include"].as_array().expect("include array");
    assert_eq!(include.len(), 4);
    assert_eq!(include[0]["name"], "default");
    assert!(include[0].get("os").is_none());
    assert_eq!(include[1]["os"], "ubuntu-latest");
    assert_eq!(include[2]["os"], "macos-latest");
    assert_eq!(include[3]["os"], "windows-latest");
}

#[test]
fn os_selectors_must_be_nonempty_unique_supported_values() {
    let project = matrix_project();
    for selectors in ["[]", "[\"linux\",\"linux\"]", "[\"freebsd\"]", "\"linux\""] {
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            format!(
                "{{\"version\":1,\"checks\":[{{\"name\":\"bad\",\"commands\":[\"test\"],\"os\":{selectors}}}]}}"
            ),
        )
        .expect("matrix");
        assert!(plan_github_matrix(project.path()).is_err(), "{selectors}");
    }
}

#[test]
fn local_workflow_skips_matrix_rows_for_other_operating_systems() {
    let project = matrix_project();
    let host = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "macos",
        "windows" => "windows",
        other => panic!("unsupported matrix test host: {other}"),
    };
    let other = if host == "linux" { "windows" } else { "linux" };
    fs::write(
        project.path().join(".infra/ci/cargo-matrix.json"),
        format!(
            "{{\"version\":1,\"checks\":[{{\"name\":\"other-host\",\"commands\":[\"test\"],\"os\":[\"{other}\"]}}]}}"
        ),
    )
    .expect("matrix");

    let jobs = workflow(project.path(), &[Task::FeatureMatrix]).expect("local workflow");
    assert_eq!(jobs.len(), 1);
    assert!(jobs[0].commands.is_empty());
}
