// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

//! Cargo compatibility matrices with shared artifacts and restored lockfiles.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::thread;

use anyhow::Context;
use anyhow::Result;
use anyhow::bail;
use serde_json::Value;
use serde_json::from_slice;
use serde_json::json;

use crate::CommandSpec;
use crate::Task;
use crate::execution::Execution;
use crate::execution::borrowed_cargo_target_dir;
use crate::execution::cargo_target_directory;
use crate::execution::reuse_cargo_target_dir;
use crate::local;
use crate::local_config::LocalConfig;

/// Reads and validates the complete matrix before any command can mutate the
/// project.
///
/// # Parameters
///
/// * `project` - Project directory.
/// * `config` - Local matrix configuration.
fn checks(project: &Path, config: &LocalConfig) -> Result<Vec<Value>> {
    let path = project.join(&config.matrix);
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    let document: Value = from_slice(&std::fs::read(&path)?)
        .with_context(|| format!("invalid matrix {}", path.display()))?;
    validate_fields(&document, &["version", "checks"])?;
    if document["version"] != 1 {
        bail!("matrix version must be 1");
    }
    let checks = document["checks"]
        .as_array()
        .context("matrix checks must be an array")?;
    if checks.is_empty() {
        return Ok(Vec::new());
    }
    let mut names = BTreeSet::new();
    for check in checks {
        validate_fields(
            check,
            &[
                "name",
                "commands",
                "features",
                "packages",
                "defaultFeatures",
                "allFeatures",
                "parallel",
                "dependency",
                "manifestPath",
                "testTargets",
                "binTargets",
                "benchTargets",
                "lib",
                "release",
                "os",
                "workspace",
            ],
        )?;
        let name = check["name"]
            .as_str()
            .context("matrix check name must be a string")?;
        if !identifier(name, true) || !names.insert(name) {
            bail!("invalid or duplicate matrix check name: {name}");
        }
        let commands = strings(check, "commands")?;
        if commands.is_empty()
            || commands.iter().any(|command| {
                !matches!(
                    command.as_str(),
                    "check" | "build" | "test" | "doc" | "doc-test" | "clippy"
                )
            })
        {
            bail!("invalid matrix commands for {name}");
        }
        let features = strings(check, "features")?;
        if features.iter().any(|feature| {
            feature.is_empty()
                || !feature
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_+./-".contains(&byte))
        }) {
            bail!("invalid matrix features for {name}");
        }
        let packages = strings(check, "packages")?;
        if (check.get("packages").is_some() && packages.is_empty())
            || packages.iter().any(|package| !identifier(package, false))
            || packages.iter().collect::<BTreeSet<_>>().len() != packages.len()
        {
            bail!("invalid matrix packages for {name}");
        }
        let defaults = boolean(check, "defaultFeatures", true)?;
        if boolean(check, "allFeatures", false)? && (!defaults || !features.is_empty()) {
            bail!("allFeatures conflicts with feature selection for {name}");
        }
        boolean(check, "parallel", true)?;
        boolean(check, "lib", false)?;
        boolean(check, "release", false)?;
        boolean(
            check,
            "workspace",
            packages.is_empty() && check.get("manifestPath").is_none(),
        )?;
        if !packages.is_empty() && boolean(check, "workspace", false)? {
            bail!("workspace conflicts with packages for {name}");
        }
        for key in ["testTargets", "binTargets", "benchTargets"] {
            let targets = strings(check, key)?;
            if (check.get(key).is_some() && targets.is_empty())
                || targets.iter().any(|target| !identifier(target, true))
                || targets.iter().collect::<BTreeSet<_>>().len() != targets.len()
            {
                bail!("invalid matrix {key} for {name}");
            }
        }
        let os = strings(check, "os")?;
        if check.get("os").is_some()
            && (os.is_empty()
                || os
                    .iter()
                    .any(|selector| !matches!(selector.as_str(), "linux" | "macos" | "windows"))
                || os.iter().collect::<BTreeSet<_>>().len() != os.len())
        {
            bail!("invalid matrix os for {name}");
        }
        if let Some(manifest_path) = check.get("manifestPath") {
            resolve_manifest(
                project,
                manifest_path
                    .as_str()
                    .context("manifestPath must be a string")?,
            )?;
        }
        if let Some(dependency) = check.get("dependency") {
            if check.get("manifestPath").is_some() || !packages.is_empty() {
                bail!("matrix dependency checks must target the project root for {name}");
            }
            validate_fields(dependency, &["name", "resolution", "version"])
                .context("invalid matrix dependency")?;
            let name = dependency["name"]
                .as_str()
                .context("dependency name must be a string")?;
            if !identifier(name, false) {
                bail!("invalid dependency name");
            }
            match dependency["resolution"].as_str() {
                Some("latest") if dependency.get("version").is_none() => (),
                Some("precise")
                    if dependency["version"]
                        .as_str()
                        .is_some_and(|value| identifier(value, true) && !value.contains('/')) => {}
                _ => bail!("dependency resolution must be latest or precise with a version"),
            }
        }
    }
    Ok(checks.clone())
}

