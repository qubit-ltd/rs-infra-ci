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
    /// Canonical directory containing this invocation's isolated Cargo target.
    target_parent: PathBuf,
    /// Cargo target directory assigned to child commands in this invocation.
    target_directory: PathBuf,
    /// Whether the isolated target directory has already been removed.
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

    /// Returns the isolated Cargo target directory for child commands.
    pub(crate) fn target_directory(&self) -> &Path {
        &self.target_directory
    }

    #[cfg(test)]
    pub(crate) fn for_matrix_target_test(target_directory: PathBuf) -> Self {
        let target_parent = target_directory
            .parent()
            .expect("test target directory parent")
            .to_path_buf();
        Self {
            compiler_cache: false,
            target_parent,
            target_directory,
            cleaned: true,
        }
    }

    /// Removes this invocation's isolated Cargo target directory.
    pub(crate) fn cleanup(&mut self) -> Result<()> {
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

impl Drop for Execution {
    /// Removes the isolated target directory if explicit cleanup did not run.
    fn drop(&mut self) {
        if self.cleaned {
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

/// Resolves the Cargo target directory configured for a project.
///
/// # Parameters
///
/// * `project` - Project directory used to resolve Cargo configuration.
pub(crate) fn cargo_target_directory(project: &Path) -> Result<PathBuf> {
    cargo_target_directory_with(project, Path::new("cargo"))
}

/// Resolves the Cargo target directory using a selected Cargo executable.
///
/// # Parameters
///
/// * `project` - Project directory containing the Cargo manifest.
/// * `cargo` - Cargo executable used to request metadata.
///
/// # Errors
///
/// Returns an error when Cargo cannot start, metadata fails, or its output
/// omits a valid absolute target directory.
fn cargo_target_directory_with(project: &Path, cargo: &Path) -> Result<PathBuf> {
    let manifest = project.join("Cargo.toml");
    let output = Command::new(cargo)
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
    parse_cargo_target_directory(&output.stdout)
}

/// Extracts Cargo's absolute target directory from metadata JSON.
///
/// # Parameters
///
/// * `stdout` - Cargo metadata JSON output.
///
/// # Errors
///
/// Returns an error when the JSON is invalid or its target directory is
/// missing or relative.
fn parse_cargo_target_directory(stdout: &[u8]) -> Result<PathBuf> {
    let metadata: Value = from_slice(stdout).context("invalid cargo metadata JSON")?;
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
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(|path| project.join(path))
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")));
    cargo_wrapper_configuration_present(
        project,
        cargo_home,
        WRAPPERS.into_iter().any(|key| std::env::var_os(key).is_some()),
    )
}

/// Checks supplied Cargo configuration layers for compiler wrappers.
///
/// # Parameters
///
/// * `project` - Project directory whose ancestor `.cargo` folders are read.
/// * `cargo_home` - Optional additional Cargo home configuration directory.
/// * `has_env_wrapper` - Whether any wrapper environment variable is set.
///
/// # Returns
///
/// Whether a wrapper is configured or a configuration cannot be interpreted.
fn cargo_wrapper_configuration_present(project: &Path, cargo_home: Option<PathBuf>, has_env_wrapper: bool) -> bool {
    const WRAPPERS: [&str; 4] = [
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    ];
    if has_env_wrapper {
        return true;
    }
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
    use std::path::PathBuf;
    use std::process::Command;

    use tempfile::tempdir;

    use super::Execution;
    use super::cargo_target_directory;
    use super::cargo_target_directory_with;
    use super::cargo_wrapper_configuration_present;
    use super::cargo_wrapper_configured;
    use super::parse_cargo_target_directory;
    use crate::CommandSpec;

    #[test]
    fn test_parse_cargo_target_directory_rejects_invalid_metadata() {
        assert!(parse_cargo_target_directory(b"not JSON").is_err());
        assert!(parse_cargo_target_directory(br#"{"packages":[]}"#).is_err());
        assert!(parse_cargo_target_directory(br#"{"target_directory":"relative/target"}"#).is_err());
    }

    #[test]
    fn test_parse_cargo_target_directory_accepts_absolute_path() {
        let expected = PathBuf::from("/tmp/cargo-target");
        let metadata = br#"{"target_directory":"/tmp/cargo-target"}"#;
        assert_eq!(
            parse_cargo_target_directory(metadata).expect("target directory"),
            expected
        );
    }

    #[test]
    fn test_cargo_target_directory_reports_cargo_failure() {
        let project = tempdir().expect("project directory");
        assert!(cargo_target_directory(project.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn test_cargo_target_directory_rejects_metadata_without_target_directory() {
        use std::os::unix::fs::PermissionsExt;

        let project = tempdir().expect("project directory");
        let fake_cargo = project.path().join("fake-cargo");
        std::fs::write(&fake_cargo, "#!/bin/sh\nprintf '%s\\n' '{\"packages\":[]}'\n").expect("fake Cargo");
        let mut permissions = std::fs::metadata(&fake_cargo)
            .expect("fake Cargo metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&fake_cargo, permissions).expect("make fake Cargo executable");

        let error = cargo_target_directory_with(project.path(), &fake_cargo).expect_err("missing metadata field");
        assert!(format!("{error:#}").contains("target_directory"));

        std::fs::write(&fake_cargo, "#!/bin/sh\nprintf '%s\\n' 'not JSON'\n").expect("malformed fake Cargo output");
        let error = cargo_target_directory_with(project.path(), &fake_cargo).expect_err("malformed metadata JSON");
        assert!(format!("{error:#}").contains("invalid cargo metadata JSON"));

        let missing_cargo = project.path().join("missing-cargo");
        let error = cargo_target_directory_with(project.path(), &missing_cargo).expect_err("Cargo executable missing");
        assert!(format!("{error:#}").contains("failed to run cargo metadata"));
    }

    #[test]
    fn test_execution_creates_applies_and_cleans_isolated_target() {
        let project = tempdir().expect("project directory");
        std::fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"execution-target-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        let source = project.path().join("src");
        std::fs::create_dir(&source).expect("source directory");
        std::fs::write(source.join("lib.rs"), "pub fn fixture() {}\n").expect("source");

        let mut execution = Execution::new(project.path()).expect("execution");
        let target = execution.target_directory().to_path_buf();
        assert!(target.is_dir());
        assert!(
            target
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("run-"))
        );

        let mut command = Command::new("cargo");
        execution.apply(
            &mut command,
            &CommandSpec {
                executable: "cargo".into(),
                args: vec!["check".into()],
                env: BTreeMap::new(),
            },
        );
        assert!(
            command
                .get_envs()
                .any(|(key, value)| { key == "CARGO_TARGET_DIR" && value == Some(target.as_os_str()) })
        );
        execution.report();
        execution.cleanup().expect("cleanup");
        assert!(!target.exists());
    }

    #[test]
    fn test_apply_configures_sccache_for_child_commands() {
        let root = tempdir().expect("target root");
        let parent = root.path().join("rs-infra-ci");
        std::fs::create_dir_all(&parent).expect("target parent");
        let target = parent.join("run-cache-test");
        std::fs::create_dir(&target).expect("run target");
        let execution = Execution {
            compiler_cache: true,
            target_parent: parent,
            target_directory: target.clone(),
            cleaned: true,
        };
        let mut command = Command::new("cargo");
        execution.apply(
            &mut command,
            &CommandSpec {
                executable: "cargo".into(),
                args: vec!["test".into()],
                env: BTreeMap::new(),
            },
        );

        let env: BTreeMap<_, _> = command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        assert_eq!(env.get("RUSTC_WRAPPER").map(String::as_str), Some("sccache"));
        assert_eq!(
            env.get("CARGO_TARGET_DIR").map(String::as_str),
            Some(target.to_string_lossy().as_ref())
        );

        let caller_execution = Execution {
            compiler_cache: false,
            target_parent: root.path().to_path_buf(),
            target_directory: target.clone(),
            cleaned: true,
        };
        let mut caller_command = Command::new("cargo");
        caller_command.env("RUSTC_WRAPPER", "caller-wrapper");
        caller_execution.apply(
            &mut caller_command,
            &CommandSpec {
                executable: "cargo".into(),
                args: vec!["test".into()],
                env: BTreeMap::new(),
            },
        );
        assert!(
            caller_command.get_envs().any(|(key, value)| {
                key == "RUSTC_WRAPPER" && value == Some(std::ffi::OsStr::new("caller-wrapper"))
            })
        );
    }

    #[test]
    fn test_execution_drop_cleans_target_and_cleanup_rejects_unexpected_parent() {
        let root = tempdir().expect("target root");
        let parent = root.path().join("rs-infra-ci");
        std::fs::create_dir(&parent).expect("target parent");
        let target = parent.join("run-drop-test");
        std::fs::create_dir(&target).expect("run target");
        drop(Execution {
            compiler_cache: false,
            target_parent: parent.clone(),
            target_directory: target.clone(),
            cleaned: false,
        });
        assert!(!target.exists());

        let nested_parent = parent.join("nested");
        std::fs::create_dir(&nested_parent).expect("nested parent");
        let unexpected = nested_parent.join("run-unexpected");
        std::fs::create_dir(&unexpected).expect("unexpected target");
        let mut execution = Execution {
            compiler_cache: false,
            target_parent: parent,
            target_directory: unexpected.clone(),
            cleaned: false,
        };
        assert!(execution.cleanup().is_err());
        assert!(unexpected.exists());
        std::fs::remove_dir_all(unexpected).expect("remove fixture target");
    }

    #[test]
    fn test_execution_cleanup_reports_removal_failure() {
        let root = tempdir().expect("target root");
        let parent = root.path().join("rs-infra-ci");
        std::fs::create_dir(&parent).expect("target parent");
        let target = parent.join("run-removal-failure");
        std::fs::write(&target, "not a directory").expect("target fixture");
        let mut execution = Execution {
            compiler_cache: false,
            target_parent: parent,
            target_directory: target.clone(),
            cleaned: false,
        };

        assert!(execution.cleanup().is_err());
        assert!(target.exists());
    }

    #[test]
    fn test_cargo_wrapper_configured_detects_project_configuration() {
        let project = tempdir().expect("project directory");
        let config = project.path().join(".cargo");
        std::fs::create_dir(&config).expect("Cargo configuration directory");
        std::fs::write(config.join("config.toml"), "[build]\nrustc-wrapper = \"sccache\"\n")
            .expect("Cargo wrapper configuration");
        assert!(cargo_wrapper_configuration_present(project.path(), None, false));
    }

    #[test]
    fn test_cargo_wrapper_configured_detects_include_and_environment_settings() {
        for contents in [
            "include = \"wrapper.toml\"\n",
            "[env]\nRUSTC_WORKSPACE_WRAPPER = \"sccache\"\n",
            "[build]\nrustc-workspace-wrapper = \"sccache\"\n",
            "this is invalid TOML\n",
        ] {
            let project = tempdir().expect("project directory");
            let config = project.path().join(".cargo");
            std::fs::create_dir(&config).expect("Cargo configuration directory");
            std::fs::write(config.join("config.toml"), contents).expect("Cargo configuration");

            assert!(
                cargo_wrapper_configuration_present(project.path(), None, false),
                "configuration: {contents}"
            );
        }
    }

    #[test]
    fn test_cargo_wrapper_configured_detects_unreadable_configuration() {
        let project = tempdir().expect("project directory");
        let config = project.path().join(".cargo");
        std::fs::create_dir(&config).expect("Cargo configuration directory");
        std::fs::create_dir(config.join("config.toml")).expect("invalid configuration file shape");

        assert!(cargo_wrapper_configuration_present(project.path(), None, false));
    }

    #[test]
    fn test_cargo_wrapper_configured_detects_environment_wrapper() {
        let project = tempdir().expect("project directory");
        assert!(cargo_wrapper_configuration_present(project.path(), None, true));
        assert!(cargo_wrapper_configured(project.path()));
    }
}
