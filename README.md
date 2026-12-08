# rs-infra-ci

[![Rust CI](https://github.com/qubit-ltd/rs-infra-ci/actions/workflows/ci.yml/badge.svg)](https://github.com/qubit-ltd/rs-infra-ci/actions/workflows/ci.yml)
[![Coverage](https://img.shields.io/endpoint?url=https://qubit-ltd.github.io/rs-infra-ci/coverage-badge.json)](https://qubit-ltd.github.io/rs-infra-ci/coverage/)
[![Crates.io](https://img.shields.io/crates/v/qubit-infra-ci.svg?color=blue)](https://crates.io/crates/qubit-infra-ci)
[![Rust](https://img.shields.io/badge/rust-1.94+-blue.svg?logo=rust)](https://www.rust-lang.org)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](LICENSE)
[![中文文档](https://img.shields.io/badge/文档-中文版-blue.svg)](README.zh_CN.md)

Orchestrate independent Rust infrastructure tools from a project-local CI configuration.

## Installation

```bash
cargo install --git https://github.com/qubit-ltd/rs-infra-ci.git --locked qubit-infra-ci
```

## Quick Start

From a Rust project root:

```bash
cargo run --manifest-path /path/to/rs-infra-ci/Cargo.toml -- --help
```

The project's `.infra` configuration remains the source of truth. Run `./update-infra.sh` to install the shared `.infra/tools/defaults.toml` managed by `rs-infra-tools` before using the tool. The task list and project-specific options remain in `.infra/ci/ci.toml`.

## Workflow contract

For a crate that must test minimal features and run its own integration hook,
use the same command locally and in GitHub Actions:

```bash
rs-infra-ci --project /path/to/project plan
rs-infra-ci --project /path/to/project check
```

Without an explicit task list, checks run in this order:
`style`, `clippy`, `coverage-cfg-clippy`, `verify`, `feature-matrix`,
`project-hook`, `package`, `coverage`, `audit`. A failure stops subsequent tasks.
Missing matrices/hooks and disabled coverage-configured Clippy are reported as
skipped. An explicit list replaces the defaults; `--only` selects enabled tasks
in the requested order.

Configure the consumer project's `.infra/ci/ci.toml`:

```toml
tasks = ["style", "clippy", "coverage-cfg-clippy", "verify", "feature-matrix",
         "project-hook", "package", "coverage", "audit"]

[local]
coverage_cfg_clippy = false
# Set false when CI must use current advisory data without a cached fallback.
audit_cached_fallback = true
matrix = ".infra/ci/cargo-matrix.json"
matrix_jobs = 8
hook = "project-ci-check.sh"
# Add configured suites to `tasks` when the project opts in to them.
fuzz_mode = "smoke"
fuzz_seconds_per_target = 10
fuzz_max_len = 4096
# Optional executable project script run before an enabled fuzz suite.
# fuzz_preflight = ".infra/project-fuzz-check.sh"
```

When `fuzz_preflight` is set, its project-relative path must resolve to an
executable regular file. Both `plan` and `check` place it immediately before
the fuzz verifier, including when fuzz is selected with `--only`; a failed
preflight stops the verifier. The setting defaults to unset, and `fuzz_mode =
"disabled"` skips the preflight along with fuzz execution.

On Linux, smoke checks build all fuzz targets once and use up to eight slots
by default, limited by the CPUs available to the check. Override the limit
with `[local].fuzz_jobs` or `./.infra/bin/ci-check.sh --fuzz-jobs N`.
Use `0` to select serial `cargo fuzz run` for targets that depend on Cargo's
runtime setup or shared writable fixtures. The fuzz budget for each target
is unchanged. Other platforms continue to use serial Cargo execution.

Adjacent `miri`, `coverage`, and `audit` tasks run concurrently by default.
Each active task gets a private Cargo build directory and temporary directory,
and splits the available CPU budget for Cargo jobs and test threads. The
tasks share the checkout. Set `[local].parallel_verification = false` if
tests or tools write to shared fixtures or rely on sequential execution.
A missing lockfile, a coverage lockfile check that fails, or a single
available CPU selects serial execution. Tasks outside the group keep their
configured order. The next task starts only after the group succeeds.

The shared `.infra/tools/defaults.toml` supplies `build_toolchain`,
`clippy_toolchain`, `nightly_toolchain`, and `fuzz_version`. Project copies of
these values may remain during migration only when they match the installed
defaults; a different value fails validation. Paths are relative to the
project root. Unknown `[local]` keys and invalid configuration fail before
execution. Options come from `.infra`, not legacy `RS_CI_*` or
`RUN_COVERAGE_CFG_CLIPPY` variables.

| Task | Executed behavior |
| --- | --- |
| `style` | `rs-infra-style check` |
| `clippy` | `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| `coverage-cfg-clippy` | The same Clippy invocation with child-only `RUSTFLAGS="--cfg coverage"`; disabled by default; inherited `CARGO_ENCODED_RUSTFLAGS` is removed for that child |
| `verify` | `rs-infra-verify lock check`, then build, test, doc and package suites; when `package` is explicitly selected, packaging runs only at that task's position |
| `strict-doc` | Runs the verifier doc suite with `RUSTDOCFLAGS="-D warnings -D missing-docs"`; replaces the ordinary doc suite inside `verify` when both are selected |
| `readme` | `rs-infra-verify run --suite readme` |
| `release-build` | `cargo build --release --verbose` using `build_toolchain` |
| `feature-matrix` | Run feature checks in local slots, preserving command order within each check |
| `project-hook` | Run the configured regular, executable file from the project root; absence skips, invalid files or nonzero exit fail; Windows uses Bash |
| `miri` | Install the configured nightly Miri/rust-src components, run `miri setup`, then execute the configured Miri suite |
| `address-sanitizer` | Install the configured nightly rust-src component, then execute the configured AddressSanitizer suite |
| `fuzz` | Ensure the pinned cargo-fuzz version, then run the configured fuzz suite with the selected mode and smoke limits; `disabled` skips installation and execution |
| `loom` | Run configured release Loom models with `RUSTFLAGS="--cfg loom"` |
| `package` | `rs-infra-verify run --suite package` |
| `coverage` | `rs-infra-coverage collect`, rather than configuration-only `check` |
| `audit` | `cargo audit`; only recognized database-fetch failures may retry once with `--no-fetch --stale`; vulnerability and retry failures stop CI |
| `pages` / `dependency` | Explicit opt-ins: `rs-infra-pages build` / `rs-infra-dependency check` |
| `platform` | Explicit opt-in: `rs-infra-platform --project <path> check`; configured in `.infra/platform/platform.toml`; forwards `RS_INFRA_PLATFORM_CLEANUP` to the platform tool |

Use `.infra/ci/cargo-matrix.json` for feature and dependency compatibility:

```json
{
  "version": 1,
  "checks": [
    {"name": "minimal", "commands": ["check", "test", "clippy"], "defaultFeatures": false},
    {"name": "all", "commands": ["test", "doc", "doc-test"], "allFeatures": true}
  ]
}
```

Supported commands are `check`, `build`, `test`, `doc`, `doc-test`, and `clippy`.
`features` selects named features; `packages` selects workspace packages and
must be nonempty if present. Without `packages`, checks use `--workspace`.
`allFeatures` cannot be combined with named features or `defaultFeatures: false`.
Matrix Clippy uses `--all-targets -- -D warnings`; matrix docs use
`RUSTDOCFLAGS="-D warnings"`; doctests use `cargo test --doc`.
When the project's effective CI tasks include the full `clippy` task, matrix
Clippy is skipped in local execution and GitHub matrix planning. Otherwise,
matrix Clippy runs as configured. This uses the complete task configuration,
including for `--only=feature-matrix` and direct `matrix` commands.

A check may set `"dependency": {"name": "example", "resolution": "precise",
"version": "1.2.3"}` or `"dependency": {"name": "example", "resolution": "latest"}`.
The runner updates that dependency, verifies exactly one resolved version
(and an exact match for `precise`), then runs the check with `--locked`.
It restores the original Cargo.lock after each dependency check, including
command failure, and removes a newly generated lockfile if none existed.
Abrupt process termination can prevent restoration. Run lockfile writers
exclusively within the checkout.

Local feature checks use eight slots by default. Set `[local].matrix_jobs` in
`.infra/ci/ci.toml` or override it for one invocation with
`./.infra/bin/ci-check.sh --matrix-jobs 8` (direct CLI:
`rs-infra-ci --project . --matrix-jobs 8 check`). Use 1 for serial execution.
Parallel checks use `--locked` and reuse a separate target directory per slot.
The runner splits its default Cargo and test-thread budgets across active slots.
A check with `"parallel": false` or a dependency upgrade runs exclusively.
Use the explicit exclusion for checks that write to shared checkout paths or
require exclusive test resources. Projects without a lockfile run serially.

The reusable `github-ci.yml` validates this file and runs each check as a
separate GitHub Actions job by default. It runs up to eight checks at once and
lets other checks finish when one fails. Projects may set
`feature-matrix-enabled: false` to skip the matrix or set
`feature-matrix-max-parallel` to another positive limit. With
`feature-matrix-prefetch: true`, the planning job fetches locked dependencies
once and shares the downloaded Cargo sources with the matrix jobs through a
workflow artifact. The other GitHub job matrices each run up to eight jobs at
once. Missing or empty feature matrices create no matrix jobs; invalid
matrices fail planning and block Pages deployment.

To inspect the generated GitHub matrix or run a single check locally:

```bash
rs-infra-ci --project . matrix plan --output /tmp/feature-matrix.json
rs-infra-ci --project . matrix run --check minimal
```

`matrix plan` prints JSON to standard output when `--output` is omitted. It
rejects more than 256 checks, the GitHub Actions matrix job limit. `matrix run`
validates the complete configuration before selecting a check. The ordinary
`check --only=feature-matrix` command still runs every check in order locally.

Migration scripts can run `rs-infra-ci --project . plan` to inspect the complete
job plan. When per-tool configuration files such as `.infra/ci/tool.toml` are present, the plan also includes the
revision-pinned installation command for every selected tool:

```toml
[rs-infra-style]
source = "https://github.com/qubit-ltd/rs-infra-style.git"
revision = "0123456789abcdef0123456789abcdef01234567"
binary = "rs-infra-style"
package = "qubit-infra-style"
```

Tool revisions must be full Git SHAs. Installation uses `cargo install --git`
with `--rev` and `--locked`; rs-infra-ci invokes independent rs-infra-* binaries, Cargo, and project-owned
hooks without loading the legacy rs-ci runtime. `RS_INFRA_BIN_DIR` locates only
infrastructure binaries; Cargo is resolved through PATH. Install Cargo,
Clippy, cargo-audit, the selected infrastructure binaries, and the coverage
tool's prerequisites before running the full default pipeline. This command
prints installation plans but does not install tools automatically.

The Rust API `jobs()` returns static templates; `workflow()` expands the
project configuration into the same commands used by `plan` and `check`.
`CommandSpec.env` contains child-process environment overrides.

## Cargo build slots on Linux

Local Linux CI automatically runs Cargo builds and delegated infrastructure
operations through
[`cargo-run`](https://github.com/qubit-ltd/rs-infra-cargo). Each independent build or delegated operation acquires a slot. Set the same `CARGO_RUN_POOL_DIR` and `CARGO_RUN_SLOTS`
for the CI processes that share a pool.

```sh
export CARGO_RUN_POOL_DIR="$HOME/.cache/cargo-run"
export CARGO_RUN_SLOTS=24
./.infra/bin/ci-check.sh
```

CI first looks for `cargo-run` on `PATH`. When it is missing, CI installs a
pinned revision in the local rs-infra cache. The first installation needs
network access. Concurrent CI invocations share the same installation lock.
GitHub Actions and invocations that explicitly borrow a target directory
use their normal execution paths. Set `RS_INFRA_CARGO_RUN=0` to disable the
pool on local Linux.

## Capabilities and limitations

The audited legacy script at revision `ac84c7b4a439f703a6dee46faec805105ab5d714`
ran lock synchronization, formatting/Clippy (optional
coverage cfg), style, debug/release builds, default/all-feature tests,
conditional Miri/sanitizer/fuzz/Loom, strict docs, README version checks,
feature matrix, project hook, package, coverage, and audit, in that order.

This change restores real matrix execution, strict Clippy, coverage cfg,
strict documentation, README version checks, release builds, project hooks,
audit, and conditional advanced suite execution inside the generic orchestrator.
Packaging remains available to existing explicit `verify` callers. The new
default sequence puts style first and keeps matrix/hook before the explicit
package task.
Lock validation remains read-only instead of the old automatic lock sync.
Build/test/doc/package semantics depend on the installed `rs-infra-verify`
revision: select one that supplies the required documentation and actual-package-build guarantees.
Conditional Miri, AddressSanitizer, fuzz,
and Loom checks are opt-in tasks and must be included in `.infra/ci/ci.toml` when
the project has corresponding configuration. The orchestrator installs the
required nightly components and pinned cargo-fuzz version. Cargo home
management and build-artifact cleanup remain outside this tool; configure them
in the appropriate independent tools/workflows. A passing orchestrator run
alone does not establish full legacy CI parity unless the project enables all
of its required tasks.

This repository bootstraps `./ci-check.sh` through its own binary and checked-in
`.infra` configuration, retaining its existing all-feature tests and strict
Clippy gates without requiring separately installed infrastructure tools.

## Learn More

See the command help and source tests for the supported interface. Switch to [中文文档](README.zh_CN.md).

## Testing

```bash
# Run tests with the default feature set
cargo test

# Run tests with all declared features
cargo test --all-features

# Project CI checks
./ci-check.sh

# Check code coverage
./coverage.sh
```

## License

Copyright (c) 2025 - 2026. Haixing Hu. All rights reserved.

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) for the
full license text.

## Contributing

Contributions are welcome. Please follow the Rust API guidelines, keep public API documentation and tests current, and run `./align-ci.sh` to format code and `./ci-check.sh` to satisfy CI requirements before submitting a pull request.

## Author

**Haixing Hu** - *Qubit Co. Ltd.*

Repository: [https://github.com/qubit-ltd/rs-infra-ci](https://github.com/qubit-ltd/rs-infra-ci)

## Shared GitHub workflow platforms

Consumers reference `qubit-ltd/rs-infra-ci/.github/workflows/github-ci.yml@main`.
Regular verification defaults to `verify-os: '["ubuntu-latest"]'`; Windows and
macOS regular tests require an explicit runner list. A separate Ubuntu planning
job inspects workspace package metadata and optional configuration before
allocating advanced-suite runners. Unconfigured suites create no execution jobs.
Miri requires `miri = true` and AddressSanitizer requires `sanitizers = ["address"]`
in `[package.metadata.rs-infra]` (legacy `rs-ci` is supported; modern metadata
wins). Only workspace members opt in; transitive dependencies do not.
Enabled memory checks default to Ubuntu. To opt into macOS as well, set
`memory-check-os: '["ubuntu-latest", "macos-26", "macos-26-intel"]'` in the calling
job's `with` inputs. This input is independent of `verify-os` and accepts only
Ubuntu/macOS runner labels. Audit remains enabled on Ubuntu by default.

Linux fuzz smoke builds all targets once and runs up to eight targets at a time.
Override the limit with `fuzz-jobs` in the calling job's `with` inputs. Set it to
`0` to use serial `cargo fuzz run`. This input applies to the smoke suite.

New runs and full reruns resolve `@main` again. Rerunning only failed jobs or a
specific job retains the reusable workflow SHA from the first attempt.