/// Returns whether a check is enabled on the requested local OS selector.
fn check_matches_os(check: &Value, os: &str) -> bool {
    check.get("os").is_none_or(|value| {
        value
            .as_array()
            .is_some_and(|selectors| selectors.iter().any(|selector| selector == os))
    })
}

/// Maps a frozen OS selector to its fixed GitHub Actions runner label.
fn github_runner(selector: &str) -> &'static str {
    match selector {
        "macos" => "macos-latest",
        "windows" => "windows-latest",
        _ => "ubuntu-latest",
    }
}

/// Returns the current host when it has a supported matrix selector.
fn local_os() -> Option<&'static str> {
    match std::env::consts::OS {
        "linux" => Some("linux"),
        "macos" => Some("macos"),
        "windows" => Some("windows"),
        _ => None,
    }
}

/// Selects checks eligible for the current local host.
fn local_checks(project: &Path, config: &LocalConfig) -> Result<Vec<Value>> {
    let os = local_os();
    Ok(checks(project, config)?
        .into_iter()
        .filter(|check| {
            check.get("os").is_none() || os.is_some_and(|os| check_matches_os(check, os))
        })
        .collect())
}

/// Rejects fields outside the versioned matrix contract.
fn validate_fields(value: &Value, allowed: &[&str]) -> Result<()> {
    let object = value
        .as_object()
        .context("matrix entries must be objects")?;
    if let Some(field) = object
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
    {
        bail!("unknown matrix field: {field}");
    }
    Ok(())
}

/// Resolves an explicit manifest while keeping it inside the project checkout.
fn resolve_manifest(project: &Path, manifest: &str) -> Result<PathBuf> {
    let relative = Path::new(manifest);
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        bail!("manifestPath must be a repository-relative path");
    }
    if relative.file_name().is_none_or(|name| name != "Cargo.toml") {
        bail!("manifestPath must name Cargo.toml");
    }
    let root = project
        .canonicalize()
        .context("invalid project directory")?;
    let manifest = project
        .join(relative)
        .canonicalize()
        .context("manifestPath must exist")?;
    if !manifest.starts_with(&root) || !manifest.is_file() {
        bail!("manifestPath must resolve to an existing Cargo.toml inside the project");
    }
    Ok(manifest)
}

/// Checks identifiers used as package names or matrix check names.
///
/// # Parameters
///
/// * `value` - Identifier to validate.
/// * `dots` - Whether to allow dots and plus signs.
fn identifier(value: &str, dots: bool) -> bool {
    value
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || b"_-".contains(&byte) || (dots && b".+".contains(&byte))
        })
}

/// Extracts a string array, rejecting null and non-string elements.
///
/// # Parameters
///
/// * `value` - JSON object containing the field.
/// * `key` - Name of the array field.
fn strings(value: &Value, key: &str) -> Result<Vec<String>> {
    match value.get(key) {
        None => Ok(Vec::new()),
        Some(value) => value
            .as_array()
            .with_context(|| format!("{key} must be an array"))?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .with_context(|| format!("{key} entries must be strings"))
            })
            .collect(),
    }
}

/// Reads a boolean option without confusing explicit false with absence.
///
/// # Parameters
///
/// * `value` - JSON object containing the field.
/// * `key` - Name of the Boolean field.
/// * `default` - Value used if the field is absent.
fn boolean(value: &Value, key: &str, default: bool) -> Result<bool> {
    value
        .get(key)
        .map(|value| {
            value
                .as_bool()
                .with_context(|| format!("{key} must be boolean"))
        })
        .unwrap_or(Ok(default))
}

/// Reads the complete effective CI task set to determine whether the full
/// Clippy task covers matrix Clippy. Propagates configuration and task errors.
///
/// # Parameters
///
/// * `project` - Project directory containing CI configuration.
fn full_clippy_enabled(project: &Path) -> Result<bool> {
    let config = crate::load_config(project)?;
    Ok(config.select(&[])?.contains(&Task::Clippy))
}

