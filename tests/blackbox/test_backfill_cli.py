from __future__ import annotations

import hashlib
import json
from pathlib import Path
import sys
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from backfill_cli_test_support import BackfillSandbox
from cli_test_support import composer_binary


class BackfillCliBlackBoxTests(unittest.TestCase):
    def setUp(self) -> None:
        self.sandbox = BackfillSandbox()
        self.root = self.sandbox.root
        self.shopify_log = self.sandbox.shopify_log

    def tearDown(self) -> None:
        self.sandbox.close()

    def run_cli(
        self,
        *arguments: str,
        extra_environment: dict[str, str] | None = None,
    ):
        return self.sandbox.run_cli(
            composer_binary(),
            *arguments,
            extra_environment=extra_environment,
        )

    def seed_operational_history(self) -> tuple[str, str]:
        return self.sandbox.seed_operational_history()

    def git_events(self) -> list[dict[str, object]]:
        return self.sandbox.git_events()

    def assert_zero_external_side_effects(self) -> None:
        self.assertEqual(self.git_events(), [])
        self.assertFalse(self.shopify_log.exists())
        self.assertFalse((self.root / ".runtime").exists())

    def test_help_removed_surface_and_required_failures_precede_every_side_effect(self) -> None:
        help_result = self.run_cli("backfill-plan", "--help")
        self.assertEqual(help_result.returncode, 1)
        self.assertEqual(help_result.stdout, "")
        self.assertIn("flag: help requested", help_result.stderr)
        for current in ("--store", "--root", "--deploy-ref", "--cursor", "--run-id", "--apply", "--json"):
            self.assertIn(current, help_result.stderr)
        self.assertNotIn("--evidence-out", help_result.stderr)
        self.assertNotIn("--base-ref", help_result.stderr)
        self.assert_zero_external_side_effects()

        for removed in ("--evidence-out", "--base-ref"):
            result = self.run_cli("backfill-plan", removed, "retired")
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, "")
            self.assertIn("flag provided but not defined", result.stderr)
            self.assert_zero_external_side_effects()

        required_cases = (
            ((), "--store is required"),
            (("--store", "alpha-store"), "--deploy-ref is required"),
            (("--store", "alpha-store", "--deploy-ref", "deploy"), "--cursor is required"),
        )
        for arguments, expected in required_cases:
            result = self.run_cli("backfill-plan", *arguments)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, "")
            self.assertIn(expected, result.stderr)
            self.assert_zero_external_side_effects()

    def test_go_flagset_stop_bool_and_double_dash_fail_before_runtime_when_required_values_are_lost(self) -> None:
        cases = (
            ("operand", "--store", "alpha-store", "--deploy-ref", "deploy", "--cursor", "base"),
            ("-", "--store", "alpha-store", "--deploy-ref", "deploy", "--cursor", "base"),
            ("--json", "true", "--store", "alpha-store", "--deploy-ref", "deploy", "--cursor", "base"),
        )
        for arguments in cases:
            result = self.run_cli("backfill-plan", *arguments)
            self.assertEqual(result.returncode, 1)
            self.assertIn("--store is required", result.stderr)
            self.assert_zero_external_side_effects()

        removed_separator = self.run_cli(
            "backfill-plan",
            "--store",
            "alpha-store",
            "--",
            "--deploy-ref",
            "missing-deploy",
            "--",
            "--cursor",
            "missing-cursor",
            "--root",
            str(self.root / "missing-project"),
            "--json=false",
        )
        self.assertEqual(removed_separator.returncode, 1)
        self.assertNotIn("required", removed_separator.stderr)
        self.assertEqual(len(self.git_events()), 1)
        self.assertEqual(self.git_events()[0]["argv"][-2:], ["rev-parse", "HEAD"])
        self.assertFalse(self.shopify_log.exists())
        self.assertFalse((self.root / ".runtime").exists())

    def test_valid_dry_json_runs_cursor_and_semantic_plan_without_owner_or_remote_write(self) -> None:
        cursor, deploy = self.seed_operational_history()
        owner = self.root / "stores" / "alpha-store" / "templates" / "index.json"

        completed = self.run_cli(
            "backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(self.root),
            "--deploy-ref",
            deploy,
            "--cursor",
            cursor,
            "--run-id",
            "dry-cli",
            "--json",
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        report = json.loads(completed.stdout)
        self.assertEqual(report["stage"], "Shopify Theme Composer local backfill plan")
        self.assertEqual(report["store"], "alpha-store")
        self.assertEqual(report["shopify_store"], "example.myshopify.com")
        self.assertEqual(report["source_branch"], "config/alpha-store")
        self.assertEqual(report["source_commit"], deploy)
        self.assertEqual(report["cursor_ref"], cursor)
        self.assertEqual(report["cursor_commit"], cursor)
        self.assertEqual(report["deploy_ref"], deploy)
        self.assertEqual(report["commit_range"], f"{cursor}..{deploy}")
        self.assertEqual(report["head_commit"], deploy)
        self.assertFalse(report["apply"])
        self.assertFalse(report["remote_write"])
        self.assertEqual(len(report["accepted_paths"]), 1)
        self.assertIsNone(report["rejected_paths"])
        decision = report["accepted_paths"][0]
        self.assertEqual(decision["path"], "templates/index.json")
        self.assertEqual(decision["target_path"], "stores/alpha-store/templates/index.json")
        self.assertEqual(decision["semantic"]["write_action"], "written")
        self.assertEqual(report["capability"], "backfill-plan")
        self.assertEqual(report["run_id"], "dry-cli")
        self.assertEqual(report["run_root"], ".runtime/backfill-plan/alpha-store/dry-cli")
        self.assertFalse(owner.exists())
        self.assertFalse(self.shopify_log.exists())

        run_root = self.root / report["run_root"]
        persisted = run_root / "reports" / "backfill-plan.json"
        manifest_path = run_root / "run-manifest.json"
        self.assertTrue(persisted.is_file())
        self.assertTrue(manifest_path.is_file())
        persisted_bytes = persisted.read_bytes()
        persisted_report = json.loads(persisted_bytes)
        self.assertEqual(persisted_report["accepted_paths"], report["accepted_paths"])
        manifest = json.loads(manifest_path.read_bytes())
        self.assertEqual(manifest["status"], "succeeded")
        artifact = next(item for item in manifest["artifacts"] if item["path"] == "reports/backfill-plan.json")
        self.assertEqual(artifact["sha256"], hashlib.sha256(persisted_bytes).hexdigest())
        self.assertEqual(artifact["size_bytes"], len(persisted_bytes))

        remote_verbs = {"fetch", "pull", "push", "clone", "remote"}
        for event in self.git_events():
            argv = event["argv"]
            self.assertFalse(remote_verbs.intersection(argv), argv)

    def test_valid_dry_human_summary_uses_current_runtime_trace_only(self) -> None:
        cursor, deploy = self.seed_operational_history()
        completed = self.run_cli(
            "backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(self.root),
            "--deploy-ref",
            deploy,
            "--cursor",
            cursor,
            "--run-id",
            "human-cli",
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        self.assertEqual(
            completed.stdout,
            (
                "backfill plan for alpha-store: "
                f"range={cursor}..{deploy} accepted=1 rejected=0 "
                "apply=false remote_write=false\n"
                "runtime run: .runtime/backfill-plan/alpha-store/human-cli\n"
            ),
        )
        self.assertNotIn("evidence finalize", completed.stdout)
        self.assertFalse(self.shopify_log.exists())
        self.assertFalse(
            (self.root / "stores" / "alpha-store" / "templates" / "index.json").exists()
        )

    def test_direct_locale_dry_uses_frozen_local_clone_and_post_plan_source_gate(self) -> None:
        cursor, deploy = self.sandbox.seed_locale_operational_history()
        owner = self.root / "overlays" / "locales" / "en.default.json"
        owner_before = owner.read_bytes()
        completed = self.run_cli(
            "backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(self.root),
            "--deploy-ref",
            deploy,
            "--cursor",
            cursor,
            "--run-id",
            "locale-cli",
            "--json",
            extra_environment={
                "BACKFILL_FAKE_GIT_SUCCESS_STDERR_MATCH": "--porcelain=v1",
            },
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        report = json.loads(completed.stdout)
        self.assertEqual(len(report["accepted_paths"]), 1)
        decision = report["accepted_paths"][0]
        self.assertEqual(decision["path"], "locales/en.default.json")
        self.assertEqual(
            decision["target_path"], "overlays/locales/en.default.json"
        )
        self.assertEqual(decision["semantic"]["write_action"], "written")
        self.assertEqual(owner.read_bytes(), owner_before)
        self.assertFalse(self.shopify_log.exists())

        events = self.git_events()
        clones = [event for event in events if "clone" in event["argv"]]
        self.assertEqual(len(clones), 1)
        clone_argv = clones[0]["argv"]
        self.assertIn("--shared", clone_argv)
        self.assertIn("--no-checkout", clone_argv)
        self.assertEqual(clone_argv[-2], str(self.root))
        frozen_root = Path(clone_argv[-1])
        self.assertFalse(frozen_root.parent.exists())
        self.assertTrue(
            any(
                event["argv"][-5:]
                == ["status", "--porcelain=v1", "-z", "--untracked-files=all", "--"]
                for event in events
            )
        )
        for event in events:
            self.assertFalse({"fetch", "pull", "push", "remote"}.intersection(event["argv"]))

    def test_apply_is_not_reported_as_success_before_local_apply_slice(self) -> None:
        cursor, deploy = self.seed_operational_history()
        completed = self.run_cli(
            "backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(self.root),
            "--deploy-ref",
            deploy,
            "--cursor",
            cursor,
            "--apply",
            "--json",
        )

        self.assertEqual(completed.returncode, 1)
        self.assertEqual(completed.stdout, "")
        self.assertIn("requires the local apply capability", completed.stderr)
        self.assertEqual(self.git_events(), [])
        self.assertFalse(self.shopify_log.exists())
        self.assertFalse((self.root / ".runtime").exists())

    def test_git_failure_after_runtime_creation_finalizes_failed_report_and_preserves_exit(self) -> None:
        cursor, deploy = self.seed_operational_history()
        failure_match = f"{cursor}^{{commit}}"
        completed = self.run_cli(
            "backfill-plan",
            "--store",
            "alpha-store",
            "--root",
            str(self.root),
            "--deploy-ref",
            deploy,
            "--cursor",
            cursor,
            "--run-id",
            "failed-cli",
            "--json",
            extra_environment={
                "BACKFILL_FAKE_GIT_FAIL_MATCH": failure_match,
                "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
            },
        )

        self.assertEqual(completed.returncode, 23)
        self.assertIn("resolve backfill cursor", completed.stderr)
        report = json.loads(completed.stdout)
        self.assertEqual(report["stage"], "")
        self.assertEqual(report["store"], "alpha-store")
        self.assertIsNone(report["accepted_paths"])
        self.assertIsNone(report["rejected_paths"])
        self.assertIsNone(report["semantic_diff_summary"])
        self.assertEqual(report["run_root"], ".runtime/backfill-plan/alpha-store/failed-cli")
        persisted = self.root / report["run_root"] / "reports" / "backfill-plan.json"
        manifest_path = self.root / report["run_root"] / "run-manifest.json"
        self.assertTrue(persisted.is_file())
        manifest = json.loads(manifest_path.read_bytes())
        self.assertEqual(manifest["status"], "failed")
        self.assertFalse(self.shopify_log.exists())
        self.assertFalse((self.root / "stores" / "alpha-store" / "templates" / "index.json").exists())


if __name__ == "__main__":
    unittest.main()
