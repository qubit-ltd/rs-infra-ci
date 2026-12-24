// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::process::Output;

use qubit_infra_ci::Config;
use qubit_infra_ci::Task;
use qubit_infra_ci::workflow;
use tempfile::TempDir;
use tempfile::tempdir;

const SHARED_DEFAULTS: &str = r#"
build_toolchain = "1.94.0"
clippy_toolchain = "nightly-2026-06-05"
nightly_toolchain = "nightly-2026-06-05"
fuzz_version = "0.13.2"
"#;

/// Creates executable process fixtures without changing the test process
/// environment.
fn fixture(config: &str) -> TempDir {
    let dir = tempdir().expect("fixture");
    fs::create_dir_all(dir.path().join(".infra/ci")).expect("configuration directory");
    fs::create_dir_all(dir.path().join(".infra/tools")).expect("tools configuration directory");
    fs::write(dir.path().join(".infra/ci/ci.toml"), config).expect("configuration");
    fs::write(dir.path().join(".infra/tools/defaults.toml"), SHARED_DEFAULTS).expect("shared defaults");
    script(
        &dir,
        "cargo",
        r#"#!/bin/sh
metadata_command=0
case "$1" in
  metadata) metadata_command=1 ;;
  +*) [ "$2" = metadata ] && metadata_command=1 ;;