/// Produces the Cargo commands for one validated check, including dependency
/// preparation.
///
/// # Parameters
///
/// * `project` - Project directory for Cargo.
/// * `config` - Local CI configuration.
/// * `check` - Validated JSON matrix entry.
fn commands(
    project: &Path,
    config: &LocalConfig,
    check: &Value,
    target: &Path,
) -> Result<Vec<CommandSpec>> {
    let skip_clippy = full_clippy_enabled(project)?;
    let mut result = Vec::new();
    if let Some(dependency) = check.get("dependency") {
        let mut args = vec![
            "update".into(),
            "--package".into(),
            dependency["name"]
                .as_str()
                .context("dependency name")?
                .into(),
        ];
        if dependency["resolution"] == "precise" {
            args.extend([
                "--precise".into(),
                dependency["version"]
                    .as_str()
                    .context("dependency version")?
                    .into(),
            ]);
        }
        result.push(local::cargo(config, args));
        result.push(local::cargo(
            config,
            vec![
                "metadata".into(),
                "--locked".into(),
                "--format-version".into(),
                "1".into(),
            ],
        ));
    }
    let mut selection = Vec::new();
    if let Some(manifest) = check.get("manifestPath").and_then(Value::as_str) {
        selection.extend([
            "--manifest-path".into(),
            resolve_manifest(project, manifest)?
                .to_string_lossy()
                .into_owned(),
        ]);
    }
    let packages = strings(check, "packages")?;
    let default_workspace = packages.is_empty() && check.get("manifestPath").is_none();
    if packages.is_empty() && boolean(check, "workspace", default_workspace)? {
        selection.push("--workspace".into());
    }
    for package in packages {
        selection.extend(["--package".into(), package]);
    }
    if boolean(check, "allFeatures", false)? {
        selection.push("--all-features".into());
    } else {
        if !boolean(check, "defaultFeatures", true)? {
            selection.push("--no-default-features".into());
        }
        let features = strings(check, "features")?;
        if !features.is_empty() {
            selection.extend(["--features".into(), features.join(",")]);
        }
    }
    if check.get("dependency").is_some() {
        selection.push("--locked".into());
    }
    for (key, flag) in [
        ("testTargets", "--test"),
        ("binTargets", "--bin"),
        ("benchTargets", "--bench"),
    ] {
        for target in strings(check, key)? {
            selection.extend([flag.into(), target]);
        }
    }
    if boolean(check, "lib", false)? {
        selection.push("--lib".into());
    }
    if boolean(check, "release", false)? {
        selection.push("--release".into());
    }
    for command in strings(check, "commands")? {
        if command == "clippy" && skip_clippy {
            continue;
        }
        let mut args = match command.as_str() {
            "doc" => vec!["doc".into(), "--no-deps".into()],
            "doc-test" => vec!["test".into(), "--doc".into()],
            "clippy" => vec!["clippy".into(), "--all-targets".into()],
            _ => vec![command.clone()],
        };
        args.extend(selection.clone());
        if command == "clippy" {
            args.extend(["--".into(), "-D".into(), "warnings".into()]);
        }
        let mut spec = local::cargo(config, args);
        if command == "doc" {
            spec.env.insert("RUSTDOCFLAGS".into(), "-D warnings".into());
        }
        result.push(spec);
    }
    for command in &mut result {
        command.env.insert(
            "CARGO_TARGET_DIR".into(),
            target.to_string_lossy().into_owned(),
        );
    }
    Ok(result)
}

/// Expands every validated matrix command for the public workflow plan.
///
/// # Parameters
///
/// * `project` - Project directory for the matrix.
/// * `config` - Local CI configuration.
pub(crate) fn plan(project: &Path, config: &LocalConfig) -> Result<Vec<CommandSpec>> {
    let target = if reuse_cargo_target_dir() {
        borrowed_cargo_target_dir()?
    } else {
        cargo_target_directory(project)?.join("infra-feature-matrix")
    };
    local_checks(project, config)?
        .iter()
        .map(|check| commands(project, config, check, &target))
        .collect::<Result<Vec<_>>>()
        .map(|groups| groups.into_iter().flatten().collect())
}

