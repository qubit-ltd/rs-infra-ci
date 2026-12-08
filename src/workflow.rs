// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::thread;
use std::time::Instant;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;

use crate::CommandSpec;
use crate::Config;
use crate::JobSpec;
use crate::Task;
use crate::ToolConfig;
use crate::config::validate_unique;
use crate::execution::Execution;
use crate::local;
use crate::local_config::LocalConfig;

/// Returns an empty tool specification set because tools are resolved by the
/// shared runtime before this workflow starts.
///
/// # Parameters
///
/// * `project` - The project root (retained for API compatibility).
///
/// # Returns
///
/// An empty configuration; no tool pins are stored in project repositories.
///
/// # Errors
///
/// This operation currently cannot fail.
pub fn load_tools(project: &Path) -> Result<ToolConfig> {
    let _ = project;
    Ok(ToolConfig::default())
}

/// Builds workflow jobs for the selected tasks and installed tools.
///
/// # Parameters
///
/// * `tasks` - Tasks to represent, in execution order.
/// * `tools` - Tool specifications keyed by executable name.
///
/// # Returns
///
/// A static job template for each selected task. Use `workflow` to expand
/// project-specific matrices, hook paths, optional checks, and environment
/// values.
///
/// # Errors
///
/// Returns an error when `tasks` contains a duplicate entry.
pub fn jobs(tasks: &[Task], tools: &ToolConfig) -> Result<Vec<JobSpec>> {
    validate_unique(tasks)?;
    tasks
        .iter()
        .map(|task| {
            let tool_name = task.executable();
            let tool = tools.tools.get(tool_name).cloned();
            let mut job = JobSpec {
                name: task.to_string(),
                task: *task,
                commands: task
                    .commands()
                    .iter()
                    .map(|args| CommandSpec {
                        executable: tool_name.to_owned(),
                        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                        env: Default::default(),
                    })
                    .collect(),
                tool,
            };
            if *task == Task::Coverage {
                let encoded_flags = match std::env::var("CARGO_ENCODED_RUSTFLAGS") {
                    Ok(mut flags) => {
                        if !flags.is_empty() {
                            flags.push('\x1f');
                        }
                        flags.push_str("-Clink-dead-code");
                        Some(flags)
                    }
                    Err(std::env::VarError::NotPresent) => None,
                    Err(std::env::VarError::NotUnicode(_)) => {
                        bail!("CARGO_ENCODED_RUSTFLAGS must be valid Unicode for coverage")
                    }
                };
                let rust_flags = if let Some(flags) = encoded_flags {
                    ("CARGO_ENCODED_RUSTFLAGS", flags)
                } else {
                    let mut flags = match std::env::var("RUSTFLAGS") {
                        Ok(flags) => flags,
                        Err(std::env::VarError::NotPresent) => String::new(),
                        Err(std::env::VarError::NotUnicode(_)) => {
                            bail!("RUSTFLAGS must be valid Unicode for coverage")
                        }
                    };
                    if !flags.is_empty() {
                        flags.push(' ');
                    }
                    flags.push_str("-Clink-dead-code");
                    ("RUSTFLAGS", flags)
                };
                for command in &mut job.commands {
                    command.env.insert("CARGO_INCREMENTAL".into(), "1".into());
                    if std::env::var_os("SCCACHE_ALLOW_INCREMENTAL").is_none() {
                        command.env.insert("SCCACHE_ALLOW_INCREMENTAL".into(), "1".into());
                    }
                    command.env.insert(rust_flags.0.into(), rust_flags.1.clone());
                }
            }
            Ok(job)
        })
        .collect()
}

/// Loads project tool pins and builds the selected workflow jobs.
///
/// # Parameters
///
/// * `project` - The project root from which tool pins are loaded.
/// * `tasks` - Tasks to include in the workflow.
///
/// # Returns
///
/// The generated jobs in task order.
///
/// # Errors
///
/// Propagates tool-file parsing, validation, and duplicate-task errors.
pub fn workflow(project: &Path, tasks: &[Task]) -> Result<Vec<JobSpec>> {
    let project = project.canonicalize().context("invalid project directory")?;
    let config = LocalConfig::load(&project)?;
    configured_workflow(&project, tasks, &config)
}

