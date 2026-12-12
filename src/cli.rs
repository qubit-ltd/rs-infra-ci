// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Arguments for the CI binary.

use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::Parser;
use qubit_infra_ci::Task;

use crate::command::Command;

/// Command-line arguments for the CI task orchestrator.
#[derive(Debug, Parser)]
#[command(name = "rs-infra-ci", about = "Run the project's reusable CI tasks")]
pub(crate) struct Cli {
    /// Project directory whose CI configuration should be used.
    #[arg(long, default_value = ".")]
    pub(crate) project: PathBuf,
    /// Comma-separated tasks to run instead of all configured tasks.
    #[arg(long, value_delimiter = ',')]
    pub(crate) only: Vec<Task>,
    /// Select only the listed tasks that are enabled in the project config.
    #[arg(long, value_delimiter = ',', num_args = 1.., conflicts_with = "only")]
    pub(crate) only_if_enabled: Vec<Task>,
    /// Allow coverage threshold shortfalls while still running coverage.
    #[arg(long)]
    pub(crate) ignore_coverage_thresholds: bool,
    /// Override the number of parallel local feature matrix slots.
    #[arg(long)]
    pub(crate) matrix_jobs: Option<NonZeroUsize>,
    /// Override Linux fuzz smoke slots (0 uses serial Cargo execution).
    #[arg(long)]
    pub(crate) fuzz_jobs: Option<u32>,
    /// Operation to perform.
    #[command(subcommand)]
    pub(crate) command: Command,
}
