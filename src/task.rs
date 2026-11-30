// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::fmt;

use clap::ValueEnum;
use serde::Deserialize;

/// A supported infrastructure operation in a project's CI workflow.
///
/// # Examples
///
/// ```
/// use qubit_infra_ci::Task;
///
/// let task = Task::Style;
/// assert_eq!(task.to_string(), "style");
/// ```
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Task {
    /// Checks source formatting and project style rules.
    Style,
    /// Runs lock, build, test, documentation, and optionally packaging checks.
    Verify,
    /// Runs strict workspace Clippy checks.
    Clippy,
    /// Optionally repeats Clippy with coverage configuration enabled.
    CoverageCfgClippy,
    /// Executes the project's Cargo compatibility matrix.
    FeatureMatrix,
    /// Executes an optional project-owned hook.
    ProjectHook,
    /// Runs configured Miri tests after installing the pinned Miri toolchain.
    Miri,
    /// Runs configured AddressSanitizer checks after installing rust-src.
    AddressSanitizer,
    /// Runs configured fuzz targets using the configured fuzz mode.
    Fuzz,
    /// Runs configured Loom model tests with the loom cfg enabled.
    Loom,
    /// Builds strict rustdoc with warnings and missing documentation rejected.
    StrictDoc,
    /// Checks README dependency versions against workspace package versions.
    Readme,
    /// Builds the project in release mode with the configured build toolchain.
    ReleaseBuild,
    /// Builds and verifies publishable packages through the verification tool.
    Package,
    /// Audits dependencies, with a configurable database-fetch fallback.
    Audit,
    /// Collects and checks the project's coverage.
    Coverage,
    /// Builds the project's documentation pages.
    Pages,
    /// Checks dependency policy compliance.
    Dependency,
    /// Runs the optional platform checks through the independent platform tool.
    Platform,
}

impl Task {
    /// Returns the executable associated with this task.
    ///
    /// # Returns
    ///
    /// The independent infrastructure binary that implements this task.
    #[must_use]
    pub(crate) fn executable(self) -> &'static str {
        match self {
            Self::Style => "rs-infra-style",
            Self::Verify
            | Self::Package
            | Self::Miri
            | Self::AddressSanitizer
            | Self::Fuzz
            | Self::Loom
            | Self::StrictDoc
            | Self::Readme => "rs-infra-verify",
            Self::Clippy | Self::CoverageCfgClippy | Self::FeatureMatrix | Self::ReleaseBuild | Self::Audit => "cargo",
            Self::ProjectHook => "./project-ci-check.sh",
            Self::Coverage => "rs-infra-coverage",
            Self::Pages => "rs-infra-pages",
            Self::Dependency => "rs-infra-dependency",
            Self::Platform => "rs-infra-platform",
        }
    }

    /// Returns the command argument sequences associated with this task.
    ///
    /// # Returns
    ///
    /// The ordered argument sequences passed to the task's executable.
    #[must_use]
    pub(crate) fn commands(self) -> &'static [&'static [&'static str]] {
        match self {
            Self::Style => &[&["check"]],
            Self::Verify => &[
                &["lock", "check"],
                &["run", "--suite", "build"],
                &["run", "--suite", "test"],
                &["run", "--suite", "doc"],
                &["run", "--suite", "package"],
            ],
            Self::Package => &[&["run", "--suite", "package"]],
            Self::Clippy | Self::CoverageCfgClippy => &[&[
                "clippy",
                "--workspace",
                "--all-targets",
                "--all-features",
                "--",
                "-D",
                "warnings",
            ]],
            Self::Audit => &[&["audit"]],
            Self::Miri => &[&["run", "--suite", "miri"]],
            Self::AddressSanitizer => &[&["run", "--suite", "address-sanitizer"]],
            Self::Fuzz => &[&["run", "--suite", "fuzz"]],
            Self::Loom => &[&["run", "--suite", "loom"]],
            Self::StrictDoc => &[&["run", "--suite", "doc"]],
            Self::Readme => &[&["run", "--suite", "readme"]],
            Self::ReleaseBuild => &[&["build", "--release", "--verbose"]],
            Self::FeatureMatrix | Self::ProjectHook => &[],
            Self::Coverage => &[&["collect"]],
            Self::Pages => &[&["build"]],
            Self::Dependency => &[&["check"]],
            Self::Platform => &[&["check"]],
        }
    }
}

impl fmt::Display for Task {
    /// Writes the configuration spelling of this task.
    ///
    /// # Parameters
    ///
    /// * `formatter` - Destination for the task name.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Style => "style",
            Self::Verify => "verify",
            Self::Clippy => "clippy",
            Self::CoverageCfgClippy => "coverage-cfg-clippy",
            Self::FeatureMatrix => "feature-matrix",
            Self::ProjectHook => "project-hook",
            Self::Miri => "miri",
            Self::AddressSanitizer => "address-sanitizer",
            Self::Fuzz => "fuzz",
            Self::Loom => "loom",
            Self::StrictDoc => "strict-doc",
            Self::Readme => "readme",
            Self::ReleaseBuild => "release-build",
            Self::Package => "package",
            Self::Audit => "audit",
            Self::Coverage => "coverage",
            Self::Pages => "pages",
            Self::Dependency => "dependency",
            Self::Platform => "platform",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Task;

    #[test]
    fn test_each_task_has_an_executable_command_and_display_name() {
        let tasks = [
            Task::Style,
            Task::Verify,
            Task::Clippy,
            Task::CoverageCfgClippy,
            Task::FeatureMatrix,
            Task::ProjectHook,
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
            if task != Task::FeatureMatrix && task != Task::ProjectHook {
                assert!(!task.commands().is_empty(), "{task}");
            }
        }
    }
}