/// Builds a GitHub Actions matrix from the fully validated project checks.
///
/// The output contains only checked names and whether a job needs Clippy.
/// An empty configuration produces an empty `include` list. More than 256
/// entries are rejected because GitHub Actions cannot schedule them.
///
/// # Parameters
///
/// * `project` - Project directory for the matrix.
/// * `config` - Local CI configuration.
pub(crate) fn github_plan(project: &Path, config: &LocalConfig) -> Result<Value> {
    let checks = checks(project, config)?;
    let skip_clippy = full_clippy_enabled(project)?;
    let include: Vec<Value> = checks
        .iter()
        .flat_map(|check| {
            let selectors = check
                .get("os")
                .and_then(Value::as_array)
                .map(|selectors| {
                    selectors
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .filter(|selectors| !selectors.is_empty())
                .unwrap_or_else(|| vec!["linux".to_owned()]);
            let explicit_os = check.get("os").is_some();
            selectors.into_iter().map(move |selector| {
                let needs_clippy = !skip_clippy
                    && check["commands"]
                        .as_array()
                        .is_some_and(|commands| commands.iter().any(|command| command == "clippy"));
                let mut row = json!({
                    "name": check["name"],
                    "needs_clippy": needs_clippy
                });
                if explicit_os {
                    row["os"] = json!(github_runner(&selector));
                }
                row
            })
        })
        .collect();
    if include.len() > 256 {
        bail!(
            "feature matrix has {} checks; GitHub Actions supports at most 256",
            include.len()
        );
    }
    Ok(json!({"include": include}))
}

/// Runs matrix checks sequentially, restoring the entry lockfile even on
/// command failure. Dependency metadata must resolve exactly one matching
/// version before tests start.
///
/// # Parameters
///
/// * `project` - Project directory for Cargo.
/// * `config` - Local CI configuration.
/// * `execution` - Compiler cache settings for this CI invocation.
pub(crate) fn run(project: &Path, config: &LocalConfig, execution: &Execution) -> Result<()> {
    run_selected(project, config, None, execution)
}

/// Executes all checks or one selected check with the same lockfile handling.
///
/// # Parameters
///
/// * `project` - Project directory for Cargo.
/// * `config` - Local CI configuration.
/// * `name` - Optional name of a single check.
/// * `execution` - Compiler cache settings for this CI invocation.
fn run_selected(
    project: &Path,
    config: &LocalConfig,
    name: Option<&str>,
    execution: &Execution,
) -> Result<()> {
    let mut checks = local_checks(project, config)?;
    if let Some(name) = name {
        let check = checks
            .into_iter()
            .find(|check| check["name"] == name)
            .with_context(|| format!("unknown matrix check: {name}"))?;
        checks = vec![check];
    }
    let target = if reuse_cargo_target_dir() {
        execution.target_directory().to_path_buf()
    } else {
        execution.target_directory().join("infra-feature-matrix")
    };
    std::fs::create_dir_all(&target)
        .with_context(|| format!("failed to create matrix target {}", target.display()))?;
    let lock = project.join("Cargo.lock");
    let slots = if lock.is_file() {
        config.matrix_jobs.min(checks.len())
    } else {
        1
    };
    if slots > 1 {
        println!("feature-matrix: using up to {slots} local slots");
    }
    for batch in checks.chunk_by(|left, right| !serial_check(left) && !serial_check(right)) {
        let workers = slots.min(batch.len());
        if workers > 1 {
            run_parallel(project, config, batch, &target, execution, workers)?;
        } else {
            for check in batch {
                run_check(project, config, check, &target, execution, None)?;
            }
        }
    }
    Ok(())
}

/// Identifies checks that need exclusive access to the working tree.
///
/// # Parameters
///
/// - `check`: Validated matrix entry.
///
/// # Returns
///
/// Whether the entry requires exclusive execution.
fn serial_check(check: &Value) -> bool {
    check.get("dependency").is_some() || check["parallel"] == false
}

/// Runs a contiguous group of read-only checks with reusable target slots.
///
/// # Parameters
///
/// - `project`: Checkout under test.
/// - `config`: Validated project CI options.
/// - `batch`: Contiguous entries eligible for parallel execution.
/// - `target`: Parent directory for slot targets.
/// - `execution`: Child process execution settings.
/// - `workers`: Number of available slots.
///
/// # Errors
///
/// Returns an error after joining all workers if any slot fails.
fn run_parallel(
    project: &Path,
    config: &LocalConfig,
    batch: &[Value],
    target: &Path,
    execution: &Execution,
    workers: usize,
) -> Result<()> {
    let jobs = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let jobs = (jobs / workers).max(1).to_string();
    let jobs = jobs.as_str();
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|slot| {
                scope.spawn(move || {
                    let target = target.join(format!("slot-{}", slot + 1));
                    for check in batch.iter().skip(slot).step_by(workers) {
                        run_check(project, config, check, &target, execution, Some(jobs))?;
                    }
                    Ok(())
                })
            })
            .collect();
        let mut result = Ok(());
        for handle in handles {
            let slot_result = handle
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("matrix worker panicked")));
            result = result.and(slot_result);
        }
        result
    })
}

