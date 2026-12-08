// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Planning and execution shared by local and CI callers.

use std::path::Path;
use std::process::Command;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;

use crate::CommandSpec;
use crate::Task;
use crate::cargo_runner;
use crate::execution::Execution;
use crate::local_config::LocalConfig;

/// Builds a Cargo invocation using the configured build or Clippy toolchain.
/// An explicit `+toolchain` argument takes precedence over configured defaults.
///
/// # Parameters
///
/// * `config` - The local toolchain settings used when no explicit toolchain is
///   supplied.
/// * `args` - Cargo arguments, including any explicit toolchain selector.
///
/// # Returns
///
/// A command specification with the selected toolchain prepended when
/// applicable.
pub(crate) fn cargo(config: &LocalConfig, args: Vec<String>) -> CommandSpec {
    let toolchain = if args.first().is_some_and(|arg| arg.starts_with('+')) {
        None
    } else if args.first().is_some_and(|arg| arg == "clippy") {
        config.clippy_toolchain.as_ref().or(config.build_toolchain.as_ref())
    } else {
        config.build_toolchain.as_ref()
    };
    let mut full = Vec::new();
    if let Some(toolchain) = toolchain {
        full.push(format!("+{toolchain}"));
    }
    full.extend(args);
    CommandSpec {
        executable: "cargo".into(),
        args: full,
        env: Default::default(),
    }
}

/// Resolves a project-owned hook, skipping absence and rejecting invalid files.
///
/// # Parameters
///
/// * `project` - The canonical project directory used to resolve the configured
///   hook path.
/// * `config` - The local configuration containing the hook path.
///
/// # Returns
///
/// A command list containing the hook when it exists, or an empty list when it
/// is absent.
///
/// # Errors
///
/// Returns an error if filesystem inspection fails or the hook exists but is
/// not a regular, executable file.
pub(crate) fn hook(project: &Path, config: &LocalConfig) -> Result<Vec<CommandSpec>> {
    let path = project.join(&config.hook);
    if !path.try_exists()? {
        if path.is_symlink() {
            bail!("project hook is a broken symlink: {}", path.display());
        }
        return Ok(Vec::new());
    }
    let metadata = path.metadata()?;
    if !metadata.is_file() {
        bail!("project hook is not a regular file: {}", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            bail!("project hook is not executable: {}", path.display());
        }
    }
    let path = path.canonicalize()?;
    #[cfg(windows)]
    let (executable, args) = ("bash".into(), vec![path.to_string_lossy().into_owned()]);
    #[cfg(not(windows))]
    let (executable, args) = (path.to_string_lossy().into_owned(), Vec::new());
    Ok(vec![CommandSpec {
        executable,
        args,
        env: Default::default(),
    }])
}

/// Resolves the configured fuzz preflight script, requiring it to exist and be
/// an executable regular file.
///
/// # Parameters
///
/// * `project` - The canonical project directory used to resolve the script.
/// * `config` - The local configuration containing the optional script path.
///
/// # Returns
///
/// The script command when configured, or an empty list when omitted.
///
/// # Errors
///
/// Returns an error if the configured script is missing or is not a regular,
/// executable file.
fn fuzz_preflight(project: &Path, config: &LocalConfig) -> Result<Vec<CommandSpec>> {
    let Some(script) = &config.fuzz_preflight else {
        return Ok(Vec::new());
    };
    let path = project.join(script);
    if !path.try_exists()? {
        bail!("fuzz preflight script does not exist: {}", path.display());
    }
    let metadata = path.metadata()?;
    if !metadata.is_file() {
        bail!("fuzz preflight script is not a regular file: {}", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            bail!("fuzz preflight script is not executable: {}", path.display());
        }
    }
    let path = path.canonicalize()?;
    #[cfg(windows)]
    let (executable, args) = ("bash".into(), vec![path.to_string_lossy().into_owned()]);
    #[cfg(not(windows))]
    let (executable, args) = (path.to_string_lossy().into_owned(), Vec::new());
    Ok(vec![CommandSpec {
        executable,
        args,
        env: Default::default(),
    }])
}

