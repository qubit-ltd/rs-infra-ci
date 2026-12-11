// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use qubit_infra_ci::ToolSpec;

#[test]
fn test_install_args_include_locked_source_revision_and_binary() {
    let spec = ToolSpec {
        source: "https://example.invalid/repo".into(),
        revision: "0123456789abcdef0123456789abcdef01234567".into(),
        binary: "infra-tool".into(),
        package: "infra-package".into(),
    };
    assert_eq!(
        spec.install_args(),
        [
            "install",
            "--git",
            "https://example.invalid/repo",
            "--rev",
            "0123456789abcdef0123456789abcdef01234567",
            "--locked",
            "infra-package",
            "--bin",
            "infra-tool",
        ]
    );
}
