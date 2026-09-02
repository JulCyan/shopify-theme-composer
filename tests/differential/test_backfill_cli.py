from __future__ import annotations

import copy
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from backfill_cli_test_support import BackfillSandbox
from cli_test_support import composer_binary


AUDIT_BASELINE = "6fae358a6dcecb51dbc77ae775e2bf3fa665b850"
AUDITED_ORACLE_SHA256 = (
    "6e0536a8a4f4d3d3b2baf0ab1dd94ee25b09dc33e1e34d5a19888458d5a4770b"
)
AUDITED_SOURCE_FILES = {
    "cmd/shopify-theme/main.go": (
        "bd313bfffa30a1e3606b96a4b44d42eb330682e4129c0e405f9cd44c6cf5fd12"
    ),
    "internal/backfillplan/backfillplan.go": (
        "67eaa926dc3dae2544747d3c8e9da4c925299cc9ae707b8c23af55b1d42e161d"
    ),
}
COMMON_CANNOT_CLAIM = [
    "Backfill automation does not push or open a PR",
    "Backfill cursor is not advanced",
    "Deploy branch is not updated",
    "Live theme is not changed",
    "Remote theme changes outside the declared commit range are not processed",
]
NEUTRAL_FIXED_ROLLOUT_CLAIM = "all configured store rollouts have not been completed"
RUNTIME_CANNOT_CLAIM = [
    "Shopify remote state was not read back by this local run"
]