/// Expands local tasks; returns `None` for tasks implemented by infrastructure
/// tools.
///
/// # Parameters
///
/// * `project` - The project directory used by project-local tasks.
/// * `task` - The task whose command plan should be constructed.
/// * `config` - The local settings used to construct commands and apply feature
///   switches.
///
/// # Returns
///
/// `Some(commands)` when this module implements the task, including an empty
/// command list when a supported task is disabled; `None` when infrastructure
/// tools implement the task.
///
/// # Errors
///
/// Returns an error when a task's local configuration or project files cannot
/// be resolved.
pub(crate) fn commands(project: &Path, task: Task, config: &LocalConfig) -> Result<Option<Vec<CommandSpec>>> {
    let commands = match task {
        Task::Clippy | Task::CoverageCfgClippy => {
            if task == Task::CoverageCfgClippy && !config.coverage_cfg_clippy {
                return Ok(Some(Vec::new()));
            }
            let mut command = cargo(config, task.commands()[0].iter().map(|arg| (*arg).into()).collect());
            if task == Task::CoverageCfgClippy {
                command.env.insert("RUSTFLAGS".into(), "--cfg coverage".into());
            }
            vec![command]
        }
        Task::Audit => vec![cargo(config, vec!["audit".into()])],
        Task::ProjectHook => hook(project, config)?,
        Task::FeatureMatrix => crate::matrix::plan(project, config)?,
        Task::Miri => vec![
            rustup_toolchain(config, &["miri", "rust-src"]),
            cargo(
                config,
                vec![format!("+{}", config.nightly_toolchain), "miri".into(), "setup".into()],
            ),
            verify_suite("miri", config),
        ],
        Task::AddressSanitizer => vec![
            rustup_toolchain(config, &["rust-src"]),
            verify_suite("address-sanitizer", config),
        ],
        Task::Fuzz => {
            let mut commands = if config.fuzz_mode == "disabled" {
                Vec::new()
            } else {
                fuzz_preflight(project, config)?
            };
            commands.push(verify_fuzz(config));
            commands
        }
        Task::Loom => vec![verify_loom(config)],
        Task::StrictDoc => {
            let mut command = verify_suite("doc", config);
            command
                .env
                .insert("RUSTDOCFLAGS".into(), "-D warnings -D missing-docs".into());
            vec![command]
        }
        Task::Readme => vec![verify_suite("readme", config)],
        Task::ReleaseBuild => vec![cargo(
            config,
            vec!["build".into(), "--release".into(), "--verbose".into()],
        )],
        _ => return Ok(None),
    };
    Ok(Some(commands))
}

/// Creates a rustup installation command for configured nightly components.
///
/// # Parameters
///
/// * `config` - The project-local nightly toolchain setting.
/// * `components` - Rustup component names to install.
///
/// # Returns
///
/// A command specification for installing the selected toolchain components.
fn rustup_toolchain(config: &LocalConfig, components: &[&str]) -> CommandSpec {
    let mut args = vec![
        "toolchain".into(),
        "install".into(),
        config.nightly_toolchain.clone(),
        "--profile".into(),
        "minimal".into(),
    ];
    for component in components {
        args.extend(["--component".into(), (*component).into()]);
    }
    CommandSpec {
        executable: "rustup".into(),
        args,
        env: Default::default(),
    }
}

/// Creates a verifier invocation with the selected nightly toolchain.
///
/// # Parameters
///
/// * `suite` - The verification suite name.
/// * `config` - The project-local nightly toolchain setting.
///
/// # Returns
///
/// A verifier command with the nightly selection in its child environment.
fn verify_suite(suite: &str, config: &LocalConfig) -> CommandSpec {
    CommandSpec {
        executable: "rs-infra-verify".into(),
        args: vec!["run".into(), "--suite".into(), suite.into()],
        env: [("RS_INFRA_NIGHTLY_TOOLCHAIN".into(), config.nightly_toolchain.clone())].into(),
    }
}

/// Creates a fuzz verifier invocation with its mode and smoke limits.
///
/// # Parameters
///
/// * `config` - The project-local fuzz behavior and resource limits.
///
/// # Returns
///
/// A fuzz-suite command with all configured values in its child environment.
fn verify_fuzz(config: &LocalConfig) -> CommandSpec {
    let mut command = verify_suite("fuzz", config);
    command.env.extend([
        ("RS_INFRA_FUZZ_MODE".into(), config.fuzz_mode.clone()),
        (
            "RS_INFRA_FUZZ_SECONDS_PER_TARGET".into(),
            config.fuzz_seconds_per_target.to_string(),
        ),
        ("RS_INFRA_FUZZ_MAX_LEN".into(), config.fuzz_max_len.to_string()),
    ]);
    let jobs = config.fuzz_jobs.unwrap_or_else(|| {
        if cfg!(target_os = "linux") {
            std::thread::available_parallelism().map_or(1, |cpus| cpus.get().min(8) as u32)
        } else {
            0
        }
    });
    command.env.insert("RS_INFRA_FUZZ_JOBS".into(), jobs.to_string());
    command
}