/// Executes one check and restores the lockfile after dependency scenarios.
///
/// # Parameters
///
/// - `project`: Checkout under test.
/// - `config`: Validated project CI options.
/// - `check`: Matrix entry to run.
/// - `target`: Target directory for its commands.
/// - `execution`: Child process execution settings.
/// - `jobs`: Per-command budget when running in a parallel slot.
///
/// # Errors
///
/// Returns a command, dependency resolution, or lockfile restoration error.
fn run_check(
    project: &Path,
    config: &LocalConfig,
    check: &Value,
    target: &Path,
    execution: &Execution,
    jobs: Option<&str>,
) -> Result<()> {
    let lock = project.join("Cargo.lock");
    let dependency = check.get("dependency");
    let baseline = if dependency.is_some() {
        match std::fs::read(&lock) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };
    let result = (|| {
        let name = check["name"].as_str().context("matrix check name")?;
        if jobs.is_some() {
            std::fs::create_dir_all(target).context("create matrix slot target")?;
            println!("feature-matrix: {name} on {}", target.display());
        }
        for mut command in commands(project, config, check, target)? {
            if let Some(jobs) = jobs {
                let separator = command
                    .args
                    .iter()
                    .position(|argument| argument == "--")
                    .unwrap_or(command.args.len());
                command.args.insert(separator, "--locked".into());
                command.env.insert(
                    "CARGO_BUILD_BUILD_DIR".into(),
                    target.to_string_lossy().into_owned(),
                );
                if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
                    command.env.insert("CARGO_BUILD_JOBS".into(), jobs.into());
                }
                if std::env::var_os("RUST_TEST_THREADS").is_none() {
                    command.env.insert("RUST_TEST_THREADS".into(), jobs.into());
                }
            }
            if let Some(dependency) = dependency
                && command
                    .args
                    .iter()
                    .find(|arg| !arg.starts_with('+'))
                    .is_some_and(|arg| arg == "metadata")
            {
                let output = local::process(project, &command, execution)?
                    .output()
                    .context("matrix dependency metadata")?;
                if !output.status.success() {
                    bail!(
                        "matrix metadata failed: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
                let metadata: Value = from_slice(&output.stdout)?;
                let versions: BTreeSet<_> = metadata["packages"]
                    .as_array()
                    .context("metadata packages")?
                    .iter()
                    .filter(|package| package["name"] == dependency["name"])
                    .filter_map(|package| package["version"].as_str())
                    .collect();
                if versions.len() != 1
                    || (dependency["resolution"] == "precise"
                        && !versions.contains(
                            dependency["version"]
                                .as_str()
                                .context("dependency version")?,
                        ))
                {
                    bail!("matrix dependency resolved an unexpected version: {versions:?}");
                }
            } else {
                local::execute(project, &command, execution)?;
            }
        }
        Ok(())
    })()
    .with_context(|| format!("matrix check {}", check["name"]));
    if dependency.is_some() {
        let restored = match &baseline {
            Some(bytes) => std::fs::write(&lock, bytes),
            None => match std::fs::remove_file(&lock) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => result,
            },
        };
        restored.with_context(|| {
            format!(
                "failed to restore {}; matrix result: {result:?}",
                lock.display()
            )
        })?;
    }
    result
}

/// Plans the project's validated feature checks as a GitHub Actions matrix.
///
/// Missing or empty matrix files yield an empty `include` list. Invalid
/// configuration, an invalid project directory, or more than 256 checks fail.
///
/// # Parameters
///
/// * `project` - Project directory containing the matrix configuration.
pub fn plan_github_matrix(project: &Path) -> Result<Value> {
    let project = project
        .canonicalize()
        .context("invalid project directory")?;
    let config = LocalConfig::load(&project)?;
    github_plan(&project, &config)
}

/// Runs one validated feature check in the project directory.
///
/// The selected check may run Cargo and temporarily modify Cargo.lock for a
/// dependency scenario. The lockfile is restored on normal success or error.
/// Invalid configuration, an unknown name, or a failed command return errors.
///
/// # Parameters
///
/// * `project` - Project directory where Cargo runs.
/// * `name` - Name of the check to run.
pub fn run_matrix_check(project: &Path, name: &str) -> Result<()> {
    let project = project
        .canonicalize()
        .context("invalid project directory")?;
    let config = LocalConfig::load(&project)?;
    let mut execution = Execution::new(&project)?;
    let start = std::time::Instant::now();
    let result = run_selected(&project, &config, Some(name), &execution);
    local::report_duration(name, start, &result);
    let cleanup = execution.cleanup();
    execution.report();
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Err(error), Err(cleanup_error)) => Err(error.context(format!(
            "Cargo target cleanup also failed: {cleanup_error:#}"
        ))),
    }
}

#[cfg(test)]
mod public_entrypoint_tests {
    use std::fs;

    use tempfile::tempdir;

    use super::plan_github_matrix;
    use super::run_matrix_check;

    fn matrix_project() -> tempfile::TempDir {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tools directory");
        fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("tool defaults");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"matrix-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("library source");
        project
    }

