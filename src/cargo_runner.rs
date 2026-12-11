// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Resolves the optional Cargo slot runner and installs it on first use.

use std::env;
use std::fs;
use std::fs::OpenOptions;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use anyhow::Context;
use anyhow::Result;
use anyhow::ensure;

use crate::CommandSpec;
use crate::execution::reuse_cargo_target_dir;

const RUNNER_REVISION: &str = "772fb2fac5328666eb485b8134178624382f9f07";
const RUNNER_REPOSITORY: &str = "https://github.com/qubit-ltd/rs-infra-cargo.git";

/// Wraps a Cargo command or a delegated tool that needs a build slot.
///
/// # Parameters
///
/// - `spec`: The command and arguments from the CI plan.
///
/// # Returns
///
/// A configured launcher when the operation uses the pool.
///
/// # Errors
///
/// Returns runner lookup or installation errors.
pub(crate) fn wrap(spec: &CommandSpec) -> Result<Option<Command>> {
    if !cfg!(target_os = "linux")
        || env::var_os("GITHUB_ACTIONS").is_some_and(|value| value == "true")
        || env::var_os("RS_INFRA_CARGO_RUN").is_some_and(|value| value == "0")
        || env::var_os("CARGO_RUN_ACTIVE").is_some()
        || reuse_cargo_target_dir()
    {
        return Ok(None);
    }
    let executable = Path::new(&spec.executable).file_name().and_then(|name| name.to_str());
    let direct = executable == Some("cargo")
        && spec
            .args
            .iter()
            .find(|argument| !argument.starts_with('+'))
            .is_some_and(|name| matches!(name.as_str(), "build" | "check" | "clippy" | "doc" | "test"));
    let delegated = match executable {
        Some("rs-infra-verify") => spec.args.iter().any(|argument| argument == "run"),
        Some(
            "rs-infra-coverage" | "rs-infra-platform" | "rs-infra-pages" | "rs-infra-dependency" | "rs-infra-style",
        ) => true,
        _ => false,
    };
    if !direct && !delegated {
        return Ok(None);
    }
    let runner = match runner_on_path()? {
        Some(path) => path,
        None => install()?,
    };
    let mut command = Command::new(runner);
    if delegated {
        command.arg("exec");
    }
    command.arg("--").arg(&spec.executable);
    Ok(Some(command))
}

/// Finds an executable on the caller's PATH before changing working directory.
///
/// # Returns
///
/// A compatible `cargo-run` path, or `None` when none is available on `PATH`.
///
/// # Errors
///
/// Returns an error if the current directory cannot be resolved.
fn runner_on_path() -> Result<Option<PathBuf>> {
    let Some(path) = env::var_os("PATH") else {
        return Ok(None);
    };
    let cwd = env::current_dir().context("resolve current directory for cargo-run lookup")?;
    Ok(env::split_paths(&path)
        .map(|directory| cwd.join(directory).join("cargo-run"))
        .find(|candidate| supports_delegated_commands(candidate)))
}

/// Checks that a PATH installation supports the delegated launcher.
///
/// # Parameters
///
/// - `path`: Candidate executable path.
///
/// # Returns
///
/// Whether the candidate advertises the delegated `cargo-run exec` command.
fn supports_delegated_commands(path: &Path) -> bool {
    executable(path)
        && Command::new(path).arg("--help").output().is_ok_and(|output| {
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("cargo-run exec -- COMMAND")
        })
}

/// Checks whether a candidate is a regular file executable on the host.
///
/// # Parameters
///
/// - `path`: Candidate executable path.
///
/// # Returns
///
/// Whether the path names an executable regular file.
fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

/// Installs the pinned runner under a cache lock shared by CI processes.
///
/// # Returns
///
/// The path to the pinned `cargo-run` executable, installed if necessary.
///
/// # Errors
///
/// Returns an error if the cache directory cannot be resolved or prepared,
/// the install lock cannot be acquired, or Cargo fails to install the runner.
fn install() -> Result<PathBuf> {
    let root = env::var_os("RS_INFRA_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| env::var_os("XDG_CACHE_HOME").map(|path| PathBuf::from(path).join("qubit")))
        .or_else(|| env::home_dir().map(|path| path.join(".cache/qubit")))
        .context("set RS_INFRA_CACHE_DIR, XDG_CACHE_HOME, or HOME to install cargo-run")?
        .join("rs-infra/cargo-run")
        .join(RUNNER_REVISION);
    fs::create_dir_all(&root).with_context(|| format!("create cargo-run install cache {}", root.display()))?;
    let root = root.canonicalize().context("resolve cargo-run install cache")?;
    let runner = root.join("bin/cargo-run");
    if executable(&runner) {
        return Ok(runner);
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("install.lock"))
        .context("open cargo-run install lock")?;
    lock.lock().context("acquire cargo-run install lock")?;
    if executable(&runner) {
        return Ok(runner);
    }

    let build = tempfile::Builder::new().prefix("install-").tempdir_in(&root)?;
    eprintln!("rs-infra-ci: installing cargo-run at revision {RUNNER_REVISION}");
    let status = Command::new("cargo")
        .args([
            "install",
            "--locked",
            "--git",
            RUNNER_REPOSITORY,
            "--rev",
            RUNNER_REVISION,
            "--bin",
            "cargo-run",
        ])
        .arg("--root")
        .arg(&root)
        .arg("qubit-infra-cargo")
        .current_dir(&root)
        .env("CARGO_HOME", root.join("cargo-home"))
        .env("CARGO_TARGET_DIR", build.path())
        .env("CARGO_BUILD_BUILD_DIR", build.path())
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status()
        .context("start Cargo to install cargo-run")?;
    ensure!(
        status.success() && executable(&runner),
        "cargo-run installation failed with {status}"
    );
    Ok(runner)
}
