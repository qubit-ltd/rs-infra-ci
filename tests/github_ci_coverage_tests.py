"""Behavior checks for the v1 workflow's Rust and coverage toolchain setup."""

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

    def test_optional_path_dependency_snapshot_reaches_every_preparation_consumer(self):
        self.assertRegex(
            self.workflow,
            r"(?m)^      path_dependency_snapshot:\n"
            r"        description: [^\n]+\n"
            r"        type: string\n"
            r"        default: ''$",
        )
        preparation_steps = re.findall(
            r"(?m)^      - name: Prepare local path dependencies\n"
            r"        env:\n"
            r"          RS_INFRA_PATH_DEPENDENCY_SNAPSHOT: \$\{\{ inputs\.path_dependency_snapshot \}\}\n"
            r"        run: \.\/\.infra\/bin\/prepare-local-path-dependencies\.sh$",
            self.workflow,
        )
        self.assertEqual(len(preparation_steps), 9)
        self.assertEqual(
            self.workflow.count("run: ./.infra/bin/prepare-local-path-dependencies.sh"),
            9,
            "every path dependency preparation call must receive the optional snapshot",
        )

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
