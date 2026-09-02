from __future__ import annotations

import json
import os
from pathlib import Path
import socket
import sys
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import composer_binary
from dev_snapshot_backfill_test_support import DevSnapshotSandbox


class DevSnapshotBackfillCliBlackBoxTests(unittest.TestCase):
    def setUp(self) -> None:
        self.sandbox = DevSnapshotSandbox()
        self.sandbox.seed_project()
        self.root = self.sandbox.root

    def tearDown(self) -> None:
        self.sandbox.close()

    def run_cli(self, *arguments: str):
        return self.sandbox.run_cli(composer_binary(), *arguments)

    def test_help_required_stop_and_removed_surface_fail_before_runtime(self) -> None:
        help_result = self.run_cli("dev-json-backfill-plan", "--help")
        self.assertEqual(help_result.returncode, 1)
        self.assertEqual(help_result.stdout, "")
        for expected in ("--store", "--root", "--snapshot", "--run-id", "--apply", "--json"):
            self.assertIn(expected, help_result.stderr)
        self.assertNotIn("--evidence-out", help_result.stderr)

        removed = self.run_cli(
            "dev-json-backfill-plan", "--evidence-out", "retired"
        )
        self.assertEqual(removed.returncode, 1)
        self.assertIn("flag provided but not defined", removed.stderr)

        for arguments, expected in (
            ((), "--store is required"),
            (("--store", "alpha-store"), "--snapshot is required"),
            (("operand", "--store", "alpha-store"), "--store is required"),
        ):
            result = self.run_cli("dev-json-backfill-plan", *arguments)
            self.assertEqual(result.returncode, 1)
            self.assertIn(expected, result.stderr)
        self.assertFalse((self.root / ".runtime/dev-json-backfill").exists())
        self.assertEqual(self.sandbox.git_events(), [])
        self.assertFalse(self.sandbox.shopify_log.exists())

    def test_dry_json_freezes_paths_semantics_runtime_and_zero_remote(self) -> None:
        snapshot = self.sandbox.seed_standard_snapshot()
        completed = self.sandbox.run_plan(
            composer_binary(), "dry", snapshot=snapshot
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = json.loads(completed.stdout)
        self.assertEqual(report["stage"], "Shopify Theme Composer local dev JSON backfill plan")
        self.assertEqual(report["snapshot_root"], str(snapshot))
        self.assertFalse(report["apply"])
        self.assertFalse(report["remote_write"])
        self.assertEqual(
            [item["path"] for item in report["accepted_paths"]],
            [
                "config/settings_data.json",
                "config/settings_schema.json",
                "sections/header-group.json",
                "templates/index.json",
            ],
        )
        self.assertEqual(
            [(item["path"], item["reason"]) for item in report["rejected_paths"]],
            [
                ("assets/pagefly.json", "app_owned_preserve"),
                ("config/markets.json", "operational_json_needs_review"),
                ("layout/data.json", "unknown_json_path"),
                ("locales/en.default.json", "locale_needs_review"),
                ("locales/nested/en.json", "unknown_json_path"),
                ("sections/main.liquid", "non_json_use_010_backfill_policy"),
                ("snippets/app.json", "operational_json_needs_review"),
            ],
        )
        self.assertEqual(report["run_root"], ".runtime/dev-json-backfill/alpha-store/dry")
        manifest = json.loads(
            (self.root / report["run_root"] / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "succeeded")
        events = self.sandbox.git_events()
        self.assertEqual(len(events), 3)
        for event in events:
            self.assertFalse(
                {"fetch", "pull", "push", "clone", "remote"}.intersection(event["argv"])
            )
        self.assertFalse(self.sandbox.shopify_log.exists())

    def test_apply_normalizes_semantic_noop_and_all_targets_to_0644(self) -> None:
        snapshot = self.sandbox.seed_standard_snapshot()
        owner = self.root / "stores/alpha-store/templates/noop.json"
        owner.parent.mkdir(parents=True, exist_ok=True)
        owner.write_bytes(b'{"z":2,"a":1}\n')
        owner.chmod(0o755)
        self.sandbox.write_snapshot(
            "templates/noop.json", b'{"a":1,"z":2}\n'
        )

        completed = self.sandbox.run_plan(
            composer_binary(), "apply", snapshot=snapshot, apply=True
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = json.loads(completed.stdout)
        self.assertTrue(report["apply"])
        noop = next(item for item in report["accepted_paths"] if item["path"] == "templates/noop.json")
        self.assertEqual(noop["semantic"]["summary"], "json semantic equal")
        self.assertEqual(owner.read_bytes(), b'{\n  "a": 1,\n  "z": 2\n}\n')
        self.assertEqual(owner.stat().st_mode & 0o777, 0o644)
        template = self.root / "stores/alpha-store/templates/index.json"
        self.assertNotIn(b"auto-generated", template.read_bytes())
        self.assertEqual(template.stat().st_mode & 0o777, 0o644)
        self.assertFalse(self.sandbox.shopify_log.exists())

    def test_invalid_apply_returns_zero_product_report_and_preserves_owner(self) -> None:
        snapshot = self.sandbox.seed_standard_snapshot()
        self.sandbox.write_snapshot("sections/broken.json", b'{"broken":')
        owner = self.root / "stores/alpha-store/templates/index.json"
        before = owner.read_bytes()
        completed = self.sandbox.run_plan(
            composer_binary(), "invalid", snapshot=snapshot, apply=True
        )
        self.assertEqual(completed.returncode, 1)
        self.assertIn("cannot apply", completed.stderr)
        report = json.loads(completed.stdout)
        self.assertEqual(report["store"], "alpha-store")
        self.assertEqual(report["stage"], "")
        self.assertEqual(report["snapshot_root"], "")
        self.assertFalse(report["apply"])
        self.assertIsNone(report["accepted_paths"])
        self.assertIsNone(report["rejected_paths"])
        self.assertEqual(owner.read_bytes(), before)
        manifest = json.loads(
            (
                self.root
                / ".runtime/dev-json-backfill/alpha-store/invalid/run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(list(owner.parent.glob(".index.json.tmp-*")), [])

    @unittest.skipUnless(hasattr(socket, "AF_UNIX"), "Unix sockets are required")
    def test_unsafe_symlink_and_nonregular_snapshot_boundaries(self) -> None:
        missing = self.sandbox.run_plan(
            composer_binary(), "missing", snapshot=self.sandbox.snapshot_root("missing")
        )
        self.assertEqual(missing.returncode, 1)
        self.assertIn("read snapshot root", missing.stderr)

        outside = self.root / "outside-snapshot"
        outside.mkdir()
        unsafe = self.sandbox.run_plan(
            composer_binary(), "unsafe", snapshot=outside
        )
        self.assertEqual(unsafe.returncode, 1)
        self.assertIn("--snapshot must match", unsafe.stderr)

        symlink_snapshot = self.sandbox.seed_standard_snapshot("symlink")
        sentinel = self.root / "outside.json"
        sentinel.write_bytes(b"{}\n")
        os.symlink(sentinel, symlink_snapshot / "templates/link.json")
        symlink_result = self.sandbox.run_plan(
            composer_binary(), "symlink", snapshot=symlink_snapshot
        )
        self.assertEqual(symlink_result.returncode, 1)
        self.assertIn("snapshot contains symlink", symlink_result.stderr)

        socket_snapshot = self.sandbox.snapshot_root("socket")
        socket_path = socket_snapshot / "templates/nonregular.json"
        socket_path.parent.mkdir(parents=True)
        server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        original_cwd = Path.cwd()
        try:
            os.chdir(self.root)
            server.bind(str(socket_path.relative_to(self.root)))
            os.chdir(original_cwd)
            nonregular = self.sandbox.run_plan(
                composer_binary(), "socket", snapshot=socket_snapshot
            )
        finally:
            os.chdir(original_cwd)
            server.close()
        self.assertEqual(nonregular.returncode, 0, nonregular.stderr)
        report = json.loads(nonregular.stdout)
        self.assertIsNone(report["accepted_paths"])
        self.assertEqual(
            report["rejected_paths"][0]["reason"].split(":", 1)[0],
            "cannot read snapshot content",
        )
        self.assertNotIn("semantic", report["rejected_paths"][0])

    def test_human_success_and_failure_emit_only_the_current_runtime_trace(self) -> None:
        snapshot = self.sandbox.seed_standard_snapshot("human")
        success = self.sandbox.run_plan(
            composer_binary(),
            "human-success",
            snapshot=snapshot,
            json_output=False,
        )
        self.assertEqual(success.returncode, 0, success.stderr)
        self.assertEqual(
            success.stdout,
            "dev JSON backfill plan for alpha-store: "
            f"snapshot={snapshot} accepted=4 rejected=7 apply=false remote_write=false\n"
            "runtime run: .runtime/dev-json-backfill/alpha-store/human-success\n",
        )

        self.sandbox.write_snapshot(
            "sections/broken.json", b'{"broken":', run_id="human"
        )
        failure = self.sandbox.run_plan(
            composer_binary(),
            "human-failure",
            snapshot=snapshot,
            apply=True,
            json_output=False,
        )
        self.assertEqual(failure.returncode, 1)
        self.assertEqual(
            failure.stdout,
            "runtime run: .runtime/dev-json-backfill/alpha-store/human-failure\n",
        )
        self.assertIn("cannot apply", failure.stderr)
        self.assertNotIn("dev JSON backfill plan", failure.stdout)

    def test_product_and_runtime_claim_domains_follow_actual_source_prelude(self) -> None:
        snapshot = self.sandbox.seed_standard_snapshot("claims")
        unavailable = self.sandbox.run_plan(
            composer_binary(),
            "claims-unavailable",
            snapshot=snapshot,
            extra_environment={
                "BACKFILL_FAKE_GIT_FAIL_MATCH": "rev-parse",
                "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
            },
        )
        self.assertEqual(unavailable.returncode, 0, unavailable.stderr)
        report = json.loads(unavailable.stdout)
        self.assertEqual(
            report["cannot_claim"],
            [
                "Shopify theme pull was not executed by this command",
                "Connected deploy branch is not updated",
                "Live theme is not changed",
                "PageFly/app-owned JSON is not automatically backfilled",
                "all configured store rollouts have not been completed",
            ],
        )
        unavailable_manifest = json.loads(
            (
                self.root
                / ".runtime/dev-json-backfill/alpha-store/claims-unavailable/run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(
            unavailable_manifest["cannot_claim"],
            [
                "Shopify remote state was not read back by this local run",
                "source commit unavailable because the project root is not a Git worktree",
                "source worktree was dirty when the runtime run began",
                "source HEAD was detached when the runtime run began",
            ],
        )
        self.assertFalse(unavailable_manifest["remote_write"])

        (self.root / "neutral-untracked.txt").write_text("dirty\n", encoding="utf-8")
        self.sandbox.git("checkout", "--detach")
        observed = self.sandbox.run_plan(
            composer_binary(), "claims-observed", snapshot=snapshot
        )
        self.assertEqual(observed.returncode, 0, observed.stderr)
        observed_manifest = json.loads(
            (
                self.root
                / ".runtime/dev-json-backfill/alpha-store/claims-observed/run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(
            observed_manifest["cannot_claim"],
            [
                "Shopify remote state was not read back by this local run",
                "source worktree was dirty when the runtime run began",
                "source HEAD was detached when the runtime run began",
            ],
        )


if __name__ == "__main__":
    unittest.main()