esac
if [ "$metadata_command" = 1 ]; then
  case " $* " in
    *" --no-deps "*)
      target_directory=${CARGO_TARGET_DIR:-"$PWD/target"}
      case "$target_directory" in /*) ;; *) target_directory="$PWD/$target_directory" ;; esac
      printf '{"target_directory":"%s"}\n' "$target_directory"
      exit 0
      ;;
  esac
  echo '{"packages":[{"name":"dep","version":"1.2.3"}]}'
fi
printf '%s|%s|%s|%s\n' "$*" "$RUSTFLAGS" "$RUSTDOCFLAGS" "$CARGO_TARGET_DIR" >> "$PWD/raw-calls"
case "$1" in +*) shift;; esac
printf '%s|%s|%s|%s\n' "$*" "$RUSTFLAGS" "$RUSTDOCFLAGS" "$CARGO_TARGET_DIR" >> "$PWD/calls"
if [ "$1" = audit ] && [ -f audit-network ]; then
  case "$*" in *--no-fetch*) exit 0;; esac
  echo "couldn't fetch advisory database" >&2
  exit 1
fi
if [ "$1" = fuzz ] && [ "$2" = --version ]; then
  if [ -f fuzz-wrong-version ]; then echo 'cargo-fuzz 0.12.0'; else echo 'cargo-fuzz 0.13.2'; fi
  exit 0
fi
if [ "$1" = audit ] && [ -f audit-vulnerability ]; then exit 1; fi
if [ "$1" = update ]; then printf changed > Cargo.lock; fi
if [ -f fail ] && [ "$1" = test ]; then exit 9; fi
"#,
    );
    dir
}

/// Writes an executable fixture into its isolated project.
fn script(dir: &TempDir, name: &str, text: &str) {
    let path = dir.path().join(name);
    let staged = path.with_extension("fixture-tmp");
    fs::write(&staged, text).expect("script");
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).expect("permissions");
    fs::rename(staged, path).expect("publish script");
}

/// Runs the real CLI with fixture executables and captures its result.
fn run(dir: &TempDir, operation: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args(["--project", dir.path().to_str().expect("path"), operation])
        .env(
            "PATH",
            format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH")),
        )
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RS_INFRA_BIN_DIR")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("RUSTFLAGS", "original")
        .output()
        .expect("CLI")
}

/// Runs a matrix subcommand against the fixture with its fake Cargo executable.
fn run_matrix(dir: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args(["--project", dir.path().to_str().expect("UTF-8 path"), "matrix"])
        .args(args)
        .env(
            "PATH",
            format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH")),
        )
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RS_INFRA_BIN_DIR")
        .output()
        .expect("matrix CLI")
}

#[test]
fn test_platform_plan_and_check_forward_project_directory_and_cleanup_environment() {
    let dir = fixture("tasks = ['platform']\n");
    let project = dir.path().canonicalize().expect("canonical project");
    let bin = dir.path().join("controlled-bin");
    fs::create_dir(&bin).expect("controlled binary directory");
    script(
        &dir,
        "controlled-bin/rs-infra-platform",
        "#!/bin/sh\nprintf '%s\\n' \"$PWD\" \"$RS_INFRA_PLATFORM_CLEANUP\" \"$RUSTUP_TOOLCHAIN\" \"$@\" >> platform-call\n",
    );
    for operation in ["plan", "check"] {
        let output = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
            .env("RS_INFRA_CARGO_RUN", "0")
            .current_dir(dir.path().parent().expect("parent directory"))
            .args([
                "--project",
                dir.path()
                    .file_name()
                    .expect("relative project")
                    .to_str()
                    .expect("UTF-8 project"),
                operation,
            ])
            .env("RS_INFRA_BIN_DIR", &bin)
            .env("RS_INFRA_PLATFORM_CLEANUP", "0")
            .output()
            .expect("platform CLI");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        if operation == "plan" {
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert_eq!(stdout.matches("rs-infra-platform").count(), 1, "{stdout}");
            assert!(
                stdout.contains(&format!("--project {} check", project.display())),
                "{stdout}"
            );
            assert!(!dir.path().join("platform-call").exists());
        }
    }
    let call = fs::read_to_string(dir.path().join("platform-call")).expect("platform invocation");
    assert_eq!(call.lines().count(), 6, "exactly one platform invocation");
    assert_eq!(
        call.lines().collect::<Vec<_>>(),
        [
            project.to_str().expect("project"),
            "0",
            "1.94.0",
            "--project",
            project.to_str().expect("project"),
            "check"
        ]
    );
}

#[test]
fn test_platform_only_requires_explicit_configuration() {
    let dir = fixture("tasks = ['style']\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args([
            "--project",
            dir.path().to_str().expect("project"),
            "--only",
            "platform",
            "check",
        ])
        .output()
        .expect("platform selection CLI");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("task 'platform' is not enabled"));
}

#[test]
fn test_optional_workflow_tasks_preserve_enabled_gates_and_report_missing_ones() {
    let configured = fixture(
        "tasks = ['style', 'coverage-cfg-clippy', 'verify', 'feature-matrix', 'coverage', 'readme', 'strict-doc']\n[local]\ncoverage_cfg_clippy = true\n",
    );
    let configured_plan = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .args([
            "--project",
            configured.path().to_str().expect("project"),
            "--only-if-enabled=style,clippy,coverage-cfg-clippy",
            "plan",
        ])
        .output()
        .expect("optional configured-gates plan");
    assert!(
        configured_plan.status.success(),
        "{}",
        String::from_utf8_lossy(&configured_plan.stderr)
    );
    let configured_output = String::from_utf8_lossy(&configured_plan.stdout);
    assert!(configured_output.contains("optional tasks disabled by .infra/ci/ci.toml: clippy"));
    assert!(configured_output.contains("job: style"));
    assert!(configured_output.contains("job: coverage-cfg-clippy"));
    assert!(configured_output.contains("RUSTFLAGS"));

    let clippy_only = fixture("tasks = ['clippy']\n");
    let optional_plan = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .args([
            "--project",
            clippy_only.path().to_str().expect("project"),
            "--only-if-enabled=style,clippy,coverage-cfg-clippy",
            "plan",
        ])
        .output()
        .expect("clippy-only optional plan");
    assert!(
        optional_plan.status.success(),
        "{}",
        String::from_utf8_lossy(&optional_plan.stderr)
    );
    let optional_output = String::from_utf8_lossy(&optional_plan.stdout);
    assert!(optional_output.contains("optional tasks disabled by .infra/ci/ci.toml: style, coverage-cfg-clippy"));
    assert!(optional_output.contains("job: clippy"));

    let explicit_verify = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .args([
            "--project",
            clippy_only.path().to_str().expect("project"),
            "--only=verify",
            "plan",
        ])
        .output()
        .expect("strict verify selection");
    assert!(!explicit_verify.status.success());
    assert!(String::from_utf8_lossy(&explicit_verify.stderr).contains("task 'verify' is not enabled"));
}

#[test]
fn test_optional_task_selector_requires_a_task_value() {
    let dir = fixture("tasks = ['clippy']\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .args([
            "--project",
            dir.path().to_str().expect("project"),
            "--only-if-enabled",
            "plan",
        ])
        .output()
        .expect("bare optional selector");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid value"), "{stderr}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("plan succeeded"));
}

#[test]
fn test_platform_failure_stops_subsequent_ci_tasks() {
    let dir = fixture("tasks = ['platform', 'verify']\n");
    script(
        &dir,
        "rs-infra-platform",
        "#!/bin/sh\necho platform > platform-call\nexit 7\n",
    );
    script(&dir, "rs-infra-verify", "#!/bin/sh\ntouch verify-ran\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args(["--project", dir.path().to_str().expect("project"), "check"])
        .env("RS_INFRA_BIN_DIR", dir.path())
        .output()
        .expect("platform failure CLI");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("rs-infra-platform"));
    assert_eq!(
        fs::read_to_string(dir.path().join("platform-call")).expect("platform executed"),
        "platform\n"
    );
    assert!(!dir.path().join("verify-ran").exists());
}

#[test]
fn test_matrix_plan_writes_validated_github_matrix() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), r#"{"version":1,"checks":[{"name":"default","commands":["check"]},{"name":"lint","commands":["clippy","test"]}]}"#).expect("matrix");
    let output_path = dir.path().join("matrix-output.json");
    let output = run_matrix(&dir, &["plan", "--output", output_path.to_str().expect("UTF-8 path")]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.stdout.is_empty(),
        "machine-readable plan should not print a banner"
    );
    let matrix: serde_json::Value =
        serde_json::from_slice(&fs::read(output_path).expect("matrix output")).expect("valid JSON");
    assert_eq!(
        matrix,
        serde_json::json!({"include":[{"name":"default","needs_clippy":false},{"name":"lint","needs_clippy":true}]})
    );

    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[]}"#,
    )
    .expect("empty matrix");
    let empty = run_matrix(&dir, &["plan"]);
    assert!(empty.status.success(), "{}", String::from_utf8_lossy(&empty.stderr));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&empty.stdout).expect("empty JSON"),
        serde_json::json!({"include":[]})
    );

    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"same","commands":["check"]},{"name":"same","commands":["test"]}]}"#,
    )
    .expect("invalid matrix");
    let invalid = run_matrix(&dir, &["plan"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("duplicate matrix check name"));
}

#[test]
fn test_matrix_run_selects_one_check_and_restores_lock_on_failure() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(dir.path().join("Cargo.lock"), "baseline").expect("lock");
    fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), r#"{"version":1,"checks":[{"name":"plain","commands":["check"]},{"name":"dependency","commands":["test"],"dependency":{"name":"dep","resolution":"precise","version":"1.2.3"}}]}"#).expect("matrix");

    let plain = run_matrix(&dir, &["run", "--check", "plain"]);
    assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("check --workspace"));
    assert!(!calls.contains("update --package dep"));

    let unknown = run_matrix(&dir, &["run", "--check", "missing"]);
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown matrix check"));
    assert_eq!(fs::read_to_string(dir.path().join("calls")).expect("calls"), calls);

    fs::write(dir.path().join("fail"), "").expect("failure marker");
    let failed = run_matrix(&dir, &["run", "--check", "dependency"]);
    assert!(!failed.status.success());
    assert_eq!(
        fs::read_to_string(dir.path().join("Cargo.lock")).expect("restored lock"),
        "baseline"
    );
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("update --package dep --precise 1.2.3"));
    assert!(calls.contains("test --workspace --locked"));
}

#[test]
fn test_matrix_plan_rejects_more_than_github_job_limit() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    let checks: Vec<_> = (0..257)
        .map(|index| serde_json::json!({"name": format!("check-{index}"), "commands": ["check"]}))
        .collect();
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        serde_json::to_vec(&serde_json::json!({"version": 1, "checks": checks})).expect("matrix JSON"),
    )
    .expect("matrix");

    let output = run_matrix(&dir, &["plan"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("at most 256"));
}

#[test]
fn test_matrix_run_validates_all_checks_before_executing_selected_one() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"first","commands":["check"]},{"name":"broken","commands":["unknown"]}]}"#,
    )
    .expect("matrix");
    let output = run_matrix(&dir, &["run", "--check", "first"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid matrix commands"));
    assert!(!dir.path().join("calls").exists());
}

/// Verifies the opt-in coverage flag reaches only the coverage subprocess.
#[test]
fn test_coverage_threshold_override_reaches_coverage_collector() {
    let dir = fixture("tasks = ['coverage']\n");
    script(
        &dir,
        "rs-infra-coverage",
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> calls\nprintf '%s|%s|%s\\n' \"${CARGO_INCREMENTAL:-}\" \"${RUSTFLAGS:-}\" \"${CARGO_ENCODED_RUSTFLAGS:-}\" >> coverage-env\ncase \"$*\" in *--ignore-thresholds) exit 0;; *) exit 7;; esac\n",
    );
    let strict = run(&dir, "check");
    assert!(!strict.status.success(), "the default must enforce coverage thresholds");

    let ignored = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args([
            "--project",
            dir.path().to_str().expect("UTF-8 path"),
            "--ignore-coverage-thresholds",
            "check",
        ])
        .env(
            "PATH",
            format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH")),
        )
        .env_remove("RS_INFRA_BIN_DIR")
        .output()
        .expect("run CI with ignored coverage thresholds");
    assert!(ignored.status.success(), "{}", String::from_utf8_lossy(&ignored.stderr));
    let encoded = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args([
            "--project",
            dir.path().to_str().expect("UTF-8 path"),
            "--ignore-coverage-thresholds",
            "check",
        ])
        .env(
            "PATH",
            format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH")),
        )
        .env("CARGO_ENCODED_RUSTFLAGS", "--cfg inherited")
        .env_remove("RUSTFLAGS")
        .env_remove("RS_INFRA_BIN_DIR")
        .output()
        .expect("run CI with encoded Rust flags");
    assert!(encoded.status.success(), "{}", String::from_utf8_lossy(&encoded.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("coverage calls");
    assert!(calls.contains("collect --ignore-thresholds"));
    let coverage_env = fs::read_to_string(dir.path().join("coverage-env")).expect("coverage environment");
    assert!(
        coverage_env
            .lines()
            .next()
            .is_some_and(|line| line.starts_with("1|original -Clink-dead-code|")),
        "coverage must enable incremental compilation and preserve inherited Rust flags: {coverage_env}"
    );
    assert!(
        coverage_env
            .lines()
            .nth(2)
            .is_some_and(|line| line == "1||--cfg inherited\x1f-Clink-dead-code"),
        "coverage must append to CARGO_ENCODED_RUSTFLAGS: {coverage_env}"
    );
}

#[test]
fn test_clippy_and_coverage_cfg_are_strict_and_scoped() {
    let dir = fixture("tasks = ['clippy', 'coverage-cfg-clippy', 'audit']\n[local]\ncoverage_cfg_clippy = true\n");
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("✅ rs-infra-ci: check succeeded"));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("clippy --workspace --all-targets --all-features -- -D warnings|original|"));
    assert!(calls.contains("clippy --workspace --all-targets --all-features -- -D warnings|--cfg coverage|"));
    assert!(calls.contains("audit|original|"));
}

#[test]
fn test_local_matrix_uses_eight_slots_and_waits_before_exclusive_checks() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(dir.path().join("Cargo.lock"), "baseline").expect("lockfile");
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[
            {"name":"first","commands":["test"],"features":["first"]},
            {"name":"second","commands":["test"],"features":["second"]},
            {"name":"third","commands":["test"],"features":["third"]},
            {"name":"fourth","commands":["test"],"features":["fourth"]},
            {"name":"fifth","commands":["test"],"features":["fifth"]},
            {"name":"sixth","commands":["test"],"features":["sixth"]},
            {"name":"seventh","commands":["test"],"features":["seventh"]},
            {"name":"eighth","commands":["test"],"features":["eighth"]},
            {"name":"exclusive","commands":["test"],"features":["exclusive"],"parallel":false}
        ]}"#,
    )
    .expect("matrix");
    let cargo = dir.path().join("cargo");
    let mut fake = fs::read_to_string(&cargo).expect("fake cargo");
    fake.push_str(
        r#"
case " $* " in
  *" --features exclusive "*)
    for name in first second third fourth fifth sixth seventh eighth; do
      [ -f "$name.done" ] || exit 12
    done
    ;;
  *" --locked "*)
    case " $* " in *" --locked "*) ;; *) exit 10;; esac
    feature=
    for arg do case "$arg" in first|second|third|fourth|fifth|sixth|seventh|eighth) feature=$arg;; esac; done
    touch "$feature.started"
    count=0
    while :; do
      ready=0
      for name in first second third fourth fifth sixth seventh eighth; do
        if [ -f "$name.started" ]; then ready=$((ready + 1)); fi
      done
      [ "$ready" -ne 8 ] || break
      count=$((count + 1))
      [ "$count" -lt 100 ] || exit 11
      sleep .02
    done
    touch "$feature.done"
    ;;
esac
"#,
    );
    fs::write(cargo, fake).expect("fake Cargo commands");
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("using up to 8 local slots"));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    for (feature, dir_suffix) in [
        ("first", "slot-1"),
        ("second", "slot-2"),
        ("third", "slot-3"),
        ("fourth", "slot-4"),
        ("fifth", "slot-5"),
        ("sixth", "slot-6"),
        ("seventh", "slot-7"),
        ("eighth", "slot-8"),
        ("exclusive", "infra-feature-matrix"),
    ] {
        let call = calls
            .lines()
            .find(|call| call.contains(&format!("--features {feature}")))
            .expect("feature call");
        assert!(call.ends_with(dir_suffix), "{call}");
    }
    assert_eq!(fs::read_to_string(dir.path().join("Cargo.lock")).unwrap(), "baseline");
}

#[test]
fn test_verification_defaults_to_overlapping_with_isolated_builds_and_joins_before_next_task() {
    if std::thread::available_parallelism().map_or(1, |cpus| cpus.get()) < 2 {
        return;
    }
    let dir = fixture("tasks = ['miri', 'coverage', 'verify']\n");
    fs::write(dir.path().join("Cargo.lock"), "baseline").expect("lockfile");
    script(&dir, "rustup", "#!/bin/sh\nexit 0\n");
    {
        let (tool, stage, peer) = ("rs-infra-coverage", "coverage", "miri");
        script(
            &dir,
            tool,
            &format!(
                r#"#!/bin/sh
set -eu
printf '%s\n%s\n%s\n' "$CARGO_TARGET_DIR" "$TMPDIR" "$CARGO_BUILD_JOBS" > {stage}.started
count=0
while [ ! -s {peer}.started ]; do
  count=$((count + 1))
  [ "$count" -lt 100 ] || exit 10
  sleep .02
done
touch {stage}.done
[ "{stage}" != miri ] || [ ! -f fail-miri ]
"#
            ),
        );
    }
    script(
        &dir,
        "rs-infra-verify",
        r#"#!/bin/sh
set -eu
case "$*" in
  *'--suite miri'*)
    printf '%s\n%s\n%s\n' "$CARGO_TARGET_DIR" "$TMPDIR" "$CARGO_BUILD_JOBS" > miri.started
    count=0
    while [ ! -s coverage.started ]; do
      count=$((count + 1))
      [ "$count" -lt 100 ] || exit 10
      sleep .02
    done
    touch miri.done
    [ ! -f fail-miri ]
    ;;
  *)
    [ -f miri.done ] && [ -f coverage.done ] && touch verify.done
    ;;
esac
"#,
    );
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let miri = fs::read_to_string(dir.path().join("miri.started")).unwrap();
    let coverage = fs::read_to_string(dir.path().join("coverage.started")).unwrap();
    for (miri_path, coverage_path) in miri.lines().zip(coverage.lines()).take(2) {
        assert_ne!(miri_path, coverage_path);
        assert!(!Path::new(miri_path).exists());
        assert!(!Path::new(coverage_path).exists());
    }
    let temp_root = std::path::absolute(std::env::temp_dir()).expect("absolute temporary root");
    for output in [&miri, &coverage] {
        let scratch = Path::new(output.lines().nth(1).expect("job scratch directory"));
        assert_eq!(scratch.parent(), Some(temp_root.as_path()), "scratch path: {scratch:?}");
    }
    let budget = std::thread::available_parallelism().unwrap().get() / 2;
    assert_eq!(miri.lines().nth(2).unwrap().parse::<usize>().unwrap(), budget);
    assert_eq!(miri.lines().nth(2), coverage.lines().nth(2));

    assert!(dir.path().join("verify.done").is_file());
    for file in [
        "miri.started",
        "coverage.started",
        "miri.done",
        "coverage.done",
        "verify.done",
    ] {
        fs::remove_file(dir.path().join(file)).unwrap();
    }
    fs::write(dir.path().join("fail-miri"), "").unwrap();
    let failed = run(&dir, "check");
    assert!(!failed.status.success());
    assert!(dir.path().join("coverage.done").is_file());
    assert!(!dir.path().join("verify.done").exists());
}

#[test]
fn test_verification_stays_serial_when_disabled_or_when_lock_validation_fails() {
    for (options, stale) in [("[local]\nparallel_verification = false\n", false), ("", true)] {
        let dir = fixture(&format!("tasks = ['miri', 'coverage']\n{options}"));
        fs::write(dir.path().join("Cargo.lock"), "baseline").unwrap();
        script(&dir, "rustup", "#!/bin/sh\nexit 0\n");
        if stale {
            let cargo = dir.path().join("cargo");
            let mut fake = fs::read_to_string(&cargo).unwrap();
            fake.push_str("\nif [ \"$1\" = metadata ]; then exit 1; fi\n");
            fs::write(cargo, fake).unwrap();
        }
        script(&dir, "rs-infra-verify", "#!/bin/sh\ntouch miri.done\n");
        script(&dir, "rs-infra-coverage", "#!/bin/sh\n[ -f miri.done ]\n");
        let output = run(&dir, "check");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

#[test]
fn test_matrix_preserves_feature_package_doc_and_clippy_semantics() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), r#"{"version":1,"checks":[{"name":"minimal","commands":["test","doc","doc-test","clippy"],"defaultFeatures":false,"features":["regex"],"packages":["one"]},{"name":"all","commands":["check"],"allFeatures":true}]}"#).expect("matrix");
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("test --package one --no-default-features --features regex"));
    assert!(calls.contains("test --doc --package one"));
    assert!(calls.contains("clippy --all-targets --package one --no-default-features --features regex -- -D warnings"));
    assert!(calls.contains("|-D warnings|"));
    assert!(calls.contains("check --workspace --all-features"));
    let target_root = dir
        .path()
        .canonicalize()
        .expect("absolute project path")
        .join("target/rs-infra-ci");
    assert_eq!(calls.lines().count(), 5);
    let mut shared_target = None;
    for call in calls.lines() {
        let target = Path::new(call.rsplit('|').next().expect("Cargo target"));
        assert!(target.is_absolute(), "shared target: {call}");
        let relative = target
            .strip_prefix(&target_root)
            .expect("matrix target under project Cargo target");
        let mut components = relative.components();
        assert!(
            components
                .next()
                .is_some_and(|component| component.as_os_str().to_string_lossy().starts_with("run-")),
            "isolated matrix target: {call}"
        );
        assert_eq!(
            components.next().and_then(|component| component.as_os_str().to_str()),
            Some("infra-feature-matrix")
        );
        assert!(
            components.next().is_none(),
            "matrix target has no extra path components: {call}"
        );
        if let Some(expected) = shared_target {
            assert_eq!(target, expected, "matrix commands share one target: {call}");
        } else {
            shared_target = Some(target);
        }
    }
}

/// Checks coverage defaults when Cargo already uses a caller-selected wrapper.
#[test]
fn test_coverage_allows_incremental_with_caller_configured_wrapper() {
    let dir = fixture("tasks = ['coverage']\n");
    let cargo_home = dir.path().join("cargo-home");
    fs::create_dir(&cargo_home).expect("Cargo home");
    fs::write(cargo_home.join("config.toml"), "[build]\nrustc-wrapper = 'sccache'\n").expect("Cargo wrapper config");
    script(
        &dir,
        "cargo",
        "#!/bin/sh\nprintf '{\"target_directory\":\"%s\"}\\n' \"$CARGO_TARGET_DIR\"\n",
    );
    script(
        &dir,
        "rs-infra-coverage",
        "#!/bin/sh\nprintf '%s|%s|%s\\n' \"$RUSTC_WRAPPER\" \"$CARGO_INCREMENTAL\" \"$SCCACHE_ALLOW_INCREMENTAL\"\n",
    );
    let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH"));
    for (wrapper, explicit, expected) in [
        (None, None, "|1|1"),
        (Some("caller-sccache"), None, "caller-sccache|1|1"),
        (Some("caller-sccache"), Some("cache"), "caller-sccache|1|cache"),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"));
        command.env("RS_INFRA_CARGO_RUN", "0");
        command
            .args(["--project", dir.path().to_str().expect("path"), "check"])
            .env("PATH", &path)
            .env("CARGO_HOME", &cargo_home)
            .env("CARGO_TARGET_DIR", dir.path().join("target"))
            .env("RS_INFRA_SCCACHE", "1")
            .env_remove("RS_INFRA_BIN_DIR")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("SCCACHE_ALLOW_INCREMENTAL");
        if let Some(wrapper) = wrapper {
            command.env("RUSTC_WRAPPER", wrapper);
        }
        if let Some(explicit) = explicit {
            command.env("SCCACHE_ALLOW_INCREMENTAL", explicit);
        }
        let output = command.output().expect("CLI");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.lines().any(|line| line == expected),
            "unexpected coverage environment: {stdout}"
        );
    }
}

#[test]
fn test_ci_passes_cache_to_children_and_respects_the_requested_matrix_target() {
    let dir = fixture("tasks = ['feature-matrix', 'release-build', 'coverage']\n");
    script(&dir, "sccache", "#!/bin/sh\necho 'sccache fixture'\n");
    script(
        &dir,
        "cargo",
        r#"#!/bin/sh
if [ "$1" = metadata ]; then
  case "$CARGO_TARGET_DIR" in /*) target_directory="$CARGO_TARGET_DIR" ;; *) target_directory="$PWD/$CARGO_TARGET_DIR" ;; esac
  printf '{"target_directory":"%s"}\n' "$target_directory"
  exit 0
fi
printf '%s|%s|%s\n' "$RUSTC_WRAPPER" "$CARGO_INCREMENTAL" "$CARGO_TARGET_DIR" >> calls
"#,
    );
    script(
        &dir,
        "rs-infra-coverage",
        "#!/bin/sh\ntest \"$RUSTC_WRAPPER\" = sccache && test \"$CARGO_INCREMENTAL\" = 1 && test \"$SCCACHE_ALLOW_INCREMENTAL\" = 1\n",
    );
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"minimal","commands":["test"]}]}"#,
    )
    .expect("matrix");
    let project = dir.path().canonicalize().expect("project");
    let cargo_home = project.join("cargo-home");
    fs::create_dir_all(&cargo_home).expect("isolated cargo home");
    let path = format!("{}:{}", project.display(), std::env::var("PATH").expect("PATH"));
    let run = |args: &[&str], wrapper: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"));
        command.env("RS_INFRA_CARGO_RUN", "0");
        command
            .args(["--project", project.to_str().expect("project")])
            .args(args)
            .env("PATH", &path)
            .env("CARGO_HOME", &cargo_home)
            .env("CARGO_TARGET_DIR", "chosen-target")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_INCREMENTAL")
            .env_remove("SCCACHE_ALLOW_INCREMENTAL")
            .env_remove("RS_INFRA_BIN_DIR")
            .env("RS_INFRA_SCCACHE", "1");
        if let Some(wrapper) = wrapper {
            command.env("RUSTC_WRAPPER", wrapper);
        }
        let output = command.output().expect("CLI");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        output
    };
    let output = run(&["check"], None);
    assert!(String::from_utf8_lossy(&output.stderr).contains("feature-matrix: completed in"));
    run(&["matrix", "run", "--check", "minimal"], Some("caller-wrapper"));
    let calls = fs::read_to_string(project.join("calls")).expect("calls");
    let calls = calls.lines().collect::<Vec<_>>();
    for (call, wrapper, incremental) in [
        (&calls[0], "sccache", "0"),
        (&calls[1], "sccache", "0"),
        (&calls[2], "caller-wrapper", ""),
    ] {
        let [actual_wrapper, actual_incremental, target]: [&str; 3] = call
            .split('|')
            .collect::<Vec<_>>()
            .try_into()
            .expect("wrapper, incremental setting, and target directory");
        assert_eq!(actual_wrapper, wrapper);
        assert_eq!(actual_incremental, incremental);
        let target = Path::new(target);
        assert!(
            target.is_absolute(),
            "matrix target must be absolute: {}",
            target.display()
        );
        if call == &calls[1] {
            assert!(
                target.starts_with(project.join("chosen-target")),
                "release target: {}",
                target.display()
            );
            continue;
        }
        let target_root = project.join("chosen-target/rs-infra-ci");
        let relative_target = target
            .strip_prefix(&target_root)
            .expect("matrix target under external target directory");
        let mut components = relative_target.components();
        assert!(
            components
                .next()
                .is_some_and(|component| component.as_os_str().to_string_lossy().starts_with("run-")),
            "isolated matrix target: {}",
            target.display()
        );
        assert_eq!(
            components.next().and_then(|component| component.as_os_str().to_str()),
            Some("infra-feature-matrix")
        );
        assert!(
            components.next().is_none(),
            "matrix target has no extra path components: {}",
            target.display()
        );
    }
}

fn matrix_with_full_clippy() -> TempDir {
    let dir = fixture("tasks = ['feature-matrix', 'clippy']\n");
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = 'matrix-full-clippy-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("manifest");
    fs::create_dir(dir.path().join("src")).expect("source directory");
    fs::write(dir.path().join("src/lib.rs"), "//! Matrix fixture.\n").expect("source");
    fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), r#"{"version":1,"checks":[{"name":"minimal","commands":["check","clippy"],"defaultFeatures":false,"features":["regex"]},{"name":"all","commands":["test","clippy"],"allFeatures":true},{"name":"docs","commands":["doc-test"]}]}"#).expect("matrix");
    dir
}

fn matrix_with_full_clippy_and_matrix_clippy() -> TempDir {
    let dir = matrix_with_full_clippy();
    fs::write(
        dir.path().join(".infra/ci/ci.toml"),
        "tasks = ['feature-matrix', 'clippy']\n[local]\nmatrix_clippy_with_full_clippy = true\n",
    )
    .expect("matrix Clippy configuration");
    dir
}

#[test]
fn test_matrix_check_skips_clippy_covered_by_full_task() {
    let dir = matrix_with_full_clippy();
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("clippy --workspace --all-targets --all-features -- -D warnings"));
    assert!(!calls.contains("--no-default-features --features regex -- -D warnings"));
    assert_eq!(calls.lines().filter(|call| call.starts_with("clippy ")).count(), 1);
    assert!(calls.contains("check --workspace --no-default-features --features regex"));
    assert!(calls.contains("test --workspace --all-features"));
}

#[test]
fn test_matrix_plan_skips_clippy_covered_by_full_task() {
    let dir = matrix_with_full_clippy();
    let output = run_matrix(&dir, &["plan"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let matrix: serde_json::Value = serde_json::from_slice(&output.stdout).expect("matrix JSON");
    assert_eq!(
        matrix,
        serde_json::json!({"include":[{"name":"minimal","needs_clippy":false},{"name":"all","needs_clippy":false},{"name":"docs","needs_clippy":false}]})
    );
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_matrix_plan_keeps_clippy_rows_when_configured_with_full_clippy() {
    let dir = matrix_with_full_clippy_and_matrix_clippy();
    let output = run_matrix(&dir, &["plan"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let matrix: serde_json::Value = serde_json::from_slice(&output.stdout).expect("matrix JSON");
    assert_eq!(
        matrix,
        serde_json::json!({"include":[{"name":"minimal","needs_clippy":true},{"name":"all","needs_clippy":true},{"name":"docs","needs_clippy":false}]})
    );
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_matrix_run_keeps_strict_clippy_with_full_clippy_task_enabled() {
    let dir = matrix_with_full_clippy_and_matrix_clippy();
    let output = run_matrix(&dir, &["run", "--check", "all"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("test --workspace --all-features"));
    assert!(calls.contains("clippy --all-targets --workspace --all-features -- -D warnings"));
    assert_eq!(calls.lines().count(), 2);
}

#[test]
fn test_matrix_run_skips_clippy_covered_by_full_task() {
    let dir = matrix_with_full_clippy();
    let output = run_matrix(&dir, &["run", "--check", "minimal"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("check --workspace --no-default-features --features regex"));
    assert!(!calls.contains("clippy "));
    assert_eq!(calls.lines().count(), 1);
}

#[test]
fn test_matrix_only_selection_uses_full_configured_tasks() {
    let dir = matrix_with_full_clippy();
    let jobs = workflow(dir.path(), &[Task::FeatureMatrix]).expect("selected matrix workflow");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].commands.len(), 3);
    assert!(
        jobs[0]
            .commands
            .iter()
            .all(|command| !command.args.iter().any(|arg| arg == "clippy"))
    );
}

#[test]
fn test_empty_matrix_skips_compatibility_checks() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[]}"#,
    )
    .expect("empty matrix");
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_dependency_matrix_restores_lock_on_failure_and_stops_next_task() {
    let dir = fixture("tasks = ['feature-matrix', 'verify']\n");
    fs::write(dir.path().join("Cargo.lock"), "baseline").expect("lock");
    fs::write(dir.path().join("fail"), "").expect("failure marker");
    fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), r#"{"version":1,"checks":[{"name":"old","commands":["test"],"dependency":{"name":"dep","resolution":"precise","version":"1.2.3"}}]}"#).expect("matrix");
    script(&dir, "rs-infra-verify", "#!/bin/sh\ntouch verify-ran\n");
    let output = run(&dir, "check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("❌ rs-infra-ci: check failed:"));
    assert!(
        fs::read_to_string(dir.path().join("calls"))
            .expect("matrix executed")
            .contains("update --package dep --precise 1.2.3")
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("Cargo.lock")).expect("lock"),
        "baseline"
    );
    assert!(!dir.path().join("verify-ran").exists());
}

#[test]
fn test_audit_only_retries_database_fetch_failures() {
    let dir = fixture("tasks = ['audit']\n");
    fs::write(dir.path().join("audit-network"), "").expect("network marker");
    assert!(run(&dir, "check").status.success());
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert!(calls.contains("audit --no-fetch --stale"));
    let vulnerable = fixture("tasks = ['audit']\n");
    fs::write(vulnerable.path().join("audit-vulnerability"), "").expect("vulnerability marker");
    assert!(!run(&vulnerable, "check").status.success());
    assert!(
        !fs::read_to_string(vulnerable.path().join("calls"))
            .expect("calls")
            .contains("--no-fetch")
    );
}

#[test]
fn test_disabled_coverage_cfg_and_missing_matrix_skip_without_commands() {
    let dir = fixture("tasks = ['coverage-cfg-clippy', 'feature-matrix']\n");
    assert!(run(&dir, "check").status.success());
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_advanced_suites_prepare_tools_and_forward_suite_configuration() {
    let dir = fixture(
        "tasks = ['miri', 'address-sanitizer', 'fuzz', 'loom']\n[local]\nbuild_toolchain = '1.94.0'\nnightly_toolchain = 'nightly-2026-06-05'\nfuzz_mode = 'build-only'\nfuzz_seconds_per_target = 17\nfuzz_max_len = 16384\nfuzz_version = '0.13.2'\n",
    );
    script(
        &dir,
        "rustup",
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$PWD/rustup-calls\"\n",
    );
    script(
        &dir,
        "rs-infra-verify",
        "#!/bin/sh\nprintf '%s|%s|%s|%s|%s|%s\\n' \"$*\" \"$RS_INFRA_NIGHTLY_TOOLCHAIN\" \"$RS_INFRA_FUZZ_MODE\" \"$RS_INFRA_FUZZ_SECONDS_PER_TARGET\" \"$RS_INFRA_FUZZ_MAX_LEN\" \"$RUSTFLAGS\" >> \"$PWD/verify-calls\"\n",
    );
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("Cargo calls");
    assert!(calls.contains("fuzz --version"));
    let raw_calls = fs::read_to_string(dir.path().join("raw-calls")).expect("raw Cargo calls");
    assert!(raw_calls.contains("+nightly-2026-06-05 miri setup"));
    assert!(!raw_calls.contains("+1.94.0 +nightly-2026-06-05 miri setup"));
    let rustup_calls = fs::read_to_string(dir.path().join("rustup-calls")).expect("rustup calls");
    assert!(rustup_calls.contains("toolchain install nightly-2026-06-05"));
    let verify_calls = fs::read_to_string(dir.path().join("verify-calls")).expect("suite calls");
    assert!(verify_calls.contains("--suite miri|nightly-2026-06-05||||"));
    assert!(verify_calls.contains("--suite address-sanitizer|nightly-2026-06-05||||"));
    assert!(verify_calls.contains("--suite fuzz|nightly-2026-06-05|build-only|17|16384"));
    assert!(verify_calls.contains("--suite loom|nightly-2026-06-05||||--cfg loom"));
    assert!(!calls.contains("install cargo-fuzz"));
}

#[test]
fn test_strict_docs_readme_and_release_build_keep_legacy_local_checks() {
    let dir =
        fixture("tasks = ['verify', 'strict-doc', 'readme', 'release-build']\n[local]\nbuild_toolchain = '1.94.0'\n");
    script(
        &dir,
        "rs-infra-verify",
        "#!/bin/sh\nprintf '%s|%s|%s\\n' \"$*\" \"$RUSTUP_TOOLCHAIN\" \"$RUSTDOCFLAGS\" >> \"$PWD/verify-calls\"\n",
    );

    let output = run(&dir, "check");

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("raw-calls")).expect("Cargo calls");
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.starts_with("+1.94.0 build --release --verbose"))
            .count(),
        1
    );
    let verify_calls = fs::read_to_string(dir.path().join("verify-calls")).expect("verify calls");
    assert!(verify_calls.contains("run --suite doc|1.94.0|-D warnings -D missing-docs"));
    assert!(verify_calls.contains("run --suite readme|1.94.0|"));
    assert_eq!(
        verify_calls
            .lines()
            .filter(|line| line.contains("run --suite doc|"))
            .count(),
        1
    );
}

#[test]
fn test_fuzz_installs_configured_version_when_existing_version_differs() {
    let dir = fixture("tasks = ['fuzz']\n[local]\nfuzz_version = '0.13.2'\n");
    fs::write(dir.path().join("fuzz-wrong-version"), "").expect("old version marker");
    script(&dir, "rs-infra-verify", "#!/bin/sh\nexit 0\n");
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("Cargo calls");
    assert!(calls.contains("install cargo-fuzz --locked --version 0.13.2"));
}

#[test]
fn test_disabled_fuzz_does_not_install_cargo_fuzz() {
    let dir = fixture("tasks = ['fuzz']\n[local]\nfuzz_mode = 'disabled'\n");
    script(
        &dir,
        "rs-infra-verify",
        "#!/bin/sh\nprintf '%s|%s\\n' \"$*\" \"$RS_INFRA_FUZZ_MODE\" >> \"$PWD/verify-calls\"\n",
    );
    let output = run(&dir, "check");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!dir.path().join("calls").exists());
    let verify_calls = fs::read_to_string(dir.path().join("verify-calls")).expect("suite calls");
    assert!(verify_calls.contains("run --suite fuzz|disabled"));
}

#[test]
fn test_invalid_matrix_fails_before_any_command() {
    for invalid in [
        "{",
        r#"{"version":2,"checks":[]}"#,
        r#"{"version":1,"checks":null}"#,
        r#"{"version":1,"checks":[{"name":3,"commands":["test"]}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":"test"}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["clean"]}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"features":[3]}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"features":["bad feature"]}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"packages":["bad/name"]}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"defaultFeatures":"yes"}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"allFeatures":true,"defaultFeatures":false}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"packages":[]}]}"#,
        r#"{"version":1,"checks":[{"name":"same","commands":["test"]},{"name":"same","commands":["test"]}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"dependency":{"name":"bad/name","resolution":"latest"}}]}"#,
        r#"{"version":1,"checks":[{"name":"bad","commands":["test"],"dependency":{"name":"dep","resolution":"precise","version":"bad/version"}}]}"#,
    ] {
        let dir = fixture("tasks = ['feature-matrix']\n");
        fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), invalid).expect("invalid matrix");
        assert!(!run(&dir, "check").status.success());
        assert!(!dir.path().join("calls").exists());
    }
}

#[test]
fn test_malformed_project_tool_pin_is_ignored_by_dynamic_resolution() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::create_dir_all(dir.path().join(".infra/ci")).expect("tool directory");
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[]}"#,
    )
    .expect("empty matrix");
    fs::write(dir.path().join(".infra/ci/tool.toml"), "revision = [\n").expect("tool configuration");

    let output = run(&dir, "check");

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_invalid_local_configuration_fails_before_any_command() {
    for config in [
        "tasks = ['verify']\n[local]\nmatrix = '../Cargo.toml'\n",
        "tasks = ['verify']\n[local]\nnightly_toolchain = 'nightly'\n",
        "tasks = ['verify']\n[local]\nfuzz_mode = 'unknown'\n",
        "tasks = ['verify']\n[local]\nfuzz_seconds_per_target = 0\n",
    ] {
        let dir = fixture(config);
        let output = run(&dir, "check");

        assert!(!output.status.success());
        assert!(!dir.path().join("calls").exists());
    }
}

#[test]
fn test_missing_shared_defaults_fails_before_any_command() {
    let dir = fixture("tasks = ['clippy']\n");
    fs::remove_file(dir.path().join(".infra/tools/defaults.toml")).expect("remove shared defaults");
    assert!(dir.path().join(".infra/ci/ci.toml").is_file());
    assert!(!dir.path().join(".infra/ci/defaults.toml").exists());

    let output = run(&dir, "check");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success());
    assert!(stderr.contains(".infra/tools/defaults.toml"), "{stderr}");
    assert!(stderr.contains("run ./update-infra.sh"), "{stderr}");
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_legacy_shared_defaults_is_ignored_after_migration() {
    let dir = fixture("tasks = ['clippy']\n");
    fs::remove_file(dir.path().join(".infra/tools/defaults.toml")).expect("remove new shared defaults");
    fs::create_dir_all(dir.path().join(".infra/ci")).expect("legacy configuration directory");
    fs::write(dir.path().join(".infra/ci/defaults.toml"), SHARED_DEFAULTS).expect("legacy shared defaults");

    let output = run(&dir, "check");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success());
    assert!(stderr.contains(".infra/tools/defaults.toml"), "{stderr}");
    assert!(stderr.contains("run ./update-infra.sh"), "{stderr}");
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_invalid_new_shared_defaults_does_not_fall_back_to_legacy_path() {
    let dir = fixture("tasks = ['clippy']\n");
    fs::create_dir_all(dir.path().join(".infra/ci")).expect("legacy configuration directory");
    fs::write(dir.path().join(".infra/ci/defaults.toml"), SHARED_DEFAULTS).expect("legacy shared defaults");
    fs::write(dir.path().join(".infra/tools/defaults.toml"), "build_toolchain = [\n")
        .expect("invalid new shared defaults");

    let output = run(&dir, "check");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success());
    assert!(stderr.contains(".infra/tools/defaults.toml"), "{stderr}");
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_project_cannot_override_shared_toolchain() {
    let dir = fixture("tasks = ['clippy']\n[local]\nclippy_toolchain = 'nightly-2026-10-01'\n");

    let output = run(&dir, "check");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("managed by .infra/tools/defaults.toml"));
    assert!(!dir.path().join("calls").exists());
}

#[test]
fn test_audit_cache_fallback_can_be_disabled() {
    let dir = fixture("tasks = ['audit']\n[local]\naudit_cached_fallback = false\n");
    fs::write(dir.path().join("audit-network"), "").expect("marker");
    assert!(!run(&dir, "check").status.success());
    assert!(
        !fs::read_to_string(dir.path().join("calls"))
            .expect("calls")
            .contains("--no-fetch")
    );
}

#[test]
fn test_relative_project_and_selected_toolchain_are_used() {
    let dir = fixture(
        "tasks = ['clippy', 'audit']\n[local]\nbuild_toolchain = '1.94.0'\nclippy_toolchain = 'nightly-2026-06-05'\n",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .current_dir(dir.path().parent().expect("parent"))
        .args([
            "--project",
            dir.path().file_name().expect("name").to_str().expect("name"),
            "check",
        ])
        .env(
            "PATH",
            format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH")),
        )
        .output()
        .expect("CLI");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let calls = fs::read_to_string(dir.path().join("raw-calls")).expect("raw calls");
    assert!(calls.contains("+nightly-2026-06-05 clippy"));
    assert!(calls.contains("+1.94.0 audit"));
}

#[test]
fn test_dependency_matrix_checks_resolution_and_restores_missing_lock() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), r#"{"version":1,"checks":[{"name":"wrong-version","commands":["test"],"dependency":{"name":"dep","resolution":"precise","version":"9.9.9"}}]}"#).expect("matrix");
    let output = run(&dir, "check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected version"));
    assert!(!dir.path().join("Cargo.lock").exists());
    assert!(
        !fs::read_to_string(dir.path().join("calls"))
            .expect("calls")
            .contains("test --")
    );
}

#[test]
fn test_plan_and_check_include_the_same_matrix_commands_without_plan_side_effects() {
    let dir = fixture("tasks = ['feature-matrix', 'audit']\n");
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"all","commands":["clippy"],"allFeatures":true}]}"#,
    )
    .expect("matrix");
    let plan = run(&dir, "plan");
    assert!(plan.status.success());
    assert!(!dir.path().join("calls").exists());
    let plan = String::from_utf8_lossy(&plan.stdout);
    assert!(plan.contains("cargo +nightly-2026-06-05 clippy --all-targets --workspace --all-features -- -D warnings"));
    assert!(run(&dir, "check").status.success());
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    let lines: Vec<_> = calls.lines().collect();
    assert!(lines[0].starts_with("clippy "));
    assert!(lines[1].starts_with("audit|"));
}

#[test]
fn test_default_tasks_place_matrix_before_package_and_audit_last() {
    let tasks = Config::default().select(&[]).expect("default tasks");
    let names: Vec<_> = tasks.iter().map(ToString::to_string).collect();
    assert_eq!(
        names,
        [
            "style",
            "clippy",
            "coverage-cfg-clippy",
            "verify",
            "feature-matrix",
            "package",
            "coverage",
            "dependency",
            "audit"
        ]
    );
}

#[test]
fn test_dependency_named_metadata_still_runs_update() {
    let dir = fixture("tasks = ['feature-matrix']\n");
    fs::write(dir.path().join(".infra/ci/cargo-matrix.json"), r#"{"version":1,"checks":[{"name":"metadata-dep","commands":["check"],"dependency":{"name":"metadata","resolution":"latest"}}]}"#).expect("matrix");
    let output = run(&dir, "check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected version"));
}

#[test]
fn test_explicit_package_runs_once_and_infra_receives_project() {
    let dir = fixture("tasks = ['verify', 'package']\n");
    script(&dir, "rs-infra-verify", "#!/bin/sh\nprintf '%s\\n' \"$*\" >> calls\n");
    assert!(run(&dir, "check").status.success());
    let calls = fs::read_to_string(dir.path().join("calls")).expect("calls");
    assert_eq!(calls.matches("--suite package").count(), 1);
    assert!(calls.contains(&format!("--project {} lock check", dir.path().display())));
}

#[test]
fn test_borrowed_target_is_shared_by_runner_and_matrix_and_never_cleaned() {
    let dir = fixture("tasks = ['clippy', 'feature-matrix']\n");
    let target = dir.path().join("borrowed-target");
    fs::create_dir(&target).expect("existing borrowed target");
    script(
        &dir,
        "cargo",
        "#!/bin/sh\nprintf '%s|%s\\n' \"$*\" \"$CARGO_TARGET_DIR\" >> calls\ncase \"$*\" in *test*) [ ! -f fail ] || exit 9;; esac\n",
    );
    fs::write(
        dir.path().join(".infra/ci/cargo-matrix.json"),
        r#"{"version":1,"checks":[{"name":"minimal","commands":["test"]}]}"#,
    )
    .expect("matrix");
    let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH"));
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
            .env("RS_INFRA_CARGO_RUN", "0")
            .args(["--project", dir.path().to_str().expect("project")])
            .args(args)
            .env("PATH", &path)
            .env("CARGO_TARGET_DIR", &target)
            .env("RS_INFRA_REUSE_CARGO_TARGET_DIR", "1")
            .env_remove("RS_INFRA_BIN_DIR")
            .output()
            .expect("CLI")
    };
    let ordinary = run(&["--only", "clippy", "check"]);
    assert!(
        ordinary.status.success(),
        "{}",
        String::from_utf8_lossy(&ordinary.stderr)
    );
    let matrix = run(&["matrix", "run", "--check", "minimal"]);
    assert!(matrix.status.success(), "{}", String::from_utf8_lossy(&matrix.stderr));
    let calls = fs::read_to_string(dir.path().join("calls")).expect("Cargo calls");
    assert_eq!(calls.lines().count(), 2);
    let target_path = target.to_str().expect("target");
    assert!(calls.lines().all(|line| line.ends_with(target_path)));
    assert!(target.is_dir(), "borrowed target survives successful commands");

    fs::write(dir.path().join("fail"), "fail").expect("failure fixture");
    let failed = run(&["matrix", "run", "--check", "minimal"]);
    assert!(!failed.status.success());
    assert!(target.is_dir(), "borrowed target survives failed commands");
}

#[test]
fn test_borrowed_target_requires_existing_absolute_directory() {
    let dir = fixture("tasks = ['clippy']\n");
    let missing = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args(["--project", dir.path().to_str().expect("project"), "check"])
        .env("RS_INFRA_REUSE_CARGO_TARGET_DIR", "1")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("CLI");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("requires an existing absolute CARGO_TARGET_DIR"));
}

#[test]
fn test_fuzz_jobs_override_reaches_the_verifier() {
    let dir = fixture("tasks = ['fuzz']\n[local]\nfuzz_jobs = 2\n");
    script(
        &dir,
        "rs-infra-verify",
        "#!/bin/sh\nprintf '%s\\n' \"$RS_INFRA_FUZZ_JOBS\" >> \"$PWD/fuzz-jobs\"\n",
    );
    let configured = run(&dir, "check");
    assert!(configured.status.success(), "{configured:?}");

    let overridden = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args([
            "--project",
            dir.path().to_str().expect("project"),
            "--fuzz-jobs",
            "8",
            "check",
        ])
        .env(
            "PATH",
            format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH")),
        )
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RS_INFRA_BIN_DIR")
        .output()
        .expect("CLI");
    assert!(overridden.status.success(), "{overridden:?}");
    assert_eq!(fs::read_to_string(dir.path().join("fuzz-jobs")).unwrap(), "2\n8\n");
}

#[test]
fn test_fuzz_defaults_to_bounded_linux_parallelism_and_allows_serial() {
    let automatic_slots = if cfg!(target_os = "linux") {
        std::thread::available_parallelism()
            .map_or(1, |cpus| cpus.get().min(8))
            .to_string()
    } else {
        String::new()
    };
    for (config, expected) in [
        ("tasks = ['fuzz']\n", automatic_slots.as_str()),
        ("tasks = ['fuzz']\n[local]\nfuzz_jobs = 0\n", ""),
    ] {
        let dir = fixture(config);
        script(
            &dir,
            "rs-infra-verify",
            "#!/bin/sh\nprintf '%s' \"$RS_INFRA_FUZZ_JOBS\" > \"$PWD/fuzz-jobs\"\n",
        );
        let output = run(&dir, "check");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(dir.path().join("fuzz-jobs")).unwrap(), expected);
    }
}

#[test]
fn test_default_check_and_fuzz_selection_never_run_project_scripts() {
    let dir = fixture("tasks = ['fuzz']\n");
    fs::create_dir_all(dir.path().join(".infra")).expect("infra directory");
    script(&dir, "project-ci-check.sh", "#!/bin/sh\ntouch legacy-hook-ran\n");
    script(
        &dir,
        ".infra/project-ci-check.local.sh",
        "#!/bin/sh\ntouch managed-hook-ran\n",
    );
    script(
        &dir,
        ".infra/project-fuzz-check.sh",
        "#!/bin/sh\ntouch fuzz-preflight-ran\n",
    );
    script(&dir, "rs-infra-verify", "#!/bin/sh\necho verifier-ran > verifier-ran\n");

    for selection in [None, Some("--only=fuzz")] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"));
        command
            .env("RS_INFRA_CARGO_RUN", "0")
            .args(["--project", dir.path().to_str().expect("project")]);
        if let Some(selection) = selection {
            command.arg(selection);
        }
        let output = command
            .arg("check")
            .env(
                "PATH",
                format!("{}:{}", dir.path().display(), std::env::var("PATH").expect("PATH")),
            )
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("RS_INFRA_BIN_DIR")
            .output()
            .expect("CI check");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(
            dir.path().join("verifier-ran").is_file(),
            "fixed fuzz verifier did not run"
        );
        for sentinel in ["legacy-hook-ran", "managed-hook-ran", "fuzz-preflight-ran"] {
            assert!(!dir.path().join(sentinel).exists(), "executed {sentinel}");
        }
        let _ = fs::remove_file(dir.path().join("verifier-ran"));
    }
}

#[test]
fn test_legacy_local_script_fields_are_rejected_with_migration_guidance() {
    for field in [
        "hook = 'project-ci-check.sh'",
        "fuzz_preflight = '.infra/project-fuzz-check.sh'",
    ] {
        let dir = fixture(&format!("tasks = ['verify']\n[local]\n{field}\n"));
        script(&dir, "project-ci-check.sh", "#!/bin/sh\ntouch legacy-hook-ran\n");
        let output = run(&dir, "check");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(stderr.contains("no longer supported"), "{stderr}");
        assert!(stderr.contains("README.md"), "{stderr}");
        assert!(!dir.path().join("legacy-hook-ran").exists());
        assert!(!dir.path().join("calls").exists());
    }
}

#[test]
fn test_project_hook_task_is_rejected_by_config_and_cli() {
    let dir = fixture("tasks = ['project-hook']\n");
    let output = run(&dir, "plan");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("project-hook"));

    let output = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .env("RS_INFRA_CARGO_RUN", "0")
        .args([
            "--project",
            dir.path().to_str().expect("project"),
            "--only=project-hook",
            "check",
        ])
        .output()
        .expect("legacy task selection");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("project-hook"));
}

#[cfg(target_os = "linux")]
#[test]
fn test_cargo_runner_installs_once_for_concurrent_local_checks() {
    let dir = fixture("tasks = ['release-build']\n");
    script(
        &dir,
        "cargo",
        r#"#!/bin/sh
set -eu
case "$1" in
  metadata) printf '{"target_directory":"%s/target"}\n' "$PWD";;
  install)
    printf '%s\n' "$*" >> "$FIXTURE_ROOT/install-calls"
    while [ "$1" != --root ]; do shift; done
    /bin/mkdir -p "$2/bin"
    /bin/cp "$FIXTURE_ROOT/runner-fixture" "$2/bin/cargo-run"
    ;;
  +*) printf '%s\n' "$*" >> "$FIXTURE_ROOT/build-calls";;
  *) exit 1;;
esac
"#,
    );
    script(
        &dir,
        "runner-fixture",
        r#"#!/bin/sh
set -eu
if [ "$1" = --help ]; then echo "cargo-run exec -- COMMAND"; exit 0; fi
printf '%s\n' "$*" >> "$FIXTURE_ROOT/runner-calls"
[ "$1" = -- ]
shift
exec "$@"
"#,
    );
    let launch = |github_actions: bool| {
        Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
            .args(["--project", dir.path().to_str().expect("path"), "check"])
            .env("PATH", dir.path())
            .env("FIXTURE_ROOT", dir.path())
            .env("RS_INFRA_CACHE_DIR", dir.path().join("cache"))
            .env("GITHUB_ACTIONS", if github_actions { "true" } else { "false" })
            .env_remove("RS_INFRA_CARGO_RUN")
            .env_remove("CARGO_RUN_ACTIVE")
            .env("RS_INFRA_SCCACHE", "0")
            .env_remove("RS_INFRA_REUSE_CARGO_TARGET_DIR")
            .stderr(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("CI process")
    };
    let checks = [launch(false), launch(false)];
    for child in checks {
        let result = child.wait_with_output().expect("CI output");
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    }
    let installer = fs::read_to_string(dir.path().join("install-calls")).expect("installation log");
    assert_eq!(installer.lines().count(), 1, "{installer}");
    assert!(installer.contains("--locked --git https://github.com/qubit-ltd/rs-infra-cargo.git --rev"));
    let calls = fs::read_to_string(dir.path().join("runner-calls")).expect("runner log");
    assert_eq!(calls.lines().count(), 2, "{calls}");
    assert!(
        calls
            .lines()
            .all(|line| line == "-- cargo +1.94.0 build --release --verbose")
    );

    fs::copy(dir.path().join("runner-fixture"), dir.path().join("cargo-run")).expect("preinstalled runner");
    fs::remove_dir_all(dir.path().join("cache")).expect("remove fixture install cache");
    let result = launch(false).wait_with_output().expect("CI output");
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(!dir.path().join("cache").exists());
    let github = launch(true).wait_with_output().expect("GitHub Actions output");
    assert!(github.status.success(), "{}", String::from_utf8_lossy(&github.stderr));
    assert!(!dir.path().join("cache").exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("runner-calls"))
            .expect("runner log")
            .lines()
            .count(),
        3
    );
}

#[cfg(target_os = "linux")]
#[test]
fn test_cargo_runner_wraps_delegated_verification_as_one_operation() {
    let dir = fixture("tasks = ['verify']\n");
    script(
        &dir,
        "cargo-run",
        r#"#!/bin/sh
set -eu
if [ "$1" = --help ]; then echo "cargo-run exec -- COMMAND"; exit 0; fi
[ "$1" = exec ] && [ "$2" = -- ]
printf '%s\n' "$*" >> wrapped
shift 2
exec "$@"
"#,
    );
    script(&dir, "rs-infra-verify", "#!/bin/sh\nprintf '%s\n' \"$*\" >> verified\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rs-infra-ci"))
        .args(["--project", dir.path().to_str().expect("path"), "check"])
        .env("PATH", dir.path())
        .env("GITHUB_ACTIONS", "false")
        .env_remove("RS_INFRA_CARGO_RUN")
        .env_remove("RS_INFRA_REUSE_CARGO_TARGET_DIR")
        .env_remove("CARGO_RUN_ACTIVE")
        .env_remove("RS_INFRA_BIN_DIR")
        .env("RS_INFRA_SCCACHE", "0")
        .output()
        .expect("CI output");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let wrapped = fs::read_to_string(dir.path().join("wrapped")).expect("wrapper calls");
    let verified = fs::read_to_string(dir.path().join("verified")).expect("verification calls");
    assert!(wrapped.lines().all(|call| call.starts_with("exec -- rs-infra-verify ")));
    assert!(wrapped.contains("run --suite test"), "{wrapped}");
    assert!(!wrapped.contains("lock check"), "{wrapped}");
    assert!(verified.contains("lock check"), "{verified}");
}
