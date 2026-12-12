"""Contract checks for the separately versioned shared workflow v2."""
from pathlib import Path
import json
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / '.github/workflows/github-ci-v2.yml'
LEGACY = ROOT / '.github/workflows/github-ci.yml'
CANDIDATE = ROOT / '.github/workflows/github-ci-v2-candidate.yml'


def jobs_from(workflow):
    matches = [match for match in re.finditer(r'^  ([a-z0-9-]+):\n', workflow, re.M)
               if match.group(1) != 'run']
    return {
        match.group(1): workflow[match.end():matches[index + 1].start() if index + 1 < len(matches) else len(workflow)]
        for index, match in enumerate(matches)
    }


class SharedWorkflowV2Tests(unittest.TestCase):
    def setUp(self):
        self.workflow = WORKFLOW.read_text()
        self.jobs = jobs_from(self.workflow)

    def test_v2_is_separate_and_v1_is_unchanged(self):
        self.assertIn('name: Shared Rust CI v2', self.workflow)
        self.assertTrue(LEGACY.is_file())
        self.assertNotEqual(WORKFLOW, LEGACY)

    def test_feature_matrix_uses_planned_os(self):
        job = self.jobs['feature-matrix']
        self.assertIn('runs-on: ${{ matrix.os }}', job)
        self.assertIn('matrix: ${{ fromJSON(needs.feature-matrix-plan.outputs.matrix) }}', job)
        self.assertIn('Build upstream matrix runner for this platform', job)
        self.assertIn("fetch --depth=1 origin '${{ job.workflow_sha }}'", job)

    def test_matrix_candidate_is_pinned_to_workflow_commit(self):
        job = self.jobs['feature-matrix-plan']
        self.assertIn('https://github.com/qubit-ltd/rs-infra-ci.git', job)
        self.assertIn("fetch --depth=1 origin '${{ job.workflow_sha }}'", job)
        self.assertIn('matrix plan', job)
        self.assertNotRegex(job, r'--branch\s+main|@main')

    def test_no_mutable_main_ref_is_used_for_workflow_or_tool_sources(self):
        self.assertNotRegex(self.workflow, r'(?i)(?:ref:\s*main|--branch\s+main|@main)')
        self.assertIn('RS_INFRA_CI_REVISION: ${{ job.workflow_sha }}', self.workflow)
        self.assertIn('repository: ${{ job.workflow_repository }}', self.workflow)

    def test_matrix_os_mapping_is_consumed_and_built_per_platform(self):
        runner = self.jobs['feature-matrix']
        self.assertIn('matrix: ${{ fromJSON(needs.feature-matrix-plan.outputs.matrix) }}', runner)
        self.assertIn('runs-on: ${{ matrix.os }}', runner)
        self.assertIn("fetch --depth=1 origin '${{ job.workflow_sha }}'", runner)
        self.assertIn('Build upstream matrix runner for this platform', runner)

    def test_onnxruntime_is_pinned_verified_and_scoped_to_dynamic_loader_check(self):
        job = self.jobs['feature-matrix']
        setup = job.split('      - name: Install ONNX Runtime 1.24.2 for dynamic-loader behavior', 1)[1]
        setup, remainder = setup.split('      - name: Run selected feature matrix check', 1)
        ordinary_run = remainder.split('      - name: Run dynamic-loader behavior matrix check', 1)[0]
        behavior_run = remainder.split('      - name: Run dynamic-loader behavior matrix check', 1)[1]
        self.assertIn("if: matrix.name == 'dynamic-loader-behavior'", setup)
        self.assertIn('https://api.github.com/repos/microsoft/onnxruntime/releases/assets/358441215', setup)
        self.assertIn("Accept: application/octet-stream", setup)
        self.assertIn('43725474ba5663642e17684717946693850e2005efbd724ac72da278fead25e6', setup)
        self.assertIn('sha256sum --check --status', setup)
        self.assertIn('if: matrix.name != \'dynamic-loader-behavior\'', ordinary_run)
        self.assertNotIn('ORT_LIBRARY_PATH', ordinary_run)
        self.assertIn("if: matrix.name == 'dynamic-loader-behavior'", behavior_run)
        self.assertIn('ORT_LIBRARY_PATH: ${{ steps.onnxruntime.outputs.library }}', behavior_run)
        self.assertIn('matrix run --check dynamic-loader-behavior', behavior_run)

    def test_each_job_uses_separate_upstream_source_and_avoids_project_scripts(self):
        forbidden = (
            'update-infra.sh', '.infra/bin/ci-check.sh', '.infra/bin/infra-tool.sh',
            '.infra/bin/coverage.sh', '.infra/bin/dependency-update.sh', '.infra/bootstrap',
            'bootstrap-source.json', './scripts/', 'check-derive-coverage.sh',
            'project-hook', 'verify-extra-script', 'VERIFY_EXTRA_SCRIPT',
        )
        for name, job in self.jobs.items():
            if name == 'pages-deploy':
                continue
            with self.subTest(job=name):
                self.assertIn('checkout-upstream-tools', job)
                self.assertIn('validate-upstream-snapshot', job)
                for token in forbidden:
                    self.assertNotIn(token, job)
                self.assertNotRegex(job, r'(?m)^\s*(?:run:\s*)?(?:\./|bash\s+\./)(?!\.infra/bin/rust-toolchain\.sh)[^\n]*\.sh(?:\s|$)')
                self.assertNotRegex(job, r'RS_INFRA_PROJECT_ROOT[^\n]*\.sh')

    def test_toolchains_use_project_configuration(self):
        self.assertNotRegex(self.workflow, r'1\.94|1\.100\.1|nightly-20\d{2}-\d{2}-\d{2}')
        self.assertIn('install --field build_toolchain', self.workflow)
        self.assertIn('install --field nightly_toolchain', self.workflow)
        self.assertIn('export RS_INFRA_NIGHTLY_TOOLCHAIN=\"$RUSTUP_TOOLCHAIN\"', self.workflow)

    def test_no_user_command_input_or_shell_evaluation_is_exposed(self):
        for forbidden in ('verify-extra-script', 'VERIFY_EXTRA_SCRIPT', 'project-hook', 'eval '):
            with self.subTest(token=forbidden):
                self.assertNotIn(forbidden, self.workflow)
        self.assertNotRegex(self.workflow, r'\$\{\{\s*inputs\.[^}]+\}\}[^\n]*\beval\b')

    def test_upstream_source_checkout_is_immutable_and_separate(self):
        self.assertIn('repository: qubit-ltd/rs-infra-tools', self.workflow)
        self.assertIn('ref: db14d0251a021ca62f5f37c8bb08715e41d21721', self.workflow)
        self.assertIn('path: upstream-tools', self.workflow)
        self.assertIn('path: project', self.workflow)
        self.assertIn('assets/project-bootstrap/sync.py', self.workflow)
        self.assertIn('$RS_INFRA_UPSTREAM/.infra/lib/prepare-local-path-dependencies.sh', self.workflow)

    def test_dependency_job_installs_and_runs_fixed_upstream_tool(self):
        job = self.jobs['dependency-baseline']
        self.assertIn('--rev 4c3816e1bf2366be56948832060f3a51a3417311', job)
        self.assertIn('rs-infra-dependency --project "$RS_INFRA_PROJECT_ROOT" --recursive check', job)

    def test_verify_job_runs_upstream_ci_without_duplicate_package_command(self):
        job = self.jobs['verify']
        self.assertIn('--rev "$RS_INFRA_CI_REVISION"', job)
        self.assertIn('RS_INFRA_CI_REVISION: ${{ job.workflow_sha }}', job)
        self.assertIn('"$RS_INFRA_CI_BIN" --project "$RS_INFRA_PROJECT_ROOT" check --only=verify', job)
        self.assertIn('check --only-if-enabled=style,clippy,coverage-cfg-clippy', job)
        self.assertIn('rs-infra-style.git --rev 45eef5a38c2864e3998c11c4f9a4d6d376cb2f61', job)
        self.assertNotIn('rs-infra-verify --project "$RS_INFRA_PROJECT_ROOT" run --suite package', job)
        self.assertNotIn('Run package verification', self.workflow)
        restore = job.index('Restore configured build toolchain')
        doc_test = job.index('Run documentation tests')
        self.assertLess(restore, doc_test)
        self.assertIn('install --field build_toolchain --component rust-src', job[restore:doc_test])
        self.assertNotIn('project-hook', job)

    def test_coverage_job_uses_fixed_upstream_coverage_tool(self):
        job = self.jobs['coverage']
        self.assertIn('--rev ad1fb19da9f2836c3d980ecb377f87cdf49a38da', job)
        self.assertIn('rs-infra-coverage --project "$RS_INFRA_PROJECT_ROOT" collect', job)

    def test_pages_job_uses_fixed_upstream_pages_tool(self):
        job = self.jobs['pages']
        self.assertIn('--rev f6f2d984e1e600bcdd32c266cadc162f8cdb0445', job)
        self.assertIn('rs-infra-pages --project "$RS_INFRA_PROJECT_ROOT" build', job)
        self.assertIn('rs-infra-pages --project "$RS_INFRA_PROJECT_ROOT" artifact', job)

    def test_advanced_checks_use_fixed_upstream_verification_tool(self):
        job = self.jobs['advanced-verification']
        self.assertIn('--rev c4059354231972f73fa1ad2cad896805003be92a', job)
        self.assertIn('rs-infra-verify --project "$RS_INFRA_PROJECT_ROOT" run --suite "$VERIFY_SUITE"', job)

    def test_three_platform_job_matches_installed_binary_to_upstream_fixture(self):
        job = self.jobs['tool-version-platform']
        self.assertIn('os: [ubuntu-latest, macos-latest, windows-latest]', job)
        self.assertIn('repository: ${{ job.workflow_repository }}', job)
        self.assertIn('ref: ${{ job.workflow_sha }}', job)
        self.assertIn('Match the installed planner against the repository fixture', job)
        fixture_root = ROOT / 'tests/fixtures/github-ci-v2/project'
        matrix = json.loads((fixture_root / '.infra/ci/cargo-matrix.json').read_text())
        expected = json.loads((fixture_root / 'matrix-plan.json').read_text())
        self.assertEqual(matrix['checks'][0]['os'], ['linux', 'macos', 'windows'])
        self.assertEqual([row['os'] for row in expected['include']],
                         ['ubuntu-latest', 'macos-latest', 'windows-latest'])

    def test_candidate_invokes_the_local_reusable_workflow(self):
        candidate = CANDIDATE.read_text()
        self.assertIn('uses: ./.github/workflows/github-ci-v2.yml', candidate)
        self.assertIn('python3 tests/github_ci_v2_tests.py', candidate)
        self.assertIn('needs: [contract-tests]', candidate)
        self.assertNotRegex(candidate, r'uses: \.\/.github/workflows/github-ci-v2\.yml@')
        self.assertNotIn('verify-extra-script', candidate)
        self.assertNotIn('github.workflow_sha', self.workflow)


if __name__ == '__main__':
    unittest.main()
