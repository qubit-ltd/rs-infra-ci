// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use crate::Task;

#[test]
fn test_each_task_has_an_executable_command_and_display_name() {
    let tasks = [
        Task::Style,
        Task::Verify,
        Task::Clippy,
        Task::CoverageCfgClippy,
        Task::FeatureMatrix,
        Task::Miri,
        Task::AddressSanitizer,
        Task::Fuzz,
        Task::Loom,
        Task::StrictDoc,
        Task::Readme,
        Task::ReleaseBuild,
        Task::Package,
        Task::Audit,
        Task::Coverage,
        Task::Pages,
        Task::Dependency,
        Task::Platform,
    ];

    for task in tasks {
        assert!(!task.executable().is_empty());
        assert!(!task.to_string().is_empty());
        if task != Task::FeatureMatrix {
            assert!(!task.commands().is_empty(), "{task}");
        }
    }
}
