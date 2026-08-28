from __future__ import annotations

import hashlib
import json
import os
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

    def run_apply(
        self,
        cursor: str,
        deploy: str,
        run_id: str,
        *,
        extra_environment: dict[str, str] | None = None,
    ):
        return self.run_cli(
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
            run_id,
            "--apply",
            "--json",
            extra_environment=extra_environment,
        )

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

    def test_apply_writes_multi_owner_batch_with_binary_patch_stdin_and_modes(self) -> None:
        cursor, deploy = self.sandbox.seed_multi_write_operational_history()
        completed = self.run_apply(cursor, deploy, "apply-multi")

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        report = json.loads(completed.stdout)
        self.assertTrue(report["apply"])
        self.assertFalse(report["remote_write"])
        self.assertEqual(
            [decision["path"] for decision in report["accepted_paths"]],
            ["sections/header-group.json", "templates/index.json"],
        )
        template = self.root / "stores/alpha-store/templates/index.json"
        section = self.root / "stores/alpha-store/sections/header-group.json"
        self.assertIn(b"Candidate", template.read_bytes())
        self.assertIn(b"enabled", section.read_bytes())
        self.assertEqual(section.stat().st_mode & 0o777, 0o755)

        events = self.git_events()
        apply_events = [
            event
            for event in events
            if event["argv"][-4:]
            == ["apply", "--binary", "--whitespace=nowarn", "-"]
        ]
        self.assertEqual(len(apply_events), 1)
        self.assertGreater(apply_events[0]["stdin_size"], 0)
        self.assertEqual(len(apply_events[0]["stdin_sha256"]), 64)
        transaction_add = next(
            event for event in events if event["argv"][2:4] == ["worktree", "add"]
        )
        self.assertFalse(Path(transaction_add["argv"][-2]).parent.exists())
        self.assertFalse(self.shopify_log.exists())
        for event in events:
            self.assertFalse({"fetch", "pull", "push", "remote"}.intersection(event["argv"]))

    def test_successful_apply_reaps_fake_children_and_leaves_no_transaction_or_temp(self) -> None:
        cursor, deploy = self.seed_operational_history()
        pid_log = self.root.parent / "direct-child-pids.txt"
        completed = self.run_apply(
            cursor,
            deploy,
            "apply-teardown",
            extra_environment={"BACKFILL_FAKE_GIT_PID_LOG": str(pid_log)},
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        pids = [int(value) for value in pid_log.read_text(encoding="utf-8").splitlines()]
        self.assertGreater(len(pids), 0)
        for pid in pids:
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)
        self.assertEqual(
            list(self.root.parent.glob(".project-backfill-transaction-*")), []
        )
        self.assertEqual(list(self.root.rglob(".*.tmp-*")), [])
        self.assertFalse(self.shopify_log.exists())

    def test_worktree_cleanup_failure_retains_only_actual_residue_and_safe_error(self) -> None:
        cursor, deploy = self.seed_operational_history()
        raw_sentinel = "untrusted-cleanup-output-sentinel"
        completed = self.run_apply(
            cursor,
            deploy,
            "cleanup-failure",
            extra_environment={
                "BACKFILL_FAKE_GIT_FAIL_MATCH": "remove",
                "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
                "BACKFILL_FAKE_GIT_FAIL_OUTPUT": raw_sentinel,
            },
        )

        self.assertEqual(completed.returncode, 23)
        self.assertIn("cleanup failed", completed.stderr)
        self.assertNotIn(raw_sentinel, completed.stderr)
        self.assertNotIn(raw_sentinel, completed.stdout)
        report = json.loads(completed.stdout)
        self.assertEqual(
            report["cannot_claim"],
            [
                "Backfill automation does not push or open a PR",
                "Backfill cursor is not advanced",
                "Deploy branch is not updated",
                "Live theme is not changed",
                "Remote theme changes outside the declared commit range are not processed",
                "all configured store rollouts have not been completed",
            ],
        )
        manifest = json.loads(
            (self.root / report["run_root"] / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(
            manifest["cannot_claim"],
            ["Shopify remote state was not read back by this local run"],
        )
        self.assertIn("cleanup failed", manifest["error"])
        self.assertNotIn(raw_sentinel, manifest["error"])
        self.assertNotIn("stdin_sha256", completed.stdout)
        self.assertNotIn("stdin_sha256", json.dumps(manifest))
        self.assertNotIn("synthetic successful Git diagnostic", manifest["error"])
        retained = list(self.root.parent.glob(".project-backfill-transaction-*"))
        self.assertEqual(len(retained), 1)
        self.assertTrue((retained[0] / "worktree").is_dir())
        self.assertFalse(
            (self.root / "stores/alpha-store/templates/index.json").exists()
        )
        self.assertFalse(any("apply" in event["argv"] for event in self.git_events()))
        self.assertFalse(self.shopify_log.exists())

    def test_apply_noop_builds_and_cleans_private_trees_without_git_apply(self) -> None:
        cursor, deploy = self.sandbox.seed_noop_operational_history()
        owner = self.root / "stores/alpha-store/templates/index.json"
        before = owner.read_bytes()
        before_mode = owner.stat().st_mode & 0o777
        completed = self.run_apply(cursor, deploy, "apply-noop")

        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = json.loads(completed.stdout)
        self.assertTrue(report["apply"])
        self.assertEqual(
            report["accepted_paths"][0]["semantic"]["write_action"], "no-op"
        )
        self.assertEqual(owner.read_bytes(), before)
        self.assertEqual(owner.stat().st_mode & 0o777, before_mode)
        events = self.git_events()
        self.assertEqual(sum(event["argv"][-1:] == ["write-tree"] for event in events), 2)
        self.assertEqual(sum("worktree" in event["argv"] for event in events), 2)
        self.assertFalse(any("diff" in event["argv"] for event in events[-4:]))
        self.assertFalse(any("apply" in event["argv"] for event in events))

    def test_apply_unknown_provenance_blocks_entire_batch_before_private_worktree(self) -> None:
        cursor, deploy = self.sandbox.seed_mixed_unknown_history()
        completed = self.run_apply(cursor, deploy, "apply-blocked")

        self.assertEqual(completed.returncode, 1)
        self.assertIn("unknown provenance routine JSON", completed.stderr)
        report = json.loads(completed.stdout)
        self.assertTrue(report["apply"])
        self.assertEqual(len(report["accepted_paths"]), 1)
        self.assertEqual(len(report["rejected_paths"]), 1)
        owner = self.root / "stores/alpha-store/templates/index.json"
        self.assertFalse(owner.exists())
        events = self.git_events()
        self.assertFalse(any("worktree" in event["argv"] for event in events))
        self.assertFalse(any("apply" in event["argv"] for event in events))
        manifest = json.loads(
            (self.root / report["run_root"] / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")

    def test_git_apply_failure_preserves_exit_report_and_frozen_stdin(self) -> None:
        cursor, deploy = self.seed_operational_history()
        completed = self.run_apply(
            cursor,
            deploy,
            "apply-child-failure",
            extra_environment={
                "BACKFILL_FAKE_GIT_FAIL_MATCH": "--whitespace=nowarn",
                "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
            },
        )

        self.assertEqual(completed.returncode, 23)
        self.assertIn("status 23", completed.stderr)
        report = json.loads(completed.stdout)
        self.assertTrue(report["apply"])
        self.assertFalse(
            (self.root / "stores/alpha-store/templates/index.json").exists()
        )
        apply_event = next(
            event for event in self.git_events() if "--whitespace=nowarn" in event["argv"]
        )
        self.assertGreater(apply_event["stdin_size"], 0)
        manifest = json.loads(
            (self.root / report["run_root"] / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")

    def test_post_patch_preimage_drift_blocks_before_git_apply_and_retains_concurrent_file(self) -> None:
        cursor, deploy = self.seed_operational_history()
        owner = self.root / "stores/alpha-store/templates/index.json"
        completed = self.run_apply(
            cursor,
            deploy,
            "apply-final-preimage-drift",
            extra_environment={
                "BACKFILL_FAKE_GIT_AFTER_SUCCESS_MATCH": "remove",
                "BACKFILL_FAKE_GIT_MUTATE_RELATIVE": (
                    "stores/alpha-store/templates/index.json"
                ),
            },
        )

        self.assertEqual(completed.returncode, 1)
        self.assertIn("changed after backfill prepare", completed.stderr)
        report = json.loads(completed.stdout)
        self.assertTrue(report["apply"])
        self.assertEqual(owner.read_bytes(), b'{"synthetic":"unexpected"}\n')
        events = self.git_events()
        self.assertTrue(any(event["argv"][2:4] == ["worktree", "remove"] for event in events))
        self.assertFalse(any("apply" in event["argv"] for event in events))
        manifest = json.loads(
            (self.root / report["run_root"] / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")

    def test_locale_apply_unexpected_worktree_path_fails_after_write_and_retains_residue(self) -> None:
        cursor, deploy = self.sandbox.seed_locale_operational_history()
        owner = self.root / "overlays/locales/en.default.json"
        unexpected = self.root / "stores/alpha-store/templates/unexpected.json"
        completed = self.run_apply(
            cursor,
            deploy,
            "apply-locale-residue",
            extra_environment={
                "BACKFILL_FAKE_GIT_AFTER_SUCCESS_MATCH": "--whitespace=nowarn",
                "BACKFILL_FAKE_GIT_MUTATE_RELATIVE": (
                    "stores/alpha-store/templates/unexpected.json"
                ),
            },
        )

        self.assertEqual(completed.returncode, 1)
        self.assertIn("worktree changes do not match planned writes", completed.stderr)
        report = json.loads(completed.stdout)
        self.assertTrue(report["apply"])
        self.assertIn(b"Candidate", owner.read_bytes())
        self.assertTrue(unexpected.is_file())
        manifest = json.loads(
            (self.root / report["run_root"] / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertTrue(
            any(
                event["argv"][-5:]
                == ["status", "--porcelain=v1", "-z", "--untracked-files=all", "--"]
                for event in self.git_events()
            )
        )

    def test_deferred_locale_dry_never_runs_materialization_or_post_plan_worktree_gate(self) -> None:
        cursor, deploy = self.sandbox.seed_deferred_locale_history()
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
            "deferred-locale",
            "--json",
            extra_environment={
                "BACKFILL_FAKE_GIT_FAIL_MATCH": "--porcelain=v1",
                "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
            },
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = json.loads(completed.stdout)
        self.assertIsNone(report["accepted_paths"])
        self.assertEqual(
            report["rejected_paths"][0]["reason"], "unknown_provenance_deferred"
        )
        events = self.git_events()
        self.assertFalse(any("clone" in event["argv"] for event in events))
        self.assertFalse(any("--porcelain=v1" in event["argv"] for event in events))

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