    #[test]
    fn test_matrix_plan_accepts_constrained_explicit_manifest_and_cargo_targets() {
        let project = matrix_project();
        let manifest = project
            .path()
            .join("tests/fixtures/inventory_consumer/Cargo.toml");
        fs::create_dir_all(manifest.parent().expect("fixture directory"))
            .expect("fixture directory");
        fs::write(
            &manifest,
            "[package]\nname = \"inventory-consumer\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("fixture manifest");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"inventory-consumer","commands":["test"],"manifestPath":"tests/fixtures/inventory_consumer/Cargo.toml","testTargets":["inventory"],"defaultFeatures":false,"workspace":false,"release":true,"lib":true}] }"#,
        )
        .expect("matrix");

        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");
        let commands = super::plan(project.path(), &config).expect("matrix plan");
        assert_eq!(commands.len(), 1);
        assert!(commands[0].args.windows(2).any(|pair| pair
            == [
                "--manifest-path",
                manifest.canonicalize().unwrap().to_str().unwrap()
            ]));
        for flag in [
            "--test",
            "inventory",
            "--no-default-features",
            "--release",
            "--lib",
        ] {
            assert!(
                commands[0].args.iter().any(|arg| arg == flag),
                "missing {flag}"
            );
        }
        assert!(!commands[0].args.iter().any(|arg| arg == "--workspace"));
    }

    #[test]
    fn test_manifest_path_defaults_to_package_selection_without_workspace() {
        let project = matrix_project();
        let manifest = project.path().join("tests/fixture/Cargo.toml");
        fs::create_dir_all(manifest.parent().expect("fixture directory"))
            .expect("fixture directory");
        fs::write(
            &manifest,
            "[package]\nname = \"matrix-fixture-child\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("fixture manifest");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"fixture","commands":["check"],"manifestPath":"tests/fixture/Cargo.toml"}]}"#,
        )
        .expect("matrix");
        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");

        let commands = super::plan(project.path(), &config).expect("matrix plan");

        assert_eq!(commands.len(), 1);
        assert!(commands[0].args.windows(2).any(|arguments| {
            arguments
                == [
                    "--manifest-path",
                    manifest.canonicalize().unwrap().to_str().unwrap(),
                ]
        }));
        assert!(
            !commands[0]
                .args
                .iter()
                .any(|argument| argument == "--workspace")
        );
    }

