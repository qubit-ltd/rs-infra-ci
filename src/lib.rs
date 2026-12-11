// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Plans and runs project-local Rust infrastructure CI tasks.

mod cargo_runner;
mod command_spec;
mod config;
mod execution;
mod job_spec;
mod local;
mod local_config;
mod matrix;
mod shared_defaults;
mod task;
mod tool_config;
mod tool_spec;
mod workflow;

#[cfg(test)]
mod tests;

pub use command_spec::CommandSpec;
pub use config::Config;
pub use job_spec::JobSpec;
pub use matrix::plan_github_matrix;
pub use matrix::run_matrix_check;
pub use task::Task;
pub use tool_config::ToolConfig;
pub use tool_spec::ToolSpec;
pub use workflow::jobs;
pub use workflow::load_config;
pub use workflow::load_tools;
pub use workflow::plan;
pub use workflow::plan_workflow;
pub use workflow::run;
pub use workflow::run_with_coverage_policy;
pub use workflow::run_with_matrix_jobs;
pub use workflow::run_with_slot_overrides;
pub use workflow::workflow;
