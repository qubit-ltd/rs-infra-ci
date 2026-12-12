"""Behavior checks for the v1 workflow's coverage toolchain setup."""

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
        self.job = WORKFLOW.read_text().split("\n  coverage:\n", 1)[1].split(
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

    def select_from_fixture(self, defaults):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / ".infra/tools/defaults.toml"
            config.parent.mkdir(parents=True)
            config.write_text(defaults)
            output = root / "github-output"
            result = subprocess.run(
                ["bash", "-e", "-o", "pipefail", "-c", self.select_toolchain],
                cwd=root,
                env={**os.environ, "GITHUB_OUTPUT": str(output)},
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


if __name__ == "__main__":
    unittest.main()