/// Creates a Loom invocation with the model-checking cfg enabled.
///
/// # Parameters
///
/// * `config` - The project-local nightly toolchain setting.
///
/// # Returns
///
/// A Loom-suite command with `RUSTFLAGS=--cfg loom` for its child process.
fn verify_loom(config: &LocalConfig) -> CommandSpec {
    let mut command = verify_suite("loom", config);
    command.env.insert("RUSTFLAGS".into(), "--cfg loom".into());
    command
}

/// Reports elapsed time for a task, including a failed task.
///
/// # Parameters
///
/// * `name` - CI task name.
/// * `start` - Time when the task started.
/// * `result` - Result of the task.
pub(crate) fn report_duration(name: &str, start: std::time::Instant, result: &Result<()>) {
    let status = if result.is_ok() { "completed" } else { "failed" };
    eprintln!("{name}: {status} in {:.2}s", start.elapsed().as_secs_f64());
}

/// Installs cargo-fuzz only when the exact configured version is unavailable.
///
/// # Errors
///
/// Returns an error if Cargo cannot inspect or install the requested version.
///
/// # Parameters
///
/// * `project` - The project directory used for the Cargo version probe.
/// * `config` - The exact cargo-fuzz version and mode configuration.
/// * `execution` - Compiler cache settings for this CI invocation.
pub(crate) fn ensure_fuzz(project: &Path, config: &LocalConfig, execution: &Execution) -> Result<()> {
    if config.fuzz_mode == "disabled" {
        println!("fuzz: disabled; skipping cargo-fuzz installation");
        return Ok(());
    }
    let version = Command::new("cargo")
        .args(["fuzz", "--version"])
        .current_dir(project)
        .output();
    if version.is_ok_and(|output| {
        output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .trim_end()
                .ends_with(&config.fuzz_version)
    }) {
        return Ok(());
    }
    let install = CommandSpec {
        executable: "cargo".into(),
        args: vec![
            "install".into(),
            "cargo-fuzz".into(),
            "--locked".into(),
            "--version".into(),
            config.fuzz_version.clone(),
        ],
        env: Default::default(),
    };
    execute(project, &install, execution)
}

/// Creates a child process in the canonical project root without changing
/// global state.
///
/// # Parameters
///
/// * `project` - The working directory assigned to the child process.
/// * `spec` - The executable, arguments, and environment for the child.
/// * `execution` - Compiler cache settings for this CI invocation.
///
/// # Returns
///
/// A configured command that has not yet been started.
///
/// # Errors
///
/// Returns an error if the configured Cargo runner cannot be resolved or
/// installed.
pub(crate) fn process(project: &Path, spec: &CommandSpec, execution: &Execution) -> Result<Command> {
    let mut command = cargo_runner::wrap(spec)?.unwrap_or_else(|| Command::new(&spec.executable));
    execution.apply(&mut command, spec);
    command.current_dir(project).args(&spec.args).envs(&spec.env);
    if spec.env.contains_key("RUSTFLAGS") {
        command.env_remove("CARGO_ENCODED_RUSTFLAGS");
    }
    if spec.env.get("RS_INFRA_FUZZ_JOBS").is_some_and(|jobs| jobs == "0") {
        command.env_remove("RS_INFRA_FUZZ_JOBS");
    }
    Ok(command)
}

/// Executes one planned command, forwarding output and failing on any nonzero
/// exit.
///
/// # Parameters
///
/// * `project` - The working directory for the command.
/// * `spec` - The command to start.
/// * `execution` - Compiler cache settings for this CI invocation.
///
/// # Errors
///
/// Returns an error if the process cannot start or exits unsuccessfully.
pub(crate) fn execute(project: &Path, spec: &CommandSpec, execution: &Execution) -> Result<()> {
    let status = process(project, spec, execution)?
        .status()
        .with_context(|| format!("failed to start {} {:?}", spec.executable, spec.args))?;
    if !status.success() {
        bail!("{} {:?} failed with {status}", spec.executable, spec.args);
    }
    Ok(())
}

