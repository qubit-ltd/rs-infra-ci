// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::fs;

use qubit_infra_ci::Task;
use qubit_infra_ci::load_config;
use qubit_infra_ci::load_tools;
use qubit_infra_ci::plan;
use qubit_infra_ci::run;
use qubit_infra_ci::workflow;
use tempfile::tempdir;

fn project() -> tempfile::TempDir {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
    fs::write(
        project.path().join(".infra/tools/defaults.toml"),
        "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
    )
    .expect("shared tool defaults");
    fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = \"workflow-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("manifest");
    fs::create_dir(project.path().join("src")).expect("source directory");
    fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::write(
        project.path().join(".infra/ci/ci.toml"),
        "[local]\nverify_package = false\n",
    )
    .expect("local CI config");
    project
}

#[test]
fn test_plan_entrypoint_accepts_empty_task_selection() {
    let project = project();
    plan(project.path(), Vec::new()).expect("empty workflow plan");
}

#[test]
fn test_run_entrypoint_cleans_execution_for_empty_task_selection() {
    let project = project();
    run(project.path(), Vec::new()).expect("empty workflow run");
}

#[test]
fn test_workflow_filters_package_and_doc_suites_when_selected_separately() {
    let project = project();
    let selected = [Task::Verify, Task::Package, Task::StrictDoc];
    let jobs = workflow(project.path(), &selected).expect("workflow");
    let verify = jobs.iter().find(|job| job.task == Task::Verify).expect("verify job");
    assert!(!verify.commands.iter().any(|command| command.args.ends_with(&[
        "run".into(),
        "--suite".into(),
        "package".into()
    ])));
    assert!(!verify.commands.iter().any(|command| command.args.ends_with(&[
        "run".into(),
        "--suite".into(),
        "doc".into()
    ])));
    assert!(load_tools(project.path()).expect("tools").tools.is_empty());
    assert!(load_config(project.path()).expect("default config").tasks.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn test_load_config_reports_read_failure_for_regular_file_symlink() {
    use std::os::unix::fs::symlink;

    let project = project();
    let path = project.path().join(".infra/ci/ci.toml");
    std::fs::remove_file(&path).expect("remove fixture config");
    symlink("/proc/self/mem", &path).expect("unreadable regular-file target");
    let error = load_config(project.path()).expect_err("CI config should not be readable");
    assert!(format!("{error:#}").contains("failed to read"));
}
