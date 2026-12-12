// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use anyhow::Result;
use anyhow::bail;
use serde::Deserialize;

use crate::Task;

const DEFAULT_TASKS: &[Task] = &[
    Task::Style,
    Task::Clippy,
    Task::CoverageCfgClippy,
    Task::Verify,
    Task::FeatureMatrix,
    Task::Package,
    Task::Coverage,
    Task::Dependency,
    Task::Audit,
];

/// Project CI configuration containing the selected infrastructure tasks.
///
/// # Examples
///
/// ```
/// use qubit_infra_ci::Config;
/// use qubit_infra_ci::Task;
///
/// let config = Config::default();
/// let tasks = config.select(&[]).expect("default tasks");
/// assert_eq!(tasks.first(), Some(&Task::Style));
/// ```
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Tasks explicitly enabled by the project configuration.
    pub tasks: Vec<Task>,
}

impl Config {
    /// Resolves an optional command-line selection against configured tasks.
    ///
    /// # Parameters
    ///
    /// * `only` - The requested subset, or an empty slice for all configured
    ///   tasks.
    ///
    /// # Returns
    ///
    /// The selected tasks in execution order.
    ///
    /// # Errors
    ///
    /// Returns an error when configured tasks contain a duplicate or a
    /// requested task is not enabled.
    pub fn select(&self, only: &[Task]) -> Result<Vec<Task>> {
        let configured = if self.tasks.is_empty() {
            DEFAULT_TASKS.to_vec()
        } else {
            self.tasks.clone()
        };
        validate_unique(&configured)?;
        if only.is_empty() {
            return Ok(configured);
        }
        for task in only {
            // Package verification is an explicitly selectable release check,
            // even when a project omits it from its ordinary task list.
            if !configured.contains(task) && *task != Task::Package {
                bail!("task '{task}' is not enabled in .infra/ci/ci.toml");
            }
        }
        validate_unique(only)?;
        Ok(only.to_vec())
    }

    /// Resolves optional caller-owned gates against the project's enabled
    /// tasks, preserving configured order and skipping disabled gates.
    ///
    /// # Parameters
    ///
    /// * `optional` - Tasks requested only when enabled by the project.
    ///
    /// # Returns
    ///
    /// The requested tasks that are configured, in project execution order.
    ///
    /// # Errors
    ///
    /// Returns an error when the configured task list or optional selection
    /// contains duplicates.
    pub fn select_if_enabled(&self, optional: &[Task]) -> Result<Vec<Task>> {
        validate_unique(optional)?;
        Ok(self
            .select(&[])?
            .into_iter()
            .filter(|task| optional.contains(task))
            .collect())
    }
}

/// Rejects duplicate task entries while preserving their original order.
///
/// # Parameters
///
/// * `tasks` - Ordered CI task selection.
///
/// # Errors
///
/// Returns an error if a task is selected more than once.
pub(crate) fn validate_unique(tasks: &[Task]) -> Result<()> {
    for (index, task) in tasks.iter().enumerate() {
        if tasks[..index].contains(task) {
            bail!("task '{task}' is configured more than once");
        }
    }
    Ok(())
}