/// Audits dependencies and retries only recognized advisory-database fetch
/// failures. Captures and forwards both streams; vulnerability and retry
/// failures remain fatal.
///
/// # Parameters
///
/// * `project` - The working directory for Cargo Audit.
/// * `spec` - The initial audit command to run.
/// * `config` - The setting controlling fallback to cached advisory data.
/// * `execution` - Compiler cache settings for this CI invocation.
///
/// # Errors
///
/// Returns an error if the command cannot start, reports a non-retryable
/// failure, or its cached-data retry fails.
pub(crate) fn audit(project: &Path, spec: &CommandSpec, config: &LocalConfig, execution: &Execution) -> Result<()> {
    let output = process(project, spec, execution)?
        .output()
        .context("failed to start cargo audit")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    print!("{stdout}");
    eprint!("{stderr}");
    if output.status.success() {
        return Ok(());
    }
    let log = format!("{stdout}\n{stderr}").to_lowercase();
    if config.audit_cached_fallback
        && [
            "couldn't fetch advisory database",
            "failed to fetch advisory database",
            "failed to prepare fetch",
            "error sending request",
        ]
        .iter()
        .any(|message| log.contains(message))
    {
        eprintln!("warning: audit database fetch failed; retrying cached data. CI must also audit current data.");
        let mut retry = spec.clone();
        retry.args.extend(["--no-fetch".into(), "--stale".into()]);
        return execute(project, &retry, execution);
    }
    bail!("cargo audit failed with {}", output.status)
}

#[cfg(test)]
mod audit_entrypoint_tests {
    use std::collections::BTreeMap;
    use std::fs;

    use tempfile::tempdir;

    use super::audit;
    use crate::CommandSpec;
    use crate::execution::Execution;
    use crate::local_config::LocalConfig;

    #[test]
    fn test_audit_accepts_successful_command() {
        let project = tempdir().expect("project");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"audit-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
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
    fn test_hook_omits_missing_project_hook() {
        let project = tempdir().expect("project");
        let config = LocalConfig::default();
        assert!(super::hook(project.path(), &config).expect("missing hook").is_empty());
    }
}

#[cfg(test)]
mod local_command_tests {
    use std::collections::BTreeMap;
    use std::fs;

    use tempfile::tempdir;

    use super::audit;
    use super::ensure_fuzz;
    use super::execute;
    use super::rustup_toolchain;
    use super::verify_fuzz;
    use super::verify_loom;
    use super::verify_suite;
    use crate::CommandSpec;
    use crate::execution::Execution;
    use crate::local_config::LocalConfig;

    fn project() -> tempfile::TempDir {
        let project = tempdir().expect("project");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"local-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
        project
    }

    #[test]
    fn test_verification_command_builders_preserve_suite_settings() {
        let config = LocalConfig {
            nightly_toolchain: "nightly-2026-06-05".into(),
            fuzz_version: "0.13.2".into(),
            ..LocalConfig::default()
        };
        assert!(
            rustup_toolchain(&config, &["miri", "rust-src"])
                .args
                .contains(&"nightly-2026-06-05".into())
        );
        assert!(
            verify_suite("test", &config)
                .args
                .ends_with(&["run".into(), "--suite".into(), "test".into()])
        );
        assert_eq!(
            verify_fuzz(&config).env.get("RS_INFRA_FUZZ_MAX_LEN"),
            Some(&"4096".into())
        );
        assert_eq!(verify_loom(&config).env.get("RUSTFLAGS"), Some(&"--cfg loom".into()));
    }

    #[test]
    fn test_disabled_fuzz_mode_skips_fuzz_installation() {
        let config = LocalConfig {
            fuzz_mode: "disabled".into(),
            ..LocalConfig::default()
        };
        let project = project();
        let execution = Execution::new(project.path()).expect("execution");
        ensure_fuzz(project.path(), &config, &execution).expect("disabled fuzz");
    }

    #[test]
    fn test_execute_reports_failure_to_start_child() {
        let project = project();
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
        let project = project();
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

    #[test]
    fn test_load_config_reports_invalid_toml() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
        fs::write(project.path().join(".infra/ci/ci.toml"), "tasks = [\n").expect("invalid config");
        let error = crate::workflow::load_config(project.path()).expect_err("invalid TOML");
        assert!(format!("{error:#}").contains("failed to parse"));
    }
}
