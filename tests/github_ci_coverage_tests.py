"""Behavior checks for the v1 workflow's Rust and coverage toolchain setup."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/github-ci.yml"


class CoverageToolchainTests(unittest.TestCase):
    def setUp(self):
        self.workflow = WORKFLOW.read_text()
        self.job = self.workflow.split("\n  coverage:\n", 1)[1].split(
            "\n  derive-coverage:\n", 1
        )[0]
        step = re.search(
            r"(?m)^      - name: Select coverage toolchain\n"
            r"        id: coverage-toolchain\n"
            r"        run: \|\n((?: {10}[^\n]*\n|\n)+)",
            self.job,
        )
        self.assertIsNotNone(step, "Coverage must select the caller's toolchain")
        self.select_toolchain = textwrap.dedent(step.group(1))

    def select_from_fixture(self, defaults, selector=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / ".infra/tools/defaults.toml"
            config.parent.mkdir(parents=True)
            config.write_text(defaults)
            output = root / "github-output"
            result = subprocess.run(
                ["bash", "-e", "-o", "pipefail", "-c", selector or self.select_toolchain],
                cwd=root,
                env={**os.environ, "GITHUB_OUTPUT": str(output), "RUNNER_OS": "Linux"},
                text=True,
                capture_output=True,
                check=False,
            )
            return result, output.read_text() if output.exists() else ""

    def path_snapshot_initializer(self):
        match = re.search(
            r"(?m)^      - &initialize-path-dependency-snapshot\n"
            r"(?:(?:        .*|\n)\n)*?        run: \|\n((?:          [^\n]*\n|\n)+)",
            self.workflow,
        )
        self.assertIsNotNone(match, "workflow must define the reusable snapshot initializer")
        return textwrap.dedent(match.group(1))

    def shared_path_dependency_preparer(self):
        configured = os.environ.get("RS_INFRA_TEST_SHARED_ROOT") or os.environ.get("RS_INFRA_SHARED_ROOT")
        candidates = [Path(configured)] if configured else []
        cache_home = Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache"))
        cache_root = cache_home / "qubit/rs-infra/sources/rs-infra-tools"
        if cache_root.is_dir():
            candidates.extend(
                sorted(
                    (path for path in cache_root.iterdir() if path.is_dir()),
                    key=lambda path: path.stat().st_mtime,
                    reverse=True,
                )
            )
        for shared_root in candidates:
            preparer = shared_root / ".infra/lib/prepare-local-path-dependencies.sh"
            cargo_preparer = shared_root / ".infra/lib/prepare-cargo-path-dependencies.py"
            if preparer.is_file() and cargo_preparer.is_file():
                return shared_root, preparer
        self.fail(
            "the real rs-infra-tools path dependency preparer is unavailable; "
            "run after shared infrastructure setup or set RS_INFRA_TEST_SHARED_ROOT"
        )

    @staticmethod
    def git(*args, cwd=None):
        return subprocess.run(
            ["git", *args], cwd=cwd, text=True, capture_output=True, check=True
        ).stdout.strip()

    def make_path_dependency_fixture(self, root, remote):
        source = root / "qubit-io-source"
        source.mkdir()
        self.git("init", "-b", "dev-starfish", str(source))
        self.git("config", "user.name", "Workflow test", cwd=source)
        self.git("config", "user.email", "workflow-test@example.invalid", cwd=source)
        package_source = source / "pkg"
        (package_source / "src").mkdir(parents=True)
        (package_source / "Cargo.toml").write_text(
            '[package]\nname = "fixture-dependency"\nversion = "0.1.0"\nedition = "2021"\nbuild = "build.rs"\n'
        )
        (package_source / "build.rs").write_text(
            'use std::process::Command;\n'
            'fn main() {\n'
            '    println!("cargo:rerun-if-changed=revision.txt");\n'
            '    let output = Command::new("git").args(["rev-parse", "HEAD"]).output().unwrap();\n'
            '    assert!(output.status.success());\n'
            '    println!("cargo:rustc-env=FIXTURE_GIT_HEAD={}", String::from_utf8(output.stdout).unwrap().trim());\n'
            '}\n'
        )
        (package_source / "src/lib.rs").write_text('pub fn revision() -> &\'static str { env!("FIXTURE_GIT_HEAD") }\n')
        (package_source / "revision.txt").write_text("initial\n")
        self.git("add", "Cargo.toml", "build.rs", "src", "revision.txt", cwd=package_source)
        self.git("commit", "-m", "initial", cwd=source)
        first_sha = self.git("rev-parse", "HEAD", cwd=source)
        self.git("clone", "--bare", str(source), str(remote))
        return source, first_sha

    def make_cargo_project(self, project, remote):
        project.mkdir(parents=True)
        (project / "Cargo.toml").write_text(
            '[package]\nname = "fixture-app"\nversion = "0.1.0"\nedition = "2021"\n\n'
            '[dependencies]\nfixture-dependency = { path = "../dependency/pkg" }\n\n'
            '[workspace]\n[workspace.metadata.rs-infra.path-dependencies."../dependency"]\n'
            f'git = "{remote.as_uri()}"\nbranch = "dev-starfish"\n'
        )
        (project / "src").mkdir()
        (project / "src/main.rs").write_text(
            'fn main() { println!("{}", fixture_dependency::revision()); }\n'
        )
        return project

    def advance_path_dependency_branch(self, source, remote):
        (source / "pkg/revision.txt").write_text("advanced\n")
        self.git("add", "pkg/revision.txt", cwd=source)
        self.git("commit", "-m", "advance dev-starfish", cwd=source)
        self.git("push", str(remote), "dev-starfish", cwd=source)
        return self.git("rev-parse", "HEAD", cwd=source)

    def run_shared_path_preparation(self, preparer, project, shared_root, environment):
        return subprocess.run(
            ["bash", str(preparer)],
            env={
                **environment,
                "RS_INFRA_PROJECT_ROOT": str(project),
                "RS_INFRA_SHARED_ROOT": str(shared_root),
                "RS_INFRA_NETWORK_MAX_ATTEMPTS": "1",
            },
            text=True,
            capture_output=True,
            check=False,
        )

    def run_cargo_path_consumer(self, project, environment):
        return subprocess.run(
            ["cargo", "run", "--quiet", "--offline", "--manifest-path", str(project / "Cargo.toml")],
            cwd=project,
            env=environment,
            text=True,
            capture_output=True,
            check=False,
        )

    def test_selects_configured_toolchain_without_caller_helper(self):
        for version in ("1.94.0", "1.100.1"):
            with self.subTest(version=version):
                result, output = self.select_from_fixture(f'build_toolchain = "{version}"\n')
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(output, f"version={version}\n")

    def test_rejects_multiline_toolchain_before_writing_output(self):
        result, output = self.select_from_fixture('build_toolchain = "1.94.0\\nextra=bad"\n')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("build_toolchain", result.stderr)
        self.assertEqual(output, "")

    def test_uses_one_toolchain_for_installation_and_coverage_entrypoint(self):
        selected = r"${{ steps.coverage-toolchain.outputs.version }}"
        install, coverage = self.job.split("- name: Collect and check coverage\n", 1)
        self.assertIn(f"toolchain: {selected}", install)
        self.assertIn("components: llvm-tools-preview, rust-src", install)
        self.assertIn("id: coverage-rust", install)
        self.assertIn("RUSTUP_TOOLCHAIN: ${{ steps.coverage-rust.outputs.name }}", install)
        self.assertIn("rust${{ steps.coverage-rust.outputs.cachekey }}-0.9.4", install)
        self.assertIn('cargo install --root "$tool_root" cargo-llvm-cov --version 0.9.4 --locked', install)
        collect_step = coverage.split("\n      - name:", 1)[0]
        self.assertIn(f"RUSTUP_TOOLCHAIN: {selected}", collect_step)
        self.assertRegex(collect_step, r"(?m)^          \.\/.infra/bin/coverage\.sh$")

    def test_optional_path_dependency_snapshot_is_initialized_for_every_consumer(self):
        self.assertRegex(
            self.workflow,
            r"(?m)^      path_dependency_snapshot:\n"
            r"        description: [^\n]+\n"
            r"        type: string\n"
            r"        default: ''$",
        )
        jobs = re.split(r"(?m)^  ([a-z][a-z0-9-]*):\n", self.workflow)
        consumer_jobs = {
            jobs[index]: jobs[index + 1]
            for index in range(1, len(jobs), 2)
            if "run: ./.infra/bin/prepare-local-path-dependencies.sh" in jobs[index + 1]
        }
        expected_jobs = {
            "dependency-baseline", "verify", "feature-matrix-plan", "feature-matrix",
            "coverage", "derive-coverage", "pages", "advanced-verification-plan",
            "advanced-verification", "cross-targets", "feature-tests", "contract-tests",
            "fuzz-check",
        }
        self.assertEqual(set(consumer_jobs), expected_jobs)
        for name, job in consumer_jobs.items():
            with self.subTest(job=name):
                self.assertRegex(job, r"- (?:&|\*)initialize-path-dependency-snapshot")
                preparation = job.split("- name: Prepare local path dependencies\n", 1)[1].split("\n", 1)[0]
                self.assertEqual(preparation, "        run: ./.infra/bin/prepare-local-path-dependencies.sh")
                self.assertNotIn("RS_INFRA_PATH_DEPENDENCY_SNAPSHOT:", job)
        self.assertEqual(
            self.workflow.count("run: ./.infra/bin/prepare-local-path-dependencies.sh"),
            len(expected_jobs),
            "every path dependency preparation call must inherit the initialized snapshot",
        )
        initializer_script = self.path_snapshot_initializer()
        self.assertIn("if: inputs.path_dependency_snapshot != ''", self.workflow)
        self.assertIn("CI_PATH_DEPENDENCY_SNAPSHOT: ${{ inputs.path_dependency_snapshot }}", self.workflow)
        self.assertIn('json.loads(os.environ["CI_PATH_DEPENDENCY_SNAPSHOT"])', initializer_script)
        self.assertIn('json.dumps(snapshot, separators=(",", ":"))', initializer_script)

        with tempfile.TemporaryDirectory() as directory:
            env_file = Path(directory) / "github-env"
            snapshot = json.dumps([{
                "path": "../qubit-io",
                "url": "https://example.invalid/qubit-io.git",
                "branch": "dev-starfish",
                "sha": "3a4c4d732efca1b84d0bda249df20961ef0788a8",
            }], indent=2)
            result = subprocess.run(
                ["bash", "-e", "-o", "pipefail", "-c", initializer_script],
                env={**os.environ, "RUNNER_OS": "Linux", "GITHUB_ENV": str(env_file),
                     "CI_PATH_DEPENDENCY_SNAPSHOT": snapshot},
                text=True,
                capture_output=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                env_file.read_text(),
                'RS_INFRA_PATH_DEPENDENCY_SNAPSHOT=[{"path":"../qubit-io","url":"https://example.invalid/qubit-io.git","branch":"dev-starfish","sha":"3a4c4d732efca1b84d0bda249df20961ef0788a8"}]\n',
            )

    def test_snapshot_and_omitted_input_preserve_dependency_revision_across_lifecycle(self):
        self.assertIn("if: inputs.path_dependency_snapshot != ''", self.workflow)
        initializer_script = self.path_snapshot_initializer()
        shared_root, preparer = self.shared_path_dependency_preparer()
        for mode in ("snapshot", "omitted"):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                remote = root / "qubit-io.git"
                source, first_sha = self.make_path_dependency_fixture(root, remote)
                env_file = root / "github-env"
                environment = os.environ.copy()
                environment.pop("RS_INFRA_PATH_DEPENDENCY_SNAPSHOT", None)

                if mode == "snapshot":
                    project = self.make_cargo_project(root / "snapshot-job/project", remote)
                    snapshot = json.dumps([{
                        "path": "../dependency",
                        "url": remote.as_uri(),
                        "branch": "dev-starfish",
                        "sha": first_sha,
                    }], indent=2)
                    initialized = subprocess.run(
                        ["bash", "-e", "-o", "pipefail", "-c", initializer_script],
                        env={**environment, "RUNNER_OS": "Linux", "GITHUB_ENV": str(env_file),
                             "CI_PATH_DEPENDENCY_SNAPSHOT": snapshot},
                        text=True,
                        capture_output=True,
                        check=False,
                    )
                    self.assertEqual(initialized.returncode, 0, initialized.stderr)
                    for line in env_file.read_text().splitlines():
                        key, value = line.split("=", 1)
                        environment[key] = value

                    checkout = project.parent / "dependency"
                    prepared = self.run_shared_path_preparation(preparer, project, shared_root, environment)
                    self.assertEqual(prepared.returncode, 0, prepared.stderr)
                    initial_head = self.git("rev-parse", "HEAD", cwd=checkout)
                    self.assertEqual(initial_head, first_sha)
                    initial_cargo = self.run_cargo_path_consumer(project, environment)
                    self.assertEqual(initial_cargo.returncode, 0, initial_cargo.stderr)
                    self.assertEqual(initial_cargo.stdout.strip(), first_sha)

                    advanced_sha = self.advance_path_dependency_branch(source, remote)
                    self.assertNotEqual(advanced_sha, first_sha)

                    # The same job checkout and persisted environment stay pinned after branch advancement.
                    prepared_later = self.run_shared_path_preparation(preparer, project, shared_root, environment)
                    self.assertEqual(prepared_later.returncode, 0, prepared_later.stderr)
                    later_head = self.git("rev-parse", "HEAD", cwd=checkout)
                    self.assertEqual(later_head, first_sha)
                    later_cargo = self.run_cargo_path_consumer(project, environment)
                    self.assertEqual(later_cargo.returncode, 0, later_cargo.stderr)
                    self.assertEqual(later_cargo.stdout.strip(), first_sha)
                else:
                    self.assertFalse(env_file.exists())
                    self.assertNotIn("RS_INFRA_PATH_DEPENDENCY_SNAPSHOT", environment)
                    advanced_sha = self.advance_path_dependency_branch(source, remote)
                    self.assertNotEqual(advanced_sha, first_sha)

                    # A new job checkout resolves the live branch after it has advanced.
                    project = self.make_cargo_project(root / "live-job/project", remote)
                    checkout = project.parent / "dependency"
                    prepared = self.run_shared_path_preparation(preparer, project, shared_root, environment)
                    self.assertEqual(prepared.returncode, 0, prepared.stderr)
                    live_head = self.git("rev-parse", "HEAD", cwd=checkout)
                    self.assertEqual(live_head, advanced_sha)
                    cargo = self.run_cargo_path_consumer(project, environment)
                    self.assertEqual(cargo.returncode, 0, cargo.stderr)
                    self.assertEqual(cargo.stdout.strip(), advanced_sha)

    def test_verify_and_matrix_provision_old_and_current_caller_toolchains(self):
        match = re.search(
            r"(?m)^      - &select-project-toolchains\n"
            r"        name: Read project toolchains\n"
            r"        id: project-toolchains\n"
            r"        shell: bash\n"
            r"        run: \|\n((?: {10}[^\n]*\n|\n)+)",
            self.workflow,
        )
        self.assertIsNotNone(match)
        selector = textwrap.dedent(match.group(1))
        for version, nightly in (("1.94.0", "nightly-2026-06-05"), ("1.100.1", "nightly-2026-12-12")):
            with self.subTest(version=version):
                toolchains = dict(
                    build_toolchain=version,
                    clippy_toolchain=nightly,
                    nightly_toolchain=nightly,
                )
                defaults = "".join(f'{key}="{value}"\n' for key, value in toolchains.items())
                result, output = self.select_from_fixture(defaults, selector)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(output, "".join(f"{key}={value}\n" for key, value in toolchains.items()))
        result, output = self.select_from_fixture(
            'build_toolchain="1.100.1"\nclippy_toolchain="--help"\nnightly_toolchain="nightly-2026-12-12"\n',
            selector,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("clippy_toolchain", result.stderr)
        self.assertEqual(output, "")
        self.assertNotIn("./.infra/bin/rust-toolchain.sh", self.workflow)


if __name__ == "__main__":
    unittest.main()