/// Expands the task list with the already-resolved project options.
///
/// # Parameters
///
/// - `project`: Canonical project directory.
/// - `tasks`: Tasks in execution order.
/// - `config`: Validated local configuration with overrides applied.
///
/// # Errors
///
/// Returns a tool configuration, task planning, or project configuration error.
fn configured_workflow(project: &Path, tasks: &[Task], config: &LocalConfig) -> Result<Vec<JobSpec>> {
    let mut jobs = jobs(tasks, &load_tools(project)?)?;
    for job in &mut jobs {
        if job.task == Task::Verify && !config.verify_package {
            job.commands
                .retain(|command| command.args != ["run", "--suite", "package"]);
        }
        // A separately selected package task determines its position, so avoid
        // running the Verify package suite a second time.
        if job.task == Task::Verify && tasks.contains(&Task::Package) {
            job.commands
                .retain(|command| command.args != ["run", "--suite", "package"]);
        }
        if job.task == Task::Verify && tasks.contains(&Task::StrictDoc) {
            job.commands.retain(|command| command.args != ["run", "--suite", "doc"]);
        }
        if let Some(commands) = local::commands(project, job.task, config)? {
            job.commands = commands;
        }
        for command in &mut job.commands {
            if command.executable.starts_with("rs-infra-") {
                command
                    .args
                    .splice(0..0, ["--project".into(), project.to_string_lossy().into_owned()]);
                if let Some(toolchain) = &config.build_toolchain {
                    command.env.insert("RUSTUP_TOOLCHAIN".into(), toolchain.clone());
                }
            }
        }
    }
    Ok(jobs)
}

/// Prints a migration-friendly workflow plan, including tool installation data.
///
/// # Parameters
///
/// * `project` - The project root whose configuration and tools are used.
/// * `tasks` - Tasks to include in the printed plan.
///
/// # Errors
///
/// Propagates configuration, tool-file, and duplicate-task errors.
pub fn plan_workflow(project: &Path, tasks: &[Task]) -> Result<()> {
    println!("project: {}", project.display());
    for job in workflow(project, tasks)? {
        println!("job: {}", job.name);
        if let Some(tool) = job.tool {
            println!("install: cargo {}", tool.install_args().join(" "));
        }
        if job.commands.is_empty() {
            println!("skip: {} is not configured", job.name);
        }
        for command in job.commands {
            println!(
                "run: {} {} env={:?}",
                command.executable,
                command.args.join(" "),
                command.env
            );
        }
    }
    Ok(())
}

/// Loads the project CI configuration from disk.
///
/// # Parameters
///
/// * `project` - The project root containing `.infra/ci/ci.toml`.
///
/// # Returns
///
/// The parsed configuration, or the default configuration when the file is
/// absent.
///
/// # Errors
///
/// Returns an error when the file cannot be read or parsed.
pub fn load_config(project: &Path) -> Result<Config> {
    let path = project.join(".infra/ci/ci.toml");
    if !path.is_file() {
        return Ok(Config::default());
    }
    let text = std::fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    ::toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
}

/// Prints the commands represented by selected tasks.
///
/// # Parameters
///
/// * `project` - The project root printed in the plan header.
/// * `tasks` - Tasks whose commands should be printed; the vector is consumed
///   in task order.
///
/// # Errors
///
/// Returns an error for an invalid project path, malformed configuration, or
/// invalid selected tasks. This is the same validated plan used by `run`.
pub fn plan(project: &Path, tasks: Vec<Task>) -> Result<()> {
    plan_workflow(project, &tasks)
}

/// Executes the selected infrastructure commands in the project directory.
///
/// # Parameters
///
/// * `project` - The working directory passed to every task process.
/// * `tasks` - Tasks to execute in order; the vector is consumed as commands
///   are launched.
///
/// Each command inherits the caller's standard input, output, and error
/// streams. When `RS_INFRA_BIN_DIR` is set, task executables are resolved from
/// that directory; otherwise they are resolved through the process `PATH`.
/// Cargo and hooks use their own executable paths. Matrix dependency checks
/// temporarily update Cargo.lock and restore it on normal success or failure.
/// Audit may retry with cached data according to the local configuration.
///
/// # Parameters
///
/// * `project` - The project directory where infrastructure commands run.
/// * `tasks` - Tasks to execute, in order.
///
/// # Errors
///
/// Returns an error when a task cannot start or exits unsuccessfully.
pub fn run(project: &Path, tasks: Vec<Task>) -> Result<()> {
    run_with_coverage_policy(project, tasks, true)
}

