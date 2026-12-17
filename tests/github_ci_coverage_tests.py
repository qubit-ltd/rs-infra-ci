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

    @staticmethod
    def git(*args, cwd=None):
        return subprocess.run(
            ["git", *args], cwd=cwd, text=True, capture_output=True, check=True
        ).stdout.strip()

    def make_path_dependency_fixture(self, root):
        source = root / "qubit-io-source"
        package = root / "project/qubit-io"
        package.parent.mkdir(parents=True)
        source.mkdir()
        self.git("init", "-b", "dev-starfish", str(source))
        self.git("config", "user.name", "Workflow test", cwd=source)
        self.git("config", "user.email", "workflow-test@example.invalid", cwd=source)
        (source / "Cargo.toml").write_text('[package]\nname = "qubit-io"\nversion = "0.1.0"\n')
        (source / "revision.txt").write_text("initial\n")
        self.git("add", "Cargo.toml", "revision.txt", cwd=source)
        self.git("commit", "-m", "initial", cwd=source)
        first_sha = self.git("rev-parse", "HEAD", cwd=source)
        self.git("clone", "--branch", "dev-starfish", "--single-branch", str(source), str(package))
        return source, package, first_sha

    def advance_path_dependency_branch(self, source):
        (source / "revision.txt").write_text("advanced\n")
        self.git("add", "revision.txt", cwd=source)
        self.git("commit", "-m", "advance dev-starfish", cwd=source)
        return self.git("rev-parse", "HEAD", cwd=source)

    def prepare_fixture_dependency(self, package, environment):
        snapshot = environment.get("RS_INFRA_PATH_DEPENDENCY_SNAPSHOT")
        if snapshot:
            selected_sha = json.loads(snapshot)["qubit-io"]
            self.git("fetch", "--depth=1", "origin", selected_sha, cwd=package)
        else:
            self.git("fetch", "--depth=1", "origin", "dev-starfish", cwd=package)
            selected_sha = self.git("rev-parse", "FETCH_HEAD", cwd=package)
        self.git("checkout", "--detach", "--force", "FETCH_HEAD", cwd=package)
        package_head = self.git("rev-parse", "HEAD", cwd=package)
        return selected_sha, package_head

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
        self.assertIn("run: ./.infra/bin/coverage.sh", collect_step)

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
            snapshot = '{\n  "qubit-io": "3a4c4d732efca1b84d0bda249df20961ef0788a8"\n}'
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
                'RS_INFRA_PATH_DEPENDENCY_SNAPSHOT={"qubit-io":"3a4c4d732efca1b84d0bda249df20961ef0788a8"}\n',
            )

    def test_snapshot_and_omitted_input_preserve_dependency_revision_across_lifecycle(self):
        self.assertIn("if: inputs.path_dependency_snapshot != ''", self.workflow)
        initializer_script = self.path_snapshot_initializer()
        for mode in ("snapshot", "omitted"):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                source, package, first_sha = self.make_path_dependency_fixture(root)
                env_file = root / "github-env"
                environment = os.environ.copy()
                environment.pop("RS_INFRA_PATH_DEPENDENCY_SNAPSHOT", None)

                if mode == "snapshot":
                    snapshot = json.dumps({"qubit-io": first_sha}, indent=2)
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
                else:
                    self.assertEqual(env_file.exists(), False)
                    self.assertNotIn("RS_INFRA_PATH_DEPENDENCY_SNAPSHOT", environment)

                initial_selected, initial_head = self.prepare_fixture_dependency(package, environment)
                self.assertEqual(initial_selected, first_sha)
                self.assertEqual(initial_head, first_sha)

                advanced_sha = self.advance_path_dependency_branch(source)
                self.assertNotEqual(advanced_sha, first_sha)

                # Model a later Cargo-consuming bootstrap step with the same job environment.
                later_selected, later_head = self.prepare_fixture_dependency(package, environment)
                expected_later_sha = first_sha if mode == "snapshot" else advanced_sha
                self.assertEqual(later_selected, expected_later_sha)
                self.assertEqual(later_head, expected_later_sha)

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
