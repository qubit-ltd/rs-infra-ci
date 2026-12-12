// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::collections::BTreeMap;
use std::fs;

use tempfile::TempDir;
use tempfile::tempdir;

use crate::CommandSpec;
use crate::execution::Execution;
use crate::local::audit;
use crate::local::execute;
use crate::local_config::LocalConfig;

/// Creates a minimal Cargo project for the execution tests.
fn cargo_project() -> TempDir {
    let project = tempdir().expect("project");
    fs::write(
        project.path().join("Cargo.toml"),
        "[package]\nname = \"audit-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("manifest");
    fs::create_dir(project.path().join("src")).expect("source directory");
    fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
    project
}

#[test]
fn test_audit_accepts_successful_command() {
    let project = cargo_project();
    let mut execution = Execution::new(project.path()).expect("execution");
    let command = CommandSpec {
        executable: "/bin/sh".into(),
        args: vec!["-c".into(), "printf 'audit passed\\n'".into()],
        env: BTreeMap::new(),
    };
    audit(project.path(), &command, &LocalConfig::default(), &execution).expect("successful audit");
    execution.cleanup().expect("cleanup");
}

#[test]
fn test_execute_reports_failure_to_start_child() {
    let project = cargo_project();
    let execution = Execution::new(project.path()).expect("execution");
    let command = CommandSpec {
        executable: "/no/such/rs-infra-test-command".into(),
        args: Vec::new(),
        env: BTreeMap::new(),
    };
    let error = execute(project.path(), &command, &execution).expect_err("missing command");
    assert!(format!("{error:#}").contains("failed to start"));
}

#[test]
fn test_audit_reports_failure_to_start_child() {
    let project = cargo_project();
    let execution = Execution::new(project.path()).expect("execution");
    let command = CommandSpec {
        executable: "/no/such/rs-infra-audit".into(),
        args: Vec::new(),
        env: BTreeMap::new(),
    };
    let error =
        audit(project.path(), &command, &LocalConfig::default(), &execution).expect_err("missing audit command");
    assert!(format!("{error:#}").contains("failed to start cargo audit"));
}