/// Executes CI tasks and optionally allows coverage percentage shortfalls.
///
/// Coverage collection and validation still run when `enforce_thresholds` is
/// false. Other failed commands remain errors.
///
/// # Parameters
///
/// * `project` - The project directory where infrastructure commands run.
/// * `tasks` - Tasks to execute, in order.
/// * `enforce_thresholds` - Whether coverage percentage thresholds cause
///   failures.
///
/// # Errors
///
/// Returns an error when planning or a task fails, including a coverage
/// threshold failure when `enforce_thresholds` is true.
pub fn run_with_coverage_policy(project: &Path, tasks: Vec<Task>, enforce_thresholds: bool) -> Result<()> {
    run_with_matrix_jobs(project, tasks, enforce_thresholds, None)
}

/// Runs the local CI tasks with an optional feature matrix slot override.
///
/// # Parameters
///
/// - `project`: Project source directory.
/// - `tasks`: Tasks in execution order.
/// - `enforce_thresholds`: Whether to enforce coverage thresholds.
/// - `matrix_jobs`: Positive slot count overriding the project setting.
///
/// # Errors
///
/// Returns a configuration, task, or cleanup failure.
pub fn run_with_matrix_jobs(
    project: &Path,
    tasks: Vec<Task>,
    enforce_thresholds: bool,
    matrix_jobs: Option<NonZeroUsize>,
) -> Result<()> {
    run_with_slot_overrides(project, tasks, enforce_thresholds, matrix_jobs, None)
}

/// Runs local CI with separate matrix and fuzz smoke slot overrides.
///
/// # Parameters
///
/// - `project`: Project source directory.
/// - `tasks`: Tasks in execution order.
/// - `enforce_thresholds`: Whether to enforce coverage thresholds.
/// - `matrix_jobs`: Positive matrix slot override, if supplied.
/// - `fuzz_jobs`: Fuzz smoke slot override, if supplied (0 selects serial
///   execution).
///
/// # Errors
///
/// Returns an error if configuration, execution, or cleanup fails.
pub fn run_with_slot_overrides(
    project: &Path,
    tasks: Vec<Task>,
    enforce_thresholds: bool,
    matrix_jobs: Option<NonZeroUsize>,
    fuzz_jobs: Option<u32>,
) -> Result<()> {
    let project = project.canonicalize().context("invalid project directory")?;
    let mut config = LocalConfig::load(&project)?;
    if let Some(jobs) = matrix_jobs {
        config.matrix_jobs = jobs.get();
    }
    if let Some(jobs) = fuzz_jobs {
        config.fuzz_jobs = Some(jobs);
    }
    let bin_dir = std::env::var_os("RS_INFRA_BIN_DIR").map(PathBuf::from);
    let jobs = configured_workflow(&project, &tasks, &config)?;
    let mut execution = Execution::new(&project)?;
    let cpus = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let parallel = config.parallel_verification && cpus > 1 && project.join("Cargo.lock").is_file();
    let eligible = |job: &JobSpec| matches!(job.task, Task::Miri | Task::Coverage | Task::Audit);
    let run = |job: &JobSpec, isolation| {
        execute_job(
            &project,
            job,
            &config,
            &execution,
            bin_dir.as_deref(),
            enforce_thresholds,
            isolation,
        )
    };
    let result = (|| {
        for batch in jobs.chunk_by(|left, right| parallel && eligible(left) && eligible(right)) {
            for group in batch.chunks(cpus) {
                if let [job] = group {
                    run(job, None)?;
                    continue;
                }
                if group.iter().any(|job| job.task == Task::Coverage) {
                    // Coverage invokes Cargo without --locked. Confirm that it
                    // cannot need to update the lockfile while peers read it.
                    let metadata = local::cargo(
                        &config,
                        ["metadata", "--locked", "--all-features", "--format-version", "1"]
                            .map(str::to_owned)
                            .to_vec(),
                    );
                    let current_lock = local::process(&project, &metadata, &execution)?
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|status| status.success());
                    if !current_lock {
                        eprintln!("parallel verification: could not validate Cargo.lock; running this group serially");
                        for job in group {
                            run(job, None)?;
                        }
                        continue;
                    }
                }
                let budget = cpus / group.len();
                let names = group.iter().map(|job| job.name.as_str()).collect::<Vec<_>>();
                println!("parallel verification: {} ({budget} CPU slots each)", names.join(", "));
                thread::scope(|scope| {
                    let workers: Vec<_> = group.iter().map(|job| scope.spawn(|| run(job, Some(budget)))).collect();
                    let mut result = Ok(());
                    for worker in workers {
                        let completed = worker
                            .join()
                            .unwrap_or_else(|_| Err(anyhow::anyhow!("verification worker panicked")));
                        result = result.and(completed);
                    }
                    result
                })?;
            }
        }
        Ok(())
    })();
    let cleanup = execution.cleanup();
    execution.report();
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup_error)) => {
            Err(error.context(format!("Cargo target cleanup also failed: {cleanup_error:#}")))
        }
    }
}