    #[test]
    fn test_manifest_path_workspace_true_selects_workspace() {
        let project = matrix_project();
        let manifest = project.path().join("tests/fixture/Cargo.toml");
        fs::create_dir_all(manifest.parent().expect("fixture directory"))
            .expect("fixture directory");
        fs::write(&manifest, "[workspace]\nmembers = []\nresolver = \"3\"\n")
            .expect("fixture manifest");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"fixture-workspace","commands":["check"],"manifestPath":"tests/fixture/Cargo.toml","workspace":true}]}"#,
        )
        .expect("matrix");
        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");

        let commands = super::plan(project.path(), &config).expect("matrix plan");

        assert_eq!(commands.len(), 1);
        assert!(
            commands[0]
                .args
                .iter()
                .any(|argument| argument == "--workspace")
        );
    }

    #[test]
    fn test_matrix_plan_rejects_unknown_fields_unsafe_commands_and_manifest_paths() {
        let project = matrix_project();
        for row in [
            r#"{"name":"bad","commands":["bash"]}"#,
            r#"{"name":"bad","commands":["test"],"script":".infra/a.sh"}"#,
            r#"{"name":"bad","commands":["test"],"manifestPath":"../other/Cargo.toml"}"#,
            r#"{"name":"bad","commands":["test"],"manifestPath":"missing/Cargo.toml"}"#,
        ] {
            fs::write(
                project.path().join(".infra/ci/cargo-matrix.json"),
                format!("{{\"version\":1,\"checks\":[{row}]}}"),
            )
            .expect("matrix");
            assert!(
                plan_github_matrix(project.path()).is_err(),
                "row should be rejected: {row}"
            );
        }
    }

    #[test]
    fn test_root_dependency_plan_updates_root_and_runs_locked_command() {
        let project = matrix_project();
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"redis-latest","commands":["check"],"dependency":{"name":"rs-event-bus-redis","resolution":"latest"}}]}"#,
        )
        .expect("matrix");
        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");

        let commands = super::plan(project.path(), &config).expect("root dependency plan");

        assert_eq!(commands.len(), 3);
        assert!(
            commands[0]
                .args
                .windows(3)
                .any(|arguments| { arguments == ["update", "--package", "rs-event-bus-redis"] })
        );
        assert!(
            commands[1]
                .args
                .iter()
                .any(|argument| argument == "metadata")
        );
        assert!(
            commands[1]
                .args
                .iter()
                .any(|argument| argument == "--locked")
        );
        assert!(
            commands[2]
                .args
                .windows(2)
                .any(|arguments| arguments == ["check", "--workspace"])
        );
        assert!(
            commands[2]
                .args
                .iter()
                .any(|argument| argument == "--locked")
        );
        assert!(
            commands[2]
                .args
                .iter()
                .any(|argument| argument == "--workspace")
        );
    }

    #[test]
    fn test_dependency_matrix_rejects_fixture_targets_during_validation() {
        let project = matrix_project();
        let manifest = project.path().join("tests/fixture/Cargo.toml");
        fs::create_dir_all(manifest.parent().expect("fixture directory"))
            .expect("fixture directory");
        fs::write(
            &manifest,
            "[package]\nname = \"matrix-fixture-child\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("fixture manifest");
        for target in [
            r#""manifestPath":"tests/fixture/Cargo.toml""#,
            r#""packages":["matrix-fixture"]"#,
        ] {
            fs::write(
                project.path().join(".infra/ci/cargo-matrix.json"),
                format!(
                    r#"{{"version":1,"checks":[{{"name":"bad","commands":["check"],"dependency":{{"name":"fixture-dep","resolution":"latest"}},{target}}}]}}"#
                ),
            )
            .expect("matrix");
            let config = crate::local_config::LocalConfig::load(project.path()).expect("config");
            let error = super::checks(project.path(), &config)
                .expect_err("fixture dependency must fail before commands are planned");
            assert!(
                format!("{error:#}").contains("must target the project root"),
                "unexpected validation error: {error:#}"
            );
        }
    }

    #[test]
    fn test_matrix_rejects_non_boolean_feature_switch() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"minimal","commands":["check"],"allFeatures":"yes"}]}"#,
        )
        .expect("matrix");

        let result = plan_github_matrix(project.path());
        assert!(result.is_err());
        assert!(
            format!("{:#}", result.expect_err("non-boolean switch is invalid"))
                .contains("allFeatures must be boolean")
        );
    }

    #[test]
    fn test_matrix_rejects_non_string_command_entry() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"minimal","commands":["check",7]}]}"#,
        )
        .expect("matrix");

        let result = plan_github_matrix(project.path());
        assert!(result.is_err());
        assert!(
            format!("{:#}", result.expect_err("non-string command is invalid"))
                .contains("commands entries must be strings")
        );
    }

    #[test]
    fn test_matrix_run_reports_target_creation_failure() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"matrix-target-failure\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");
        let mut execution = crate::execution::Execution::new(project.path()).expect("execution");
        let blocked = execution.target_directory().join("infra-feature-matrix");
        fs::write(&blocked, "not a directory").expect("block matrix target path");

        let result = super::run(project.path(), &config, &execution);
        assert!(result.is_err());
        assert!(
            format!("{:#}", result.expect_err("blocked target fails"))
                .contains("failed to create matrix target")
        );
        execution.cleanup().expect("execution cleanup");
    }

    #[test]
    fn test_public_matrix_plan_returns_empty_include_for_missing_matrix() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        let plan = plan_github_matrix(project.path()).expect("empty matrix plan");
        assert_eq!(plan, serde_json::json!({"include": []}));
    }

    #[test]
    fn test_public_matrix_plan_maps_configured_check_to_include_entry() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"minimal","commands":["check","clippy"]}]}"#,
        )
        .expect("matrix");
        let plan = plan_github_matrix(project.path()).expect("configured matrix plan");
        assert_eq!(plan["include"][0]["name"], "minimal");
        assert_eq!(plan["include"][0]["needs_clippy"], false);
    }

    #[test]
    fn test_internal_matrix_plan_expands_non_empty_commands_and_skips_full_clippy() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join(".infra/ci/ci.toml"),
            "tasks = [\"clippy\"]\n",
        )
        .expect("CI task selection");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"matrix-plan-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"minimal","commands":["doc","doc-test","clippy"],"packages":["matrix-plan-fixture"],"features":["feature_a"],"defaultFeatures":false}]}"#,
        )
        .expect("matrix");
        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");
        let commands = super::plan(project.path(), &config).expect("matrix plan");
        assert_eq!(commands.len(), 2, "matrix Clippy is covered by full CI");
        assert_eq!(commands[0].args[1], "doc");
        assert!(commands[0].env.contains_key("RUSTDOCFLAGS"));
        assert_eq!(
            commands[1].args,
            [
                "+1.94.0",
                "test",
                "--doc",
                "--package",
                "matrix-plan-fixture",
                "--no-default-features",
                "--features",
                "feature_a"
            ]
        );
    }

    #[test]
    fn test_internal_matrix_plan_and_run_accept_empty_checks() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"matrix-empty\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");
        let mut execution = crate::execution::Execution::new(project.path()).expect("execution");
        assert!(
            super::plan(project.path(), &config)
                .expect("empty plan")
                .is_empty()
        );
        super::run(project.path(), &config, &execution).expect("empty run");
        execution.cleanup().expect("cleanup");
    }

    #[test]
    fn test_internal_matrix_run_executes_a_configured_check() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"matrix-check-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
        fs::write(
            project.path().join(".infra/ci/cargo-matrix.json"),
            r#"{"version":1,"checks":[{"name":"minimal","commands":["check"]}]}"#,
        )
        .expect("matrix");
        let config = crate::local_config::LocalConfig::load(project.path()).expect("config");
        let mut execution = crate::execution::Execution::new(project.path()).expect("execution");
        super::run(project.path(), &config, &execution).expect("matrix check");
        execution.cleanup().expect("cleanup");
    }

    #[test]
    fn test_public_matrix_run_reports_unknown_check() {
        let project = tempdir().expect("project");
        fs::create_dir_all(project.path().join(".infra/tools")).expect("tool defaults directory");
        fs::write(
            project.path().join(".infra/tools/defaults.toml"),
            "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
        )
        .expect("shared tool defaults");
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"matrix-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .expect("manifest");
        fs::create_dir(project.path().join("src")).expect("source directory");
        fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
        let result = run_matrix_check(project.path(), "missing");
        assert!(result.is_err());
        assert!(format!("{:#}", result.expect_err("unknown check fails")).contains("unknown"));
    }
}

