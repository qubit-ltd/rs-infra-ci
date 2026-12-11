// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Compiler-cache configuration shared by CI commands.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use serde_json::Value;
use serde_json::from_slice;

use crate::CommandSpec;

static EXECUTION_NONCE: AtomicU64 = AtomicU64::new(0);

/// Compiler cache settings shared by every command in one CI invocation.
pub(crate) struct Execution {
    /// Whether this invocation configured sccache.
    compiler_cache: bool,
    /// Directory used to validate cleanup of an isolated target; borrowed mode
    /// stores the caller-owned target directory here.
    target_parent: PathBuf,
    /// Cargo target directory assigned to child commands for this invocation.
    target_directory: PathBuf,
    /// Whether the target directory belongs to the caller and must be
    /// preserved.
    borrowed_target: bool,
    /// Whether cleanup has already removed the isolated target directory.
    cleaned: bool,
}

impl Execution {
    /// Selects sccache when available and preserves caller-configured wrappers.
    ///
    /// # Parameters
    ///
    /// * `project` - Project directory used to resolve Cargo configuration.
    ///
    /// # Returns
    ///
    /// The compiler cache settings for this invocation.
    pub(crate) fn new(project: &Path) -> Result<Self> {
        let compiler_cache = if std::env::var_os("RS_INFRA_SCCACHE").is_some_and(|value| value == "0") {
            eprintln!("rs-infra-ci: sccache disabled");
            false
        } else if cargo_wrapper_configured(project) {
            eprintln!("rs-infra-ci: using caller-configured compiler wrapper");
            false
        } else {
            let available = Command::new("sccache")
                .arg("--version")
                .output()
                .is_ok_and(|output| output.status.success());
            if available {
                eprintln!("rs-infra-ci: sccache enabled");
            } else {
                eprintln!("rs-infra-ci: sccache unavailable; using Cargo build cache");
            }
            available
        };
        if reuse_cargo_target_dir() {
            let target_directory = borrowed_cargo_target_dir()?;
            return Ok(Self {
                compiler_cache,
                target_parent: target_directory.clone(),
                target_directory,
                borrowed_target: true,
                cleaned: false,
            });
        }
        let target_parent = cargo_target_directory(project)?.join("rs-infra-ci");
        std::fs::create_dir_all(&target_parent)
            .with_context(|| format!("failed to create Cargo target parent {}", target_parent.display()))?;
        let target_parent = target_parent
            .canonicalize()
            .with_context(|| format!("failed to resolve Cargo target parent {}", target_parent.display()))?;
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let nonce = EXECUTION_NONCE.fetch_add(1, Ordering::Relaxed);
        let target_directory = target_parent.join(format!("run-{}-{timestamp}-{nonce}", std::process::id()));
        std::fs::create_dir(&target_directory)
            .with_context(|| format!("failed to create Cargo target {}", target_directory.display()))?;
        Ok(Self {
            compiler_cache,
            target_parent,
            target_directory,
            borrowed_target: false,
            cleaned: false,
        })
    }

    /// Applies cache settings to the child and its descendants.
    ///
    /// # Parameters
    ///
    /// * `command` - Child process to configure.
    /// * `spec` - Per-command environment overrides.
    pub(crate) fn apply(&self, command: &mut Command, spec: &CommandSpec) {
        command.env("CARGO_TARGET_DIR", &self.target_directory);
        if self.compiler_cache {
            command.env("RUSTC_WRAPPER", "sccache");
            if std::env::var_os("CARGO_INCREMENTAL").is_none() && !spec.env.contains_key("CARGO_INCREMENTAL") {
                command.env("CARGO_INCREMENTAL", "0");
            }
            // Coverage uses incremental compilation. Let sccache pass those
            // invocations through to rustc while caching normal builds.
            for setting in ["SCCACHE_ALLOW_INCREMENTAL", "SCCACHE_IGNORE_SERVER_IO_ERROR"] {
                if std::env::var_os(setting).is_none() && !spec.env.contains_key(setting) {
                    command.env(setting, "1");
                }
            }
        }
    }