/// Executes a CI job and reports its elapsed time.
///
/// # Parameters
/// - `project`: Checkout containing the job inputs.
/// - `job`: Task and its ordered commands.
/// - `config`: Validated CI configuration.
/// - `execution`: Invocation-wide compiler cache and target settings.
/// - `bin_dir`: Optional resolved directory of infrastructure binaries.
/// - `enforce_thresholds`: Whether coverage threshold gaps fail the job.
/// - `cpu_budget`: Parallel job budget. A budget enables private output
///   directories.
///
/// # Errors
/// Returns an error if command preparation, directory setup, or execution
/// fails.
fn execute_job(
    project: &Path,
    job: &JobSpec,
    config: &LocalConfig,
    execution: &Execution,
    bin_dir: Option<&Path>,
    enforce_thresholds: bool,
    cpu_budget: Option<usize>,
) -> Result<()> {
    if job.commands.is_empty() {
        println!("{}: not configured; skipping", job.name);
        return Ok(());
    }
    let start = Instant::now();
    let result = (|| {
        if job.task == Task::FeatureMatrix {
            return crate::matrix::run(project, config, execution);
        }
        let private = cpu_budget
            .map(|_| {
                tempfile::Builder::new()
                    .prefix(&job.name)
                    .tempdir_in(execution.target_directory())
            })
            .transpose()
            .with_context(|| format!("create isolated {} build directory", job.name))?;
        let mut isolated_env = BTreeMap::new();
        if let (Some(directory), Some(budget)) = (&private, cpu_budget) {
            let path = directory.path();
            let scratch = path.join("tmp");
            let target = path.join("cargo");
            std::fs::create_dir_all(&scratch)?;
            std::fs::create_dir_all(&target)?;
            let scratch = scratch.to_string_lossy();
            isolated_env.extend([
                ("CARGO_TARGET_DIR".into(), target.to_string_lossy().into_owned()),
                (
                    "CARGO_BUILD_BUILD_DIR".into(),
                    target.join("build").to_string_lossy().into_owned(),
                ),
                ("TMPDIR".into(), scratch.to_string()),
                ("TMP".into(), scratch.to_string()),
                ("TEMP".into(), scratch.into_owned()),
                ("CARGO_BUILD_JOBS".into(), budget.to_string()),
                ("RUST_TEST_THREADS".into(), budget.to_string()),
            ]);
            if job.task == Task::Coverage {
                let coverage_target = target.join("llvm-cov-target").to_string_lossy().into_owned();
                isolated_env.insert("CARGO_LLVM_COV_TARGET_DIR".into(), coverage_target.clone());
                isolated_env.insert("CARGO_LLVM_COV_BUILD_DIR".into(), coverage_target);
            }
        }
        for mut spec in job.commands.iter().cloned() {
            spec.env.extend(isolated_env.clone());
            if job.task == Task::Fuzz && spec.executable == "rs-infra-verify" {
                // Run preflight commands first so a rejection prevents cargo-fuzz installation.
                local::ensure_fuzz(project, config, execution)?;
            }
            if job.task == Task::Coverage && !enforce_thresholds {
                spec.args.push("--ignore-thresholds".into());
            }
            if spec.executable.starts_with("rs-infra-")
                && let Some(dir) = bin_dir
            {
                spec.executable = dir.join(&spec.executable).to_string_lossy().into_owned();
            }
            if job.task == Task::Audit {
                local::audit(project, &spec, config, execution)?;
            } else {
                local::execute(project, &spec, execution)?;
            }
        }
        Ok(())
    })();
    local::report_duration(&job.name, start, &result);
    result
}

#[cfg(test)]
mod entrypoint_tests {
    use std::fs;

    use tempfile::tempdir;

    use super::load_config;
    use super::load_tools;
    use super::plan;
    use super::run;
    use super::workflow;
    use crate::Task;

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
}