#[cfg(all(test, unix))]
mod dependency_coverage_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use tempfile::tempdir;

    #[test]
    fn test_dependency_matrix_validates_metadata_in_isolated_process() {
        const CHILD: &str = "RS_INFRA_TEST_MATRIX_DEPENDENCY_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let project = tempdir().expect("project");
            fs::create_dir_all(project.path().join(".infra/tools")).expect("tools directory");
            fs::create_dir_all(project.path().join(".infra/ci")).expect("CI directory");
            fs::write(
                project.path().join(".infra/tools/defaults.toml"),
                "build_toolchain = \"1.94.0\"\nclippy_toolchain = \"nightly-2026-06-05\"\nnightly_toolchain = \"nightly-2026-06-05\"\nfuzz_version = \"0.13.2\"\n",
            )
            .expect("shared defaults");
            fs::write(
                project.path().join("Cargo.toml"),
                "[package]\nname = \"matrix-dependency-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            )
            .expect("manifest");
            fs::create_dir(project.path().join("src")).expect("source directory");
            fs::write(project.path().join("src/lib.rs"), "//! Fixture.\n").expect("source");
            fs::write(
                project.path().join(".infra/ci/cargo-matrix.json"),
                r#"{"version":1,"checks":[{"name":"dependency","commands":["check"],"dependency":{"name":"fixture-dep","resolution":"precise","version":"1.2.3"}}]}"#,
            )
            .expect("matrix");
            let config = crate::local_config::LocalConfig::load(project.path()).expect("config");
            let mut execution =
                crate::execution::Execution::new(project.path()).expect("execution");
            super::run(project.path(), &config, &execution).expect("dependency matrix");
            assert!(
                !project.path().join("Cargo.lock").exists(),
                "new lockfile is restored"
            );
            execution.cleanup().expect("cleanup");
            return;
        }

        let sandbox = tempdir().expect("fake Cargo sandbox");
        let bin = sandbox.path().join("bin");
        let target = sandbox.path().join("cargo-target");
        fs::create_dir_all(&bin).expect("fake Cargo bin");
        fs::create_dir(&target).expect("fake Cargo target");
        let cargo = bin.join("cargo");
        fs::write(
            &cargo,
            r#"#!/bin/sh
while [ "$#" -gt 0 ]; do case "$1" in +*) shift ;; *) break ;; esac; done
case " $* " in
  *" --no-deps "*) printf '{"target_directory":"%s"}' "$MATRIX_FAKE_TARGET" ;;
  *" metadata "*) printf '%s' '{"packages":[{"name":"fixture-dep","version":"1.2.3"}]}' ;;
  *) exit 0 ;;
esac
"#,
        )
        .expect("fake Cargo script");
        let mut permissions = fs::metadata(&cargo)
            .expect("fake Cargo metadata")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&cargo, permissions).expect("make fake Cargo executable");
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "matrix::dependency_coverage_tests::test_dependency_matrix_validates_metadata_in_isolated_process",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("PATH", path)
            .env("MATRIX_FAKE_TARGET", &target)
            .env("RS_INFRA_SCCACHE", "0")
            .output()
            .expect("dependency-matrix child");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