    /// Reports cache statistics without changing the CI task result.
    pub(crate) fn report(&self) {
        if self.compiler_cache
            && let Ok(output) = Command::new("sccache").arg("--show-stats").output()
            && output.status.success()
        {
            eprintln!("rs-infra-ci: sccache statistics (shared server counters)");
            eprint!("{}", String::from_utf8_lossy(&output.stdout));
        }
    }

    /// Returns the Cargo target directory assigned to child commands.
    ///
    /// # Returns
    ///
    /// The path Cargo uses for build artifacts during this invocation.
    pub(crate) fn target_directory(&self) -> &Path {
        &self.target_directory
    }

    /// Removes this invocation's isolated target directory.
    ///
    /// Caller-owned target directories are preserved and treated as already
    /// cleaned. Isolated directories are removed only when they remain under
    /// the expected parent and have the expected run-specific name.
    pub(crate) fn cleanup(&mut self) -> Result<()> {
        if self.borrowed_target {
            self.cleaned = true;
            return Ok(());
        }
        if self.target_directory.parent() != Some(self.target_parent.as_path())
            || !self
                .target_directory
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("run-"))
        {
            bail!(
                "refusing to clean unexpected Cargo target {}",
                self.target_directory.display()
            );
        }
        std::fs::remove_dir_all(&self.target_directory)
            .with_context(|| format!("unable to clean Cargo target {}", self.target_directory.display()))?;
        self.cleaned = true;
        Ok(())
    }
}

/// Cleans up an isolated target directory if explicit cleanup has not
/// completed successfully.
impl Drop for Execution {
    /// Removes an isolated target directory while preserving caller-owned
    /// targets and targets whose cleanup already completed.
    fn drop(&mut self) {
        if self.cleaned || self.borrowed_target {
            return;
        }
        if self.target_directory.parent() != Some(self.target_parent.as_path())
            || !self
                .target_directory
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("run-"))
        {
            eprintln!(
                "rs-infra-ci: refusing to clean unexpected Cargo target {}",
                self.target_directory.display()
            );
            return;
        }
        if let Err(error) = std::fs::remove_dir_all(&self.target_directory)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!(
                "rs-infra-ci: unable to clean Cargo target {}: {error}",
                self.target_directory.display()
            );
        }
    }
}

/// Whether the caller explicitly asked Cargo commands to borrow its target.
pub(crate) fn reuse_cargo_target_dir() -> bool {
    std::env::var_os("RS_INFRA_REUSE_CARGO_TARGET_DIR").is_some_and(|value| value == "1")
}

/// Returns the required existing absolute target directory supplied by the
/// caller.
pub(crate) fn borrowed_cargo_target_dir() -> Result<PathBuf> {
    let value = std::env::var_os("CARGO_TARGET_DIR")
        .context("RS_INFRA_REUSE_CARGO_TARGET_DIR=1 requires an existing absolute CARGO_TARGET_DIR")?;
    let path = PathBuf::from(value);
    if !path.is_absolute() || !path.is_dir() {
        bail!(
            "RS_INFRA_REUSE_CARGO_TARGET_DIR=1 requires an existing absolute CARGO_TARGET_DIR: {}",
            path.display()
        );
    }
    Ok(path)
}

