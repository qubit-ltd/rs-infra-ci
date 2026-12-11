// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::fs;

use qubit_infra_ci::load_config;
use tempfile::tempdir;

#[test]
fn test_load_config_reports_invalid_toml() {
    let project = tempdir().expect("project");
    fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
    fs::write(project.path().join(".infra/ci/ci.toml"), "tasks = [\n").expect("invalid config");
    let error = load_config(project.path()).expect_err("invalid TOML");
    assert!(format!("{error:#}").contains("failed to parse"));
}