class BackfillCliDifferentialTests(unittest.TestCase):
    maxDiff = None

    def setUp(self) -> None:
        oracle_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_ORACLE")
        source_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_SOURCE")
        if oracle_value is None or source_value is None:
            self.skipTest(
                "audited Go oracle/source are unset; optional exact-baseline "
                f"backfill CLI {AUDIT_BASELINE} differential is skipped"
            )

        oracle = Path(oracle_value)
        mode = oracle.lstat().st_mode if oracle.exists() else 0
        if not stat.S_ISREG(mode) or not os.access(oracle, os.X_OK):
            self.fail("audited Go backfill CLI oracle must be an executable regular file")
        if hashlib.sha256(oracle.read_bytes()).hexdigest() != AUDITED_ORACLE_SHA256:
            self.fail("audited Go backfill CLI oracle SHA-256 drifted")
        self.oracle = oracle.resolve()

        source = Path(source_value).resolve()
        for relative, expected in AUDITED_SOURCE_FILES.items():
            candidate = source / relative
            if not candidate.is_file():
                self.fail("audited backfill CLI source locator is unavailable")
            if hashlib.sha256(candidate.read_bytes()).hexdigest() != expected:
                self.fail("audited backfill CLI source locator drifted")
        if (source / ".git").exists():
            head = subprocess.run(
                ["git", "-C", str(source), "rev-parse", "HEAD"],
                check=False,
                capture_output=True,
                text=True,
            )
            if head.returncode != 0 or head.stdout.strip() != AUDIT_BASELINE:
                self.fail("audited Go backfill CLI source SHA drifted")

        self.rust = BackfillSandbox()
        self.reference = BackfillSandbox()
        rust_history = self.rust.seed_operational_history()
        reference_history = self.reference.seed_operational_history()
        self.assertEqual(rust_history, reference_history)
        self.cursor, self.deploy = rust_history

    def tearDown(self) -> None:
        if hasattr(self, "rust"):
            self.rust.close()
        if hasattr(self, "reference"):
            self.reference.close()

    def test_valid_dry_report_runtime_and_child_trace_match(self) -> None:
        run_id = "backfill-cli-dry-differential"
        rust = self.run_dry(self.rust, composer_binary(), run_id)
        reference = self.run_dry(self.reference, self.oracle, run_id)

        self.assertEqual(reference.returncode, 0, "frozen Go dry oracle failed")
        self.assertEqual(rust.returncode, 0, "Rust dry backfill command failed")
        self.assertEqual(reference.stderr, "")
        self.assertEqual(rust.stderr, "")
        self.assertTrue(reference.stdout.endswith("\n"))
        self.assertTrue(rust.stdout.endswith("\n"))

        rust_stdout = normalize_report(json.loads(rust.stdout), rust_side=True)
        reference_stdout = normalize_report(
            json.loads(reference.stdout), rust_side=False
        )
        self.assertEqual(rust_stdout, reference_stdout)

        rust_report, rust_manifest = load_and_validate_runtime(self, self.rust, run_id)
        reference_report, reference_manifest = load_and_validate_runtime(
            self, self.reference, run_id
        )
        self.assertEqual(
            normalize_report(rust_report, rust_side=True),
            normalize_report(reference_report, rust_side=False),
        )
        self.assertEqual(rust_manifest, reference_manifest)
        self.assertEqual(
            normalize_git_events(self.rust.git_events(), self.rust.root),
            normalize_git_events(self.reference.git_events(), self.reference.root),
        )
        self.assertFalse(self.rust.shopify_log.exists())
        self.assertFalse(self.reference.shopify_log.exists())
        self.assertFalse(
            (self.rust.root / "stores/alpha-store/templates/index.json").exists()
        )
        self.assertFalse(
            (self.reference.root / "stores/alpha-store/templates/index.json").exists()
        )

    def test_cursor_child_failure_preserves_exit_and_failure_finalization(self) -> None:
        run_id = "backfill-cli-failure-differential"
        failure_environment = {
            "BACKFILL_FAKE_GIT_FAIL_MATCH": f"{self.cursor}^{{commit}}",
            "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
        }
        rust = self.run_dry(
            self.rust,
            composer_binary(),
            run_id,
            extra_environment=failure_environment,
        )
        reference = self.run_dry(
            self.reference,
            self.oracle,
            run_id,
            extra_environment=failure_environment,
        )

        self.assertEqual(reference.returncode, 23)
        self.assertEqual(rust.returncode, 23)
        self.assertIn("resolve backfill cursor", reference.stderr)
        self.assertIn("resolve backfill cursor", rust.stderr)
        self.assertEqual(reference.stderr.count("\n"), 1)
        self.assertEqual(rust.stderr.count("\n"), 1)

        self.assertEqual(
            normalize_report(json.loads(rust.stdout), rust_side=True),
            normalize_report(json.loads(reference.stdout), rust_side=False),
        )
        rust_report, rust_manifest = load_and_validate_runtime(
            self, self.rust, run_id, expected_error="resolve backfill cursor"
        )
        reference_report, reference_manifest = load_and_validate_runtime(
            self,
            self.reference,
            run_id,
            expected_error="resolve backfill cursor",
        )
        self.assertEqual(
            normalize_report(rust_report, rust_side=True),
            normalize_report(reference_report, rust_side=False),
        )
        self.assertEqual(rust_manifest, reference_manifest)
        self.assertEqual(
            normalize_git_events(self.rust.git_events(), self.rust.root),
            normalize_git_events(self.reference.git_events(), self.reference.root),
        )
        self.assertFalse(self.rust.shopify_log.exists())
        self.assertFalse(self.reference.shopify_log.exists())

    def test_direct_locale_frozen_clone_and_post_plan_gate_match(self) -> None:
        rust = BackfillSandbox()
        reference = BackfillSandbox()
        try:
            rust_history = rust.seed_locale_operational_history()
            reference_history = reference.seed_locale_operational_history()
            self.assertEqual(rust_history, reference_history)
            cursor, deploy = rust_history
            run_id = "backfill-cli-locale-differential"
            success_diagnostic = {
                "BACKFILL_FAKE_GIT_SUCCESS_STDERR_MATCH": "--porcelain=v1",
            }
            rust_result = self.run_dry(
                rust,
                composer_binary(),
                run_id,
                extra_environment=success_diagnostic,
                cursor=cursor,
                deploy=deploy,
            )
            reference_result = self.run_dry(
                reference,
                self.oracle,
                run_id,
                extra_environment=success_diagnostic,
                cursor=cursor,
                deploy=deploy,
            )

            self.assertEqual(rust_result.returncode, 0, rust_result.stderr)
            self.assertEqual(reference_result.returncode, 0, reference_result.stderr)
            self.assertEqual(rust_result.stderr, "")
            self.assertEqual(reference_result.stderr, "")
            self.assertEqual(
                normalize_report(json.loads(rust_result.stdout), rust_side=True),
                normalize_report(
                    json.loads(reference_result.stdout), rust_side=False
                ),
            )
            rust_report, rust_manifest = load_and_validate_runtime(self, rust, run_id)
            reference_report, reference_manifest = load_and_validate_runtime(
                self, reference, run_id
            )
            self.assertEqual(
                normalize_report(rust_report, rust_side=True),
                normalize_report(reference_report, rust_side=False),
            )
            self.assertEqual(rust_manifest, reference_manifest)
            self.assertEqual(
                normalize_git_events(rust.git_events(), rust.root),
                normalize_git_events(reference.git_events(), reference.root),
            )
            for sandbox in (rust, reference):
                owner = sandbox.root / "overlays/locales/en.default.json"
                self.assertEqual(owner.read_bytes(), b'{"heading":"Current"}\n')
                self.assertFalse(sandbox.shopify_log.exists())
        finally:
            rust.close()
            reference.close()

    def test_direct_locale_post_plan_status_failure_preserves_exit_and_report(self) -> None:
        rust = BackfillSandbox()
        reference = BackfillSandbox()
        try:
            rust_history = rust.seed_locale_operational_history()
            reference_history = reference.seed_locale_operational_history()
            self.assertEqual(rust_history, reference_history)
            cursor, deploy = rust_history
            run_id = "backfill-cli-locale-status-failure"
            failure_environment = {
                "BACKFILL_FAKE_GIT_FAIL_MATCH": "--porcelain=v1",
                "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
            }
            rust_result = self.run_dry(
                rust,
                composer_binary(),
                run_id,
                extra_environment=failure_environment,
                cursor=cursor,
                deploy=deploy,
            )
            reference_result = self.run_dry(
                reference,
                self.oracle,
                run_id,
                extra_environment=failure_environment,
                cursor=cursor,
                deploy=deploy,
            )

            self.assertEqual(rust_result.returncode, 23)
            self.assertEqual(reference_result.returncode, 23)
            self.assertIn(
                "inspect locale backfill worktree paths", rust_result.stderr
            )
            self.assertIn(
                "inspect locale backfill worktree paths", reference_result.stderr
            )
            self.assertEqual(
                normalize_report(json.loads(rust_result.stdout), rust_side=True),
                normalize_report(
                    json.loads(reference_result.stdout), rust_side=False
                ),
            )
            rust_report, rust_manifest = load_and_validate_runtime(
                self,
                rust,
                run_id,
                expected_error="inspect locale backfill worktree paths",
            )
            reference_report, reference_manifest = load_and_validate_runtime(
                self,
                reference,
                run_id,
                expected_error="inspect locale backfill worktree paths",
            )
            self.assertEqual(
                normalize_report(rust_report, rust_side=True),
                normalize_report(reference_report, rust_side=False),
            )
            self.assertEqual(rust_manifest, reference_manifest)
            self.assertEqual(
                normalize_git_events(rust.git_events(), rust.root),
                normalize_git_events(reference.git_events(), reference.root),
            )
        finally:
            rust.close()
            reference.close()

    def test_multi_write_apply_report_patch_stdin_and_modes_match(self) -> None:
        rust = BackfillSandbox()
        reference = BackfillSandbox()
        try:
            rust_history = rust.seed_multi_write_operational_history()
            reference_history = reference.seed_multi_write_operational_history()
            self.assertEqual(rust_history, reference_history)
            cursor, deploy = rust_history
            run_id = "backfill-cli-apply-multi-differential"
            rust_result = self.run_apply(
                rust, composer_binary(), run_id, cursor=cursor, deploy=deploy
            )
            reference_result = self.run_apply(
                reference, self.oracle, run_id, cursor=cursor, deploy=deploy
            )

            self.assertEqual(rust_result.returncode, 0, rust_result.stderr)
            self.assertEqual(reference_result.returncode, 0, reference_result.stderr)
            self.assertEqual(
                normalize_report(json.loads(rust_result.stdout), rust_side=True),
                normalize_report(
                    json.loads(reference_result.stdout), rust_side=False
                ),
            )
            rust_report, rust_manifest = load_and_validate_runtime(self, rust, run_id)
            reference_report, reference_manifest = load_and_validate_runtime(
                self, reference, run_id
            )
            self.assertEqual(
                normalize_report(rust_report, rust_side=True),
                normalize_report(reference_report, rust_side=False),
            )
            self.assertEqual(rust_manifest, reference_manifest)
            self.assertEqual(
                normalize_git_events(rust.git_events(), rust.root),
                normalize_git_events(reference.git_events(), reference.root),
            )
            for relative in (
                "stores/alpha-store/sections/header-group.json",
                "stores/alpha-store/templates/index.json",
            ):
                rust_owner = rust.root / relative
                reference_owner = reference.root / relative
                self.assertEqual(rust_owner.read_bytes(), reference_owner.read_bytes())
                self.assertEqual(
                    stat.S_IMODE(rust_owner.stat().st_mode),
                    stat.S_IMODE(reference_owner.stat().st_mode),
                )
        finally:
            rust.close()
            reference.close()

    def test_noop_apply_private_tree_sequence_matches_without_final_apply(self) -> None:
        rust = BackfillSandbox()
        reference = BackfillSandbox()
        try:
            rust_history = rust.seed_noop_operational_history()
            reference_history = reference.seed_noop_operational_history()
            self.assertEqual(rust_history, reference_history)
            cursor, deploy = rust_history
            run_id = "backfill-cli-apply-noop-differential"
            rust_result = self.run_apply(
                rust, composer_binary(), run_id, cursor=cursor, deploy=deploy
            )
            reference_result = self.run_apply(
                reference, self.oracle, run_id, cursor=cursor, deploy=deploy
            )

            self.assertEqual(rust_result.returncode, 0, rust_result.stderr)
            self.assertEqual(reference_result.returncode, 0, reference_result.stderr)
            self.assertEqual(
                normalize_report(json.loads(rust_result.stdout), rust_side=True),
                normalize_report(
                    json.loads(reference_result.stdout), rust_side=False
                ),
            )
            self.assertEqual(
                normalize_git_events(rust.git_events(), rust.root),
                normalize_git_events(reference.git_events(), reference.root),
            )
            rust_events = rust.git_events()
            self.assertFalse(any("apply" in event["argv"] for event in rust_events))
            self.assertEqual(
                (rust.root / "stores/alpha-store/templates/index.json").read_bytes(),
                (reference.root / "stores/alpha-store/templates/index.json").read_bytes(),
            )
        finally:
            rust.close()
            reference.close()

    def test_unknown_provenance_apply_blocker_and_zero_private_worktree_match(self) -> None:
        rust = BackfillSandbox()
        reference = BackfillSandbox()
        try:
            rust_history = rust.seed_mixed_unknown_history()
            reference_history = reference.seed_mixed_unknown_history()
            self.assertEqual(rust_history, reference_history)
            cursor, deploy = rust_history
            run_id = "backfill-cli-apply-blocked-differential"
            rust_result = self.run_apply(
                rust, composer_binary(), run_id, cursor=cursor, deploy=deploy
            )
            reference_result = self.run_apply(
                reference, self.oracle, run_id, cursor=cursor, deploy=deploy
            )

            self.assertEqual(rust_result.returncode, 1)
            self.assertEqual(reference_result.returncode, 1)
            self.assertIn("unknown provenance routine JSON", rust_result.stderr)
            self.assertIn("unknown provenance routine JSON", reference_result.stderr)
            self.assertEqual(
                normalize_report(json.loads(rust_result.stdout), rust_side=True),
                normalize_report(
                    json.loads(reference_result.stdout), rust_side=False
                ),
            )
            rust_report, rust_manifest = load_and_validate_runtime(
                self,
                rust,
                run_id,
                expected_error="unknown provenance routine JSON",
            )
            reference_report, reference_manifest = load_and_validate_runtime(
                self,
                reference,
                run_id,
                expected_error="unknown provenance routine JSON",
            )
            self.assertEqual(
                normalize_report(rust_report, rust_side=True),
                normalize_report(reference_report, rust_side=False),
            )
            self.assertEqual(rust_manifest, reference_manifest)
            self.assertEqual(
                normalize_git_events(rust.git_events(), rust.root),
                normalize_git_events(reference.git_events(), reference.root),
            )
            self.assertFalse(
                any("worktree" in event["argv"] for event in rust.git_events())
            )
        finally:
            rust.close()
            reference.close()

    def test_apply_child_exit_and_failed_runtime_match_with_identical_patch_stdin(self) -> None:
        run_id = "backfill-cli-apply-failure-differential"
        failure_environment = {
            "BACKFILL_FAKE_GIT_FAIL_MATCH": "--whitespace=nowarn",
            "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
        }
        rust = self.run_apply(
            self.rust,
            composer_binary(),
            run_id,
            extra_environment=failure_environment,
        )
        reference = self.run_apply(
            self.reference,
            self.oracle,
            run_id,
            extra_environment=failure_environment,
        )

        self.assertEqual(rust.returncode, 23)
        self.assertEqual(reference.returncode, 23)
        self.assertEqual(
            normalize_report(json.loads(rust.stdout), rust_side=True),
            normalize_report(json.loads(reference.stdout), rust_side=False),
        )
        rust_report, rust_manifest = load_and_validate_runtime(
            self,
            self.rust,
            run_id,
            expected_error="status 23",
        )
        reference_report, reference_manifest = load_and_validate_runtime(
            self,
            self.reference,
            run_id,
            expected_error="status 23",
        )
        self.assertEqual(
            normalize_report(rust_report, rust_side=True),
            normalize_report(reference_report, rust_side=False),
        )
        self.assertEqual(rust_manifest, reference_manifest)
        self.assertEqual(
            normalize_git_events(self.rust.git_events(), self.rust.root),
            normalize_git_events(self.reference.git_events(), self.reference.root),
        )

    def test_post_patch_preimage_drift_stops_final_apply_in_both(self) -> None:
        run_id = "backfill-cli-final-preimage-drift-differential"
        mutation = {
            "BACKFILL_FAKE_GIT_AFTER_SUCCESS_MATCH": "remove",
            "BACKFILL_FAKE_GIT_MUTATE_RELATIVE": (
                "stores/alpha-store/templates/index.json"
            ),
        }
        rust = self.run_apply(
            self.rust,
            composer_binary(),
            run_id,
            extra_environment=mutation,
        )
        reference = self.run_apply(
            self.reference,
            self.oracle,
            run_id,
            extra_environment=mutation,
        )

        self.assertEqual(rust.returncode, 1)
        self.assertEqual(reference.returncode, 1)
        self.assertIn("changed after backfill prepare", rust.stderr)
        self.assertIn("changed after backfill prepare", reference.stderr)
        self.assertEqual(
            normalize_report(json.loads(rust.stdout), rust_side=True),
            normalize_report(json.loads(reference.stdout), rust_side=False),
        )
        rust_report, rust_manifest = load_and_validate_runtime(
            self,
            self.rust,
            run_id,
            expected_error="changed after backfill prepare",
        )
        reference_report, reference_manifest = load_and_validate_runtime(
            self,
            self.reference,
            run_id,
            expected_error="changed after backfill prepare",
        )
        self.assertEqual(
            normalize_report(rust_report, rust_side=True),
            normalize_report(reference_report, rust_side=False),
        )
        self.assertEqual(rust_manifest, reference_manifest)
        self.assertEqual(
            normalize_git_events(self.rust.git_events(), self.rust.root),
            normalize_git_events(self.reference.git_events(), self.reference.root),
        )
        self.assertEqual(
            (self.rust.root / "stores/alpha-store/templates/index.json").read_bytes(),
            (
                self.reference.root / "stores/alpha-store/templates/index.json"
            ).read_bytes(),
        )

    def test_private_worktree_cleanup_failure_residue_and_evidence_match(self) -> None:
        run_id = "backfill-cli-cleanup-failure-differential"
        raw_sentinel = "untrusted-cleanup-output-sentinel"
        failure = {
            "BACKFILL_FAKE_GIT_FAIL_MATCH": "remove",
            "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
            "BACKFILL_FAKE_GIT_FAIL_OUTPUT": raw_sentinel,
        }
        rust = self.run_apply(
            self.rust,
            composer_binary(),
            run_id,
            extra_environment=failure,
        )
        reference = self.run_apply(
            self.reference,
            self.oracle,
            run_id,
            extra_environment=failure,
        )

        self.assertEqual(rust.returncode, 23)
        self.assertEqual(reference.returncode, 23)
        self.assertIn("cleanup failed", rust.stderr)
        self.assertIn("cleanup failed", reference.stderr)
        self.assertNotIn(raw_sentinel, rust.stderr)
        self.assertNotIn(raw_sentinel, rust.stdout)
        self.assertIn(raw_sentinel, reference.stderr)
        self.assertEqual(
            normalize_report(json.loads(rust.stdout), rust_side=True),
            normalize_report(json.loads(reference.stdout), rust_side=False),
        )
        rust_report, rust_manifest = load_and_validate_runtime(
            self,
            self.rust,
            run_id,
            expected_error="cleanup failed",
        )
        reference_report, reference_manifest = load_and_validate_runtime(
            self,
            self.reference,
            run_id,
            expected_error="cleanup failed",
        )
        self.assertEqual(
            normalize_report(rust_report, rust_side=True),
            normalize_report(reference_report, rust_side=False),
        )
        self.assertEqual(rust_manifest, reference_manifest)
        rust_manifest_raw = (
            self.rust.root
            / ".runtime/backfill-plan/alpha-store"
            / run_id
            / "run-manifest.json"
        ).read_text(encoding="utf-8")
        reference_manifest_raw = (
            self.reference.root
            / ".runtime/backfill-plan/alpha-store"
            / run_id
            / "run-manifest.json"
        ).read_text(encoding="utf-8")
        self.assertNotIn(raw_sentinel, rust_manifest_raw)
        self.assertIn(raw_sentinel, reference_manifest_raw)
        self.assertEqual(
            normalize_git_events(self.rust.git_events(), self.rust.root),
            normalize_git_events(self.reference.git_events(), self.reference.root),
        )
        for sandbox in (self.rust, self.reference):
            retained = list(
                sandbox.root.parent.glob(".project-backfill-transaction-*")
            )
            self.assertEqual(len(retained), 1)
            self.assertTrue((retained[0] / "worktree").is_dir())
            self.assertFalse(
                (sandbox.root / "stores/alpha-store/templates/index.json").exists()
            )
            self.assertFalse(
                any("apply" in event["argv"] for event in sandbox.git_events())
            )

    def test_deferred_locale_skips_frozen_materialization_and_post_gate_in_both(self) -> None:
        rust = BackfillSandbox()
        reference = BackfillSandbox()
        try:
            rust_history = rust.seed_deferred_locale_history()
            reference_history = reference.seed_deferred_locale_history()
            self.assertEqual(rust_history, reference_history)
            cursor, deploy = rust_history
            run_id = "backfill-cli-deferred-locale-differential"
            failure = {
                "BACKFILL_FAKE_GIT_FAIL_MATCH": "--porcelain=v1",
                "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
            }
            rust_result = self.run_dry(
                rust,
                composer_binary(),
                run_id,
                extra_environment=failure,
                cursor=cursor,
                deploy=deploy,
            )
            reference_result = self.run_dry(
                reference,
                self.oracle,
                run_id,
                extra_environment=failure,
                cursor=cursor,
                deploy=deploy,
            )

            self.assertEqual(rust_result.returncode, 0, rust_result.stderr)
            self.assertEqual(reference_result.returncode, 0, reference_result.stderr)
            self.assertEqual(
                normalize_report(json.loads(rust_result.stdout), rust_side=True),
                normalize_report(
                    json.loads(reference_result.stdout), rust_side=False
                ),
            )
            rust_report, rust_manifest = load_and_validate_runtime(self, rust, run_id)
            reference_report, reference_manifest = load_and_validate_runtime(
                self, reference, run_id
            )
            self.assertEqual(
                normalize_report(rust_report, rust_side=True),
                normalize_report(reference_report, rust_side=False),
            )
            self.assertEqual(rust_manifest, reference_manifest)
            self.assertEqual(
                normalize_git_events(rust.git_events(), rust.root),
                normalize_git_events(reference.git_events(), reference.root),
            )
            self.assertFalse(any("clone" in event["argv"] for event in rust.git_events()))
            self.assertFalse(
                any("--porcelain=v1" in event["argv"] for event in rust.git_events())
            )
        finally:
            rust.close()
            reference.close()

    def test_locale_post_apply_unexpected_residue_failure_matches(self) -> None:
        rust = BackfillSandbox()
        reference = BackfillSandbox()
        try:
            rust_history = rust.seed_locale_operational_history()
            reference_history = reference.seed_locale_operational_history()
            self.assertEqual(rust_history, reference_history)
            cursor, deploy = rust_history
            run_id = "backfill-cli-apply-locale-residue-differential"
            mutation = {
                "BACKFILL_FAKE_GIT_AFTER_SUCCESS_MATCH": "--whitespace=nowarn",
                "BACKFILL_FAKE_GIT_MUTATE_RELATIVE": (
                    "stores/alpha-store/templates/unexpected.json"
                ),
            }
            rust_result = self.run_apply(
                rust,
                composer_binary(),
                run_id,
                extra_environment=mutation,
                cursor=cursor,
                deploy=deploy,
            )
            reference_result = self.run_apply(
                reference,
                self.oracle,
                run_id,
                extra_environment=mutation,
                cursor=cursor,
                deploy=deploy,
            )

            self.assertEqual(rust_result.returncode, 1)
            self.assertEqual(reference_result.returncode, 1)
            self.assertIn("worktree changes do not match planned writes", rust_result.stderr)
            self.assertIn(
                "worktree changes do not match planned writes",
                reference_result.stderr,
            )
            self.assertEqual(
                normalize_report(json.loads(rust_result.stdout), rust_side=True),
                normalize_report(
                    json.loads(reference_result.stdout), rust_side=False
                ),
            )
            rust_report, rust_manifest = load_and_validate_runtime(
                self,
                rust,
                run_id,
                expected_error="worktree changes do not match planned writes",
            )
            reference_report, reference_manifest = load_and_validate_runtime(
                self,
                reference,
                run_id,
                expected_error="worktree changes do not match planned writes",
            )
            self.assertEqual(
                normalize_report(rust_report, rust_side=True),
                normalize_report(reference_report, rust_side=False),
            )
            self.assertEqual(rust_manifest, reference_manifest)
            self.assertEqual(
                normalize_git_events(rust.git_events(), rust.root),
                normalize_git_events(reference.git_events(), reference.root),
            )
            for relative in (
                "overlays/locales/en.default.json",
                "stores/alpha-store/templates/unexpected.json",
            ):
                self.assertEqual(
                    (rust.root / relative).read_bytes(),
                    (reference.root / relative).read_bytes(),
                )
        finally:
            rust.close()
            reference.close()

    def run_dry(
        self,
        sandbox: BackfillSandbox,
        binary: Path,
        run_id: str,
        *,
        extra_environment: dict[str, str] | None = None,
        cursor: str | None = None,
        deploy: str | None = None,
    ):
        cursor = self.cursor if cursor is None else cursor
        deploy = self.deploy if deploy is None else deploy
        return sandbox.run_cli(
            binary,
            "backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(sandbox.root),
            "--deploy-ref",
            deploy,
            "--cursor",
            cursor,
            "--run-id",
            run_id,
            "--json",
            extra_environment=extra_environment,
        )

    def run_apply(
        self,
        sandbox: BackfillSandbox,
        binary: Path,
        run_id: str,
        *,
        extra_environment: dict[str, str] | None = None,
        cursor: str | None = None,
        deploy: str | None = None,
    ):
        cursor = self.cursor if cursor is None else cursor
        deploy = self.deploy if deploy is None else deploy
        return sandbox.run_cli(
            binary,
            "backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(sandbox.root),
            "--deploy-ref",
            deploy,
            "--cursor",
            cursor,
            "--run-id",
            run_id,
            "--apply",
            "--json",
            extra_environment=extra_environment,
        )