/// Resolves Cargo's target directory for a project by querying its metadata.
///
/// # Parameters
///
/// * `project` - Project directory containing the Cargo manifest.
///
/// # Returns
///
/// Cargo's absolute target directory.
///
/// # Errors
///
/// Returns an error if Cargo metadata cannot run or fails, its output is
/// invalid, or `target_directory` is missing, is not a string, or is relative.
pub(crate) fn cargo_target_directory(project: &Path) -> Result<PathBuf> {
    let manifest = project.join("Cargo.toml");
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .current_dir(project)
        .output()
        .with_context(|| format!("failed to run cargo metadata for {}", manifest.display()))?;
    if !output.status.success() {
        bail!(
            "cargo metadata failed for {}: {}",
            manifest.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let metadata: Value = from_slice(&output.stdout).context("invalid cargo metadata JSON")?;
    let target = metadata["target_directory"]
        .as_str()
        .context("cargo metadata omitted target_directory")?;
    let target = PathBuf::from(target);
    if !target.is_absolute() {
        bail!(
            "cargo metadata returned a relative target_directory: {}",
            target.display()
        );
    }
    Ok(target)
}

/// Checks Cargo's environment and project configuration layers for wrappers.
///
/// # Parameters
///
/// * `project` - Project directory at the start of the Cargo configuration
///   search.
///
/// # Returns
///
/// Whether Cargo has a wrapper override or a configuration that cannot be
/// interpreted here.
fn cargo_wrapper_configured(project: &Path) -> bool {
    const WRAPPERS: [&str; 4] = [
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    ];
    if WRAPPERS.into_iter().any(|key| std::env::var_os(key).is_some()) {
        return true;
    }
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(|path| project.join(path))
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")));
    project
        .ancestors()
        .map(|dir| dir.join(".cargo"))
        .chain(cargo_home)
        .any(|dir: PathBuf| {
            let legacy = dir.join("config");
            let path = if legacy.exists() {
                legacy
            } else {
                dir.join("config.toml")
            };
            match std::fs::read_to_string(path) {
                Ok(text) => text.parse::<toml::Table>().map_or(true, |config| {
                    config.contains_key("include")
                        || config
                            .get("build")
                            .and_then(toml::Value::as_table)
                            .is_some_and(|build| {
                                build.contains_key("rustc-wrapper") || build.contains_key("rustc-workspace-wrapper")
                            })
                        || config
                            .get("env")
                            .and_then(toml::Value::as_table)
                            .is_some_and(|env| WRAPPERS.into_iter().any(|key| env.contains_key(key)))
                }),
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            }
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::Command;

    use tempfile::tempdir;

    use super::Execution;
    use crate::CommandSpec;

    fn spec() -> CommandSpec {
        CommandSpec {
            executable: "true".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn test_apply_sets_target_and_leaves_caller_wrapper_settings_alone() {
        let target = std::env::temp_dir().join("rs-infra-ci-test-target");
        let execution = Execution {
            compiler_cache: false,
            target_parent: target.clone(),
            target_directory: target.clone(),
            borrowed_target: true,
            cleaned: false,
        };
        let mut command = Command::new("true");
        execution.apply(&mut command, &spec());
        let env = command.get_envs().collect::<Vec<_>>();
        assert!(
            env.iter()
                .any(|(key, value)| *key == "CARGO_TARGET_DIR" && value.is_some_and(|v| v == target.as_os_str()))
        );
        assert!(!env.iter().any(|(key, _)| *key == "RUSTC_WRAPPER"));
        assert_eq!(execution.target_directory(), target);
    }

    #[test]
    fn test_cleanup_removes_only_the_owned_run_directory() {
        let parent = tempdir().expect("target parent");
        let path = parent.path().join("run-test");
        std::fs::create_dir(&path).expect("isolated target");
        let mut execution = Execution {
            compiler_cache: false,
            target_parent: parent.path().to_path_buf(),
            target_directory: path.clone(),
            borrowed_target: false,
            cleaned: false,
        };
        execution.cleanup().expect("cleanup");
        assert!(!path.exists());
        drop(execution);
    }

    #[test]
    fn test_drop_cleans_an_owned_run_directory() {
        let parent = tempdir().expect("target parent");
        let path = parent.path().join("run-drop-test");
        std::fs::create_dir(&path).expect("isolated target");
        drop(Execution {
            compiler_cache: false,
            target_parent: parent.path().to_path_buf(),
            target_directory: path.clone(),
            borrowed_target: false,
            cleaned: false,
        });
        assert!(!path.exists());
    }

    #[test]
    fn test_borrowed_cleanup_preserves_caller_target() {
        let target = tempdir().expect("borrowed target");
        let marker = target.path().join("keep");
        std::fs::write(&marker, "caller-owned").expect("marker");
        let mut execution = Execution {
            compiler_cache: false,
            target_parent: target.path().to_path_buf(),
            target_directory: target.path().to_path_buf(),
            borrowed_target: true,
            cleaned: false,
        };
        execution.cleanup().expect("borrowed cleanup");
        assert_eq!(
            std::fs::read_to_string(marker).expect("preserved marker"),
            "caller-owned"
        );
    }
}

#[cfg(test)]
mod construction_tests {
    use std::fs;
    use std::path::PathBuf;

    use tempfile::tempdir;

    use super::Execution;

    #[test]
    fn test_new_resolves_target_and_cleanup_respects_target_ownership() {
        let project = tempdir().expect("project");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"execution-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join(".cargo")).expect("Cargo configuration directory");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Coverage fixture.\n").expect("fixture source");
        fs::write(
            project.path().join(".cargo/config.toml"),
            "[build]\nrustc-wrapper = \"caller-wrapper\"\n",
        )
        .expect("wrapper config");

        let borrowed = super::reuse_cargo_target_dir();
        assert!(super::cargo_wrapper_configured(project.path()));
        assert!(
            super::cargo_target_directory(project.path())
                .expect("Cargo target directory")
                .is_absolute()
        );
        let caller_target = super::borrowed_cargo_target_dir().expect("caller target directory");
        assert_eq!(
            caller_target,
            PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").expect("target env"))
        );
        let mut execution = Execution::new(project.path()).expect("execution");
        let target = execution.target_directory().to_path_buf();
        assert!(target.is_absolute());
        assert!(target.is_dir());
        execution.report();
        execution.cleanup().expect("cleanup");
        assert_eq!(target.is_dir(), borrowed, "borrowed targets remain caller-owned");
    }
}

#[cfg(test)]
mod cleanup_error_tests {
    use tempfile::tempdir;

    use super::Execution;

    #[test]
    fn test_cleanup_reports_missing_owned_directory() {
        let parent = tempdir().expect("target parent");
        let path = parent.path().join("run-removed");
        std::fs::create_dir(&path).expect("isolated target");
        std::fs::remove_dir(&path).expect("remove target before cleanup");
        let mut execution = Execution {
            compiler_cache: false,
            target_parent: parent.path().to_path_buf(),
            target_directory: path,
            borrowed_target: false,
            cleaned: false,
        };
        assert!(execution.cleanup().is_err());
    }
}

#[cfg(all(test, unix))]
mod defensive_path_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use tempfile::tempdir;

    use super::Execution;
    use super::cargo_target_directory;

    #[test]
    fn test_drop_preserves_unexpected_path() {
        let parent = tempdir().expect("target parent");
        let path = parent.path().join("caller-data");
        fs::create_dir(&path).expect("caller directory");
        let marker = path.join("keep");
        fs::write(&marker, "caller-owned").expect("marker");
        drop(Execution {
            compiler_cache: false,
            target_parent: parent.path().to_path_buf(),
            target_directory: path.clone(),
            borrowed_target: false,
            cleaned: false,
        });
        assert_eq!(fs::read_to_string(marker).expect("marker survives"), "caller-owned");
    }

    #[test]
    fn test_wrapper_in_environment_configuration_is_detected() {
        let project = tempdir().expect("project");
        fs::create_dir(project.path().join(".cargo")).expect("Cargo configuration directory");
        fs::write(
            project.path().join(".cargo/config.toml"),
            "[env]\nRUSTC_WORKSPACE_WRAPPER = \"caller-wrapper\"\n",
        )
        .expect("environment wrapper configuration");
        assert!(super::cargo_wrapper_configured(project.path()));
    }

    #[test]
    fn test_unreadable_cargo_configuration_is_treated_as_custom_wrapper() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".cargo/config.toml")).expect("configuration path directory");
        assert!(super::cargo_wrapper_configured(project.path()));
    }

    #[test]
    fn test_malformed_cargo_configuration_is_treated_as_custom_wrapper_in_isolated_process() {
        const CHILD: &str = "RS_INFRA_TEST_MALFORMED_CARGO_CONFIG_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempdir().expect("project");
            fs::create_dir(project.path().join(".cargo")).expect("Cargo configuration directory");
            fs::write(project.path().join(".cargo/config.toml"), "[build\n").expect("malformed config");
            assert!(super::cargo_wrapper_configured(project.path()));
            return;
        }

        let sandbox = tempdir().expect("isolated Cargo home");
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_malformed_cargo_configuration_is_treated_as_custom_wrapper_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("CARGO_HOME", sandbox.path())
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")
            .output()
            .expect("malformed-config child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn test_cargo_target_directory_rejects_relative_metadata_path_in_isolated_process() {
        const CHILD: &str = "RS_INFRA_TEST_RELATIVE_TARGET_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempdir().expect("project");
            assert!(cargo_target_directory(project.path()).is_err());
            return;
        }

        let sandbox = tempdir().expect("fake Cargo sandbox");
        let bin = sandbox.path().join("bin");
        fs::create_dir(&bin).expect("fake Cargo bin");
        let cargo = bin.join("cargo");
        fs::write(
            &cargo,
            "#!/bin/sh\nprintf '{\\\"target_directory\\\":\\\"relative\\\"}'\n",
        )
        .expect("fake Cargo script");
        let mut permissions = fs::metadata(&cargo).expect("fake Cargo metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&cargo, permissions).expect("make fake Cargo executable");
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_cargo_target_directory_rejects_relative_metadata_path_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PATH", path)
            .output()
            .expect("relative-target child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn test_execution_new_handles_disabled_cache_in_isolated_process() {
        const CHILD: &str = "RS_INFRA_TEST_DISABLED_CACHE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempdir().expect("project");
            fs::write(
                project.path().join("Cargo.toml"),
                "[package]\nname = \"cache-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            )
            .expect("manifest");
            fs::create_dir(project.path().join("src")).expect("source directory");
            fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
            let mut execution = Execution::new(project.path()).expect("execution");
            assert!(!execution.compiler_cache);
            execution.cleanup().expect("cleanup");
            return;
        }
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_execution_new_handles_disabled_cache_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("RS_INFRA_SCCACHE", "0")
            .output()
            .expect("disabled-cache child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn test_execution_new_borrows_target_in_isolated_process() {
        const CHILD: &str = "RS_INFRA_TEST_BORROW_TARGET_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempdir().expect("project");
            let mut execution = Execution::new(project.path()).expect("borrowed execution");
            assert!(execution.borrowed_target);
            let target = execution.target_directory().to_path_buf();
            execution.cleanup().expect("borrowed cleanup");
            assert!(target.is_dir());
            return;
        }
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_execution_new_borrows_target_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("RS_INFRA_REUSE_CARGO_TARGET_DIR", "1")
            .output()
            .expect("borrowed-target child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn test_execution_new_uses_available_sccache_in_isolated_process() {
        const CHILD: &str = "RS_INFRA_TEST_SCCACHE_PROBE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempfile::tempdir_in("/tmp").expect("project");
            fs::write(
                project.path().join("Cargo.toml"),
                "[package]\nname = \"sccache-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            )
            .expect("manifest");
            fs::create_dir(project.path().join("src")).expect("source directory");
            fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
            let mut execution = Execution::new(project.path()).expect("execution");
            assert!(execution.compiler_cache);
            execution.cleanup().expect("cleanup");
            return;
        }

        let sandbox = tempdir().expect("sccache sandbox");
        let cargo_home = sandbox.path().join("cargo-home");
        let bin = sandbox.path().join("bin");
        fs::create_dir(&cargo_home).expect("isolated Cargo home");
        fs::create_dir(&bin).expect("fake executable directory");
        let sccache = bin.join("sccache");
        fs::write(&sccache, "#!/bin/sh\nexit 0\n").expect("sccache stub");
        let mut permissions = fs::metadata(&sccache).expect("sccache metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&sccache, permissions).expect("executable sccache stub");
        let path = format!("{}:/home/starfish/.cargo/bin:/usr/bin:/bin", bin.display());
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_execution_new_uses_available_sccache_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("CARGO_HOME", cargo_home)
            .env("PATH", path)
            .env_remove("RS_INFRA_SCCACHE")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")
            .output()
            .expect("sccache-probe child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn test_execution_new_falls_back_when_sccache_probe_fails_in_isolated_process() {
        const CHILD: &str = "RS_INFRA_TEST_SCCACHE_FAILURE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempfile::tempdir_in("/tmp").expect("project");
            fs::write(
                project.path().join("Cargo.toml"),
                "[package]\nname = \"sccache-fallback-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            )
            .expect("manifest");
            fs::create_dir(project.path().join("src")).expect("source directory");
            fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
            let mut execution = Execution::new(project.path()).expect("execution");
            assert!(!execution.compiler_cache);
            execution.cleanup().expect("cleanup");
            return;
        }

        let sandbox = tempdir().expect("sccache sandbox");
        let cargo_home = sandbox.path().join("cargo-home");
        let bin = sandbox.path().join("bin");
        fs::create_dir(&cargo_home).expect("isolated Cargo home");
        fs::create_dir(&bin).expect("fake executable directory");
        let sccache = bin.join("sccache");
        fs::write(&sccache, "#!/bin/sh\nexit 9\n").expect("sccache stub");
        let mut permissions = fs::metadata(&sccache).expect("sccache metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&sccache, permissions).expect("executable sccache stub");
        let path = format!("{}:/home/starfish/.cargo/bin:/usr/bin:/bin", bin.display());
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_execution_new_falls_back_when_sccache_probe_fails_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("CARGO_HOME", cargo_home)
            .env("PATH", path)
            .env_remove("RS_INFRA_SCCACHE")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")
            .output()
            .expect("sccache-failure child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn test_execution_new_reports_metadata_target_parent_creation_failure() {
        const CHILD: &str = "RS_INFRA_TEST_TARGET_PARENT_ERROR_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempdir().expect("project");
            let error = match Execution::new(project.path()) {
                Err(error) => error,
                Ok(_) => panic!("/proc target unexpectedly succeeded"),
            };
            assert!(format!("{error:#}").contains("failed to create Cargo target parent"));
            return;
        }

        let sandbox = tempdir().expect("fake Cargo sandbox");
        let bin = sandbox.path().join("bin");
        fs::create_dir(&bin).expect("fake Cargo bin");
        let cargo = bin.join("cargo");
        fs::write(&cargo, "#!/bin/sh\nprintf '%s' '{\"target_directory\":\"/proc\"}'\n").expect("fake Cargo script");
        let mut permissions = fs::metadata(&cargo).expect("fake Cargo metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&cargo, permissions).expect("make fake Cargo executable");
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_execution_new_reports_metadata_target_parent_creation_failure",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PATH", path)
            .env("RS_INFRA_SCCACHE", "0")
            .output()
            .expect("target-parent-error child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn test_execution_new_reports_cargo_metadata_spawn_failure() {
        const CHILD: &str = "RS_INFRA_TEST_METADATA_SPAWN_ERROR_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempdir().expect("project");
            let error = match Execution::new(project.path()) {
                Err(error) => error,
                Ok(_) => panic!("Cargo metadata unexpectedly succeeded without cargo"),
            };
            assert!(format!("{error:#}").contains("failed to run cargo metadata"));
            return;
        }
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "execution::defensive_path_tests::test_execution_new_reports_cargo_metadata_spawn_failure",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PATH", "")
            .env("RS_INFRA_SCCACHE", "0")
            .output()
            .expect("metadata-error child");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}