def normalize_report(report: dict[str, object], *, rust_side: bool) -> dict[str, object]:
    normalized = copy.deepcopy(report)
    normalized.pop("evidence_finalize", None)
    stage = normalized.get("stage")
    if stage:
        if rust_side and stage != "Shopify Theme Composer local backfill plan":
            raise AssertionError("Rust backfill stage drifted")
        normalized["stage"] = "<product-stage>"

    claims = normalized.get("cannot_claim")
    if claims is not None:
        if not isinstance(claims, list) or claims[:5] != COMMON_CANNOT_CLAIM:
            raise AssertionError("backfill Cannot Claim common prefix drifted")
        if len(claims) != 6:
            raise AssertionError("backfill Cannot Claim count drifted")
        if rust_side and claims[5] != NEUTRAL_FIXED_ROLLOUT_CLAIM:
            raise AssertionError("Rust neutral rollout limitation drifted")
        claims[5] = "<fixed-rollout-limitation>"
    return normalized


def load_and_validate_runtime(
    case: unittest.TestCase,
    sandbox: BackfillSandbox,
    run_id: str,
    *,
    expected_error: str | None = None,
) -> tuple[dict[str, object], dict[str, object]]:
    runtime_root = sandbox.root / ".runtime" / "backfill-plan" / "alpha-store" / run_id
    report_path = runtime_root / "reports" / "backfill-plan.json"
    manifest_path = runtime_root / "run-manifest.json"
    report_bytes = report_path.read_bytes()
    case.assertTrue(report_bytes.endswith(b"\n"))
    manifest = json.loads(manifest_path.read_bytes())
    case.assertEqual(manifest["cannot_claim"], RUNTIME_CANNOT_CLAIM)
    case.assertEqual(len(manifest["artifacts"]), 1)
    artifact = manifest["artifacts"][0]
    case.assertEqual(artifact["path"], "reports/backfill-plan.json")
    case.assertEqual(artifact["sha256"], hashlib.sha256(report_bytes).hexdigest())
    case.assertEqual(artifact["size_bytes"], len(report_bytes))

    normalized_manifest = copy.deepcopy(manifest)
    for field in ("created_at", "completed_at"):
        case.assertIsInstance(normalized_manifest[field], str)
        case.assertNotEqual(normalized_manifest[field], "")
        normalized_manifest[field] = "<timestamp>"
    normalized_manifest["artifacts"][0]["sha256"] = "<report-sha256>"
    normalized_manifest["artifacts"][0]["size_bytes"] = "<report-size>"
    error = normalized_manifest.get("error")
    if error is not None:
        case.assertIsNotNone(expected_error)
        case.assertIn(expected_error, error)
        normalized_manifest["error"] = "<safe-process-error>"
    else:
        case.assertIsNone(expected_error)
    return json.loads(report_bytes), normalized_manifest


def normalize_git_events(
    events: list[dict[str, object]], root: Path
) -> list[dict[str, object]]:
    normalized = copy.deepcopy(events)
    root_text = str(root)
    frozen_roots = []
    transaction_roots = []
    for event in normalized:
        argv = event.get("argv")
        if isinstance(argv, list) and "clone" in argv:
            frozen_roots.append(str(argv[-1]))
        if (
            isinstance(argv, list)
            and len(argv) >= 2
            and "worktree" in argv
            and "add" in argv
        ):
            transaction_roots.append(str(argv[-2]))
    if len(frozen_roots) > 1:
        raise AssertionError("backfill Git trace contains multiple frozen clones")
    if len(transaction_roots) > 1:
        raise AssertionError("backfill Git trace contains multiple private worktrees")

    def normalize_path(value: object) -> object:
        if not isinstance(value, str):
            return value
        value = value.replace(root_text, "<ROOT>")
        for frozen_root in frozen_roots:
            value = value.replace(frozen_root, "<FROZEN>")
        for transaction_root in transaction_roots:
            value = value.replace(transaction_root, "<TRANSACTION>")
        return value

    for event in normalized:
        if event.get("cwd") != root_text:
            raise AssertionError("backfill Git child cwd escaped the project root")
        event["cwd"] = "<ROOT>"
        argv = event.get("argv")
        if not isinstance(argv, list):
            raise AssertionError("backfill Git child argv is not a list")
        event["argv"] = [normalize_path(value) for value in argv]
    return normalized


if __name__ == "__main__":
    unittest.main()
