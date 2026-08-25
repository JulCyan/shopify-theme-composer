from __future__ import annotations

import json
from pathlib import Path
import re
import socket
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import (
    CompositionSandbox,
    REPOSITORY_ROOT,
    SINGLE_PATCH_DRIFT_BYTES,
    artifact_inventory,
    artifact_root_sha256,
    assert_exact_git_contract,
)


class CompositionCliBlackBoxTests(unittest.TestCase):
    def setUp(self) -> None:
        self.sandbox = CompositionSandbox()

    def tearDown(self) -> None:
        try:
            shopify_call_count = len(self.sandbox.shopify_calls())
            self.assertEqual(
                shopify_call_count,
                0,
                f"unexpected fake Shopify invocation count: {shopify_call_count}",
            )
        finally:
            self.sandbox.close()

    def check_json(self):
        return self.sandbox.run(
            "check", "--root", str(self.sandbox.root), "--store", "alpha-store", "--json"
        )

    def assert_zero_pre_report(self, stdout: str) -> None:
        self.assertEqual(
            json.loads(stdout),
            {
                "store": "",
                "overlay_jsons": 0,
                "source_root": "",
                "store_root": "",
                "registry_stores": 0,
                "store_status": "",
                "theme_identity": {
                    "name": "",
                    "author": "",
                    "version": "",
                    "sourcePath": "",
                    "sourceSha256": "",
                },
                "allowed_root_dirs": None,
                "overlay_governance": {
                    "schema_version": 0,
                    "status": "",
                    "materialization_allowed": False,
                },
            },
        )

    def test_dev_public_parser_and_early_guards_are_hermetic(self) -> None:
        help_result = self.sandbox.run("dev", "--help")
        self.assertEqual(help_result.returncode, 1)
        self.assertEqual(help_result.stdout, "")
        self.assertIn("flag: help requested", help_result.stderr)
        self.assertIn("--overlay-review-intent", help_result.stderr)
        self.assertNotIn("--slot", help_result.stderr)

        cases = [
            (("dev",), "--store is required"),
            (
                ("dev", "--store", "alpha-store", "--json"),
                "--json requires --dry-run for dev command",
            ),
            (
                (
                    "dev",
                    "--store",
                    "alpha-store",
                    "--overlay-review-intent",
                    "review",
                ),
                "--overlay-review-intent requires --dry-run for dev command",
            ),
            (
                (
                    "dev",
                    "--store",
                    "alpha-store",
                    "--dry-run",
                    "--live-reload",
                    "invalid",
                ),
                "--live-reload must be hot-reload, full-page, or off",
            ),
            (
                ("dev", "positional", "--store", "alpha-store", "--unknown"),
                "--store is required",
            ),
        ]
        for arguments, expected in cases:
            with self.subTest(arguments=arguments):
                completed = self.sandbox.run(*arguments)
                self.assertEqual(completed.returncode, 1)
                self.assertEqual(completed.stdout, "")
                self.assertIn(expected, completed.stderr)

        self.assertEqual(self.sandbox.git_calls(), [])
        self.assertEqual(self.sandbox.shopify_calls(), [])
        self.assertFalse((self.sandbox.root / ".runtime").exists())
        self.assertFalse((self.sandbox.root / "dist").exists())

    def test_unique_dev_dry_run_writes_exact_plan_state_and_toml_without_remote(self) -> None:
        self.sandbox.install_unique_dev_contract_inputs()
        state_path = self.sandbox.seed_v2_worktree_state()
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]

        completed = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--worktree-dev",
            "--port",
            str(port),
            "--dry-run",
            "--json",
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        expected = (
            (
                REPOSITORY_ROOT
                / "tests"
                / "fixtures"
                / "dev_contract"
                / "plan_unique_worktree.json"
            )
            .read_text(encoding="utf-8")
            .replace('"port": 49321', f'"port": {port}')
            .replace('"49321"', f'"{port}"')
            .replace("<ROOT>", str(self.sandbox.root))
        )
        self.assertEqual(completed.stdout, expected)
        self.assertEqual(
            json.loads(state_path.read_text(encoding="utf-8"))["ports"],
            {"alpha-store": port},
        )
        self.assertEqual(
            (self.sandbox.root / "shopify.theme.toml").read_text(encoding="utf-8"),
            "# Local Shopify CLI environments generated by shopify-theme-composer.\n"
            "# This file is intentionally ignored by git.\n"
            "\n"
            "[environments.dev-alpha-store-wt-0123456789ab]\n"
            'store = "example.myshopify.com"\n'
            f"port = {port}\n"
            'host = "127.0.0.1"\n'
            'live-reload = "hot-reload"\n'
            "nodelete = true\n",
        )
        self.assertFalse(
            (self.sandbox.root / ".runtime" / "shopify" / "alpha-store").exists()
        )
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_unique_dev_unavailable_port_retains_state_and_skips_toml(self) -> None:
        self.sandbox.install_unique_dev_contract_inputs()
        state_path = self.sandbox.seed_v2_worktree_state()
        state_bytes = state_path.read_bytes()
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]
            completed = self.sandbox.run(
                "dev",
                "--root",
                str(self.sandbox.root),
                "--store",
                "alpha-store",
                "--worktree-dev",
                "--port",
                str(port),
                "--dry-run",
                "--json",
            )

        self.assertEqual(completed.returncode, 1)
        self.assertEqual(completed.stdout, "")
        self.assertIn("dev-worktree-port-unavailable", completed.stderr)
        self.assertEqual(state_path.read_bytes(), state_bytes)
        self.assertFalse((self.sandbox.root / "shopify.theme.toml").exists())
        self.assertFalse(
            (self.sandbox.root / ".runtime" / "shopify" / "alpha-store").exists()
        )
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_valid_check_json_has_literal_common_schema_and_no_side_effects(self) -> None:
        completed = self.check_json()

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        self.assertTrue(completed.stdout.endswith("\n"))
        self.assertFalse(completed.stdout.endswith("\n\n"))
        report = json.loads(completed.stdout)
        self.assertEqual(
            set(report),
            {
                "store",
                "shopify_store",
                "overlay_jsons",
                "source_root",
                "store_root",
                "registry_stores",
                "store_status",
                "theme_identity",
                "allowed_root_dirs",
                "overlay_governance",
            },
        )
        self.assertEqual(report["store"], "alpha-store")
        self.assertEqual(report["shopify_store"], "example.myshopify.com")
        self.assertEqual(report["overlay_jsons"], 1)
        self.assertEqual(report["registry_stores"], 2)
        self.assertEqual(report["store_status"], "baseline-imported")
        self.assertEqual(report["overlay_governance"]["status"], "ready")
        evaluation = report["overlay_governance"]["evaluation"]
        self.assertEqual(evaluation["schemaVersion"], 2)
        self.assertFalse(evaluation["deliverable"])
        self.assertIsNone(evaluation["materializedRootSha256"])
        self.assertNotIn("owners", completed.stdout)
        self.assertNotIn("repository_hygiene", completed.stdout)
        self.assertFalse((self.sandbox.root / ".runtime").exists())
        self.assertFalse((self.sandbox.root / "dist").exists())
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_valid_text_check_is_one_human_summary_line(self) -> None:
        completed = self.sandbox.run(
            "check", "--root", str(self.sandbox.root), "--store", "alpha-store"
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        self.assertEqual(len(completed.stdout.splitlines()), 1)
        self.assertIn("checked alpha-store:", completed.stdout)
        self.assertIn("overlay_json=1", completed.stdout)
        self.assertIn("registry_stores=2", completed.stdout)
        self.assertIn("status=baseline-imported", completed.stdout)
        self.assertIn("governance=ready", completed.stdout)
        self.assertIn('theme_name="Fixture Theme"', completed.stdout)
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_registered_ready_patch_check_and_build_use_process_contract(self) -> None:
        fixture = self.sandbox.install_single_patch()

        checked = self.check_json()

        self.assertEqual(checked.returncode, 0, checked.stderr)
        self.assertEqual(checked.stderr, "")
        report = json.loads(checked.stdout)
        evaluation = report["overlay_governance"]["evaluation"]
        self.assertEqual(evaluation["schemaVersion"], 2)
        self.assertEqual(report["overlay_governance"]["status"], "ready")
        self.assertEqual(len(evaluation["patches"]), 1)
        self.assertEqual(evaluation["patches"][0]["patchId"], fixture.patch_id)
        self.assertEqual(evaluation["patches"][0]["effectiveState"], "ready")
        self.assertFalse(evaluation["patches"][0]["materialized"])
        self.assertFalse(evaluation["deliverable"])
        self.assertIsNone(evaluation["materializedRootSha256"])
        assert_exact_git_contract(self, self.sandbox, fixture)
        self.assertEqual(self.sandbox.shopify_calls(), [])

        self.sandbox.clear_calls()
        built = self.sandbox.run(
            "build",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--out",
            str(self.sandbox.root / "dist" / "alpha-store"),
        )

        self.assertEqual(built.returncode, 0, built.stderr)
        self.assertEqual(built.stderr, "")
        self.assertIn("status=ready deliverable=true", built.stdout)
        output = self.sandbox.root / "dist" / "alpha-store"
        materialized = {entry["path"]: entry for entry in artifact_inventory(output)}
        self.assertEqual(materialized[fixture.path]["bytes"], fixture.current_overlay_bytes)
        self.assertEqual(materialized[fixture.path]["mode"], "0100755")
        assert_exact_git_contract(self, self.sandbox, fixture)
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_registered_overlay_drift_without_intent_blocks_without_artifact(self) -> None:
        fixture = self.sandbox.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )

        completed = self.check_json()

        self.assertEqual(completed.returncode, 1)
        self.assertIn("overlay-governance-blocked", completed.stderr)
        report = json.loads(completed.stdout)
        governance = report["overlay_governance"]
        evaluation = governance["evaluation"]
        patch = evaluation["patches"][0]
        self.assertEqual(governance["status"], "blocked")
        self.assertEqual(governance["error_code"], "overlay-governance-blocked")
        self.assertEqual(patch["effectiveState"], "review-required")
        self.assertFalse(patch["materialized"])
        self.assertEqual(
            [finding["code"] for finding in patch["findings"]],
            ["payload_content_drift"],
        )
        self.assertEqual(
            [finding["code"] for finding in evaluation["findings"]],
            ["payload_content_drift"],
        )
        self.assertFalse(evaluation["deliverable"])
        self.assertIsNone(evaluation["materializedRootSha256"])
        self.assertFalse((self.sandbox.root / ".runtime").exists())
        self.assertFalse((self.sandbox.root / "dist").exists())
        assert_exact_git_contract(self, self.sandbox, fixture)

    def test_review_intent_publishes_current_drift_only_to_runtime(self) -> None:
        fixture = self.sandbox.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )
        output = self.sandbox.root / ".runtime" / "review" / "alpha-store"
        output.mkdir(parents=True)
        (output / "stale.txt").write_text("stale", encoding="utf-8")
        (output / "unknown-root").mkdir()
        (output / "unknown-root" / "old.txt").write_text("old", encoding="utf-8")
        sibling = self.sandbox.root / ".runtime" / "review" / "beta-store"
        sibling.mkdir()
        (sibling / "keep.txt").write_text("keep", encoding="utf-8")
        dist = self.sandbox.root / "dist" / "alpha-store"
        dist.mkdir(parents=True)
        (dist / "keep.txt").write_text("deliverable remains unchanged", encoding="utf-8")

        completed = self.sandbox.run(
            "build",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--out",
            str(output),
            "--overlay-review-intent",
            "local neutral review",
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        self.assertRegex(
            completed.stdout,
            rf"^built theme for alpha-store at {re.escape(str(output))} overlays=true "
            r"status=review-only deliverable=false root_sha256=[0-9a-f]{64}\n$",
        )
        inventory = artifact_inventory(output)
        materialized = {entry["path"]: entry for entry in inventory}
        self.assertEqual(materialized[fixture.path]["bytes"], SINGLE_PATCH_DRIFT_BYTES)
        self.assertNotEqual(materialized[fixture.path]["bytes"], fixture.reviewed_payload_bytes)
        self.assertEqual(materialized[fixture.path]["mode"], "0100755")
        self.assertNotIn("stale.txt", materialized)
        self.assertFalse((output / "unknown-root").exists())
        self.assertEqual((sibling / "keep.txt").read_text(encoding="utf-8"), "keep")
        self.assertEqual(
            (dist / "keep.txt").read_text(encoding="utf-8"),
            "deliverable remains unchanged",
        )
        root_hash = re.search(r"root_sha256=([0-9a-f]{64})", completed.stdout).group(1)
        self.assertEqual(root_hash, artifact_root_sha256(inventory))
        assert_exact_git_contract(self, self.sandbox, fixture)

    def test_review_intent_rejects_dist_before_transaction_side_effects(self) -> None:
        fixture = self.sandbox.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )
        output = self.sandbox.root / "dist" / "alpha-store"
        output.mkdir(parents=True)
        (output / "keep.txt").write_text("existing artifact", encoding="utf-8")
        transaction_sibling = output.parent / ".alpha-store.neutral-sibling"
        transaction_sibling.write_text("sibling", encoding="utf-8")
        before = artifact_inventory(output.parent)

        completed = self.sandbox.run(
            "build",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--out",
            str(output),
            "--overlay-review-intent",
            "local neutral review",
        )

        self.assertEqual(completed.returncode, 1)
        self.assertEqual(completed.stdout, "")
        self.assertIn("materialize validate", completed.stderr)
        self.assertIn("review-only output must stay in the project .runtime tree", completed.stderr)
        self.assertEqual(completed.stderr.count("guidance="), 1)
        guidance = completed.stderr.split("guidance=", 1)[1]
        self.assertEqual(
            guidance,
            '"choose a canonical project-local .runtime/.../alpha-store target for review-only output"\n',
        )
        self.assertNotIn("dist", guidance)
        self.assertEqual(artifact_inventory(output.parent), before)
        self.assertFalse((self.sandbox.root / ".runtime").exists())
        assert_exact_git_contract(self, self.sandbox, fixture)

    def test_whitespace_intent_precedes_control_work_and_check_help_hides_flag(self) -> None:
        (self.sandbox.root / "overlays" / "manifest.json").write_text("{", encoding="utf-8")
        output = self.sandbox.root / ".runtime" / "review" / "alpha-store"

        completed = self.sandbox.run(
            "build",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--out",
            str(output),
            "--overlay-review-intent",
            "   ",
        )

        self.assertEqual(completed.returncode, 1)
        self.assertEqual(completed.stdout, "")
        self.assertTrue(completed.stderr.startswith("error: overlay-review-intent-invalid:"))
        self.assertNotIn("overlay-manifest-invalid", completed.stderr)
        self.assertEqual(self.sandbox.git_calls(), [])
        self.assertFalse(output.exists())
        self.assertFalse((self.sandbox.root / "dist").exists())

        check_help = self.sandbox.run("check", "--help")
        build_help = self.sandbox.run("build", "--help")
        self.assertEqual(check_help.returncode, 1)
        self.assertNotIn("--overlay-review-intent", check_help.stderr)
        self.assertEqual(build_help.returncode, 1)
        self.assertIn("--overlay-review-intent", build_help.stderr)
        self.assertEqual(self.sandbox.git_calls(), [])

    def test_early_registry_failure_emits_zero_report_before_error_without_git(self) -> None:
        registry = self.sandbox.root / "stores-config.yaml"
        registry.write_text(registry.read_text(encoding="utf-8") + "unknown: true\n", encoding="utf-8")

        completed = self.check_json()
        self.assertEqual(completed.returncode, 1)
        self.assert_zero_pre_report(completed.stdout)
        self.assertIn("store-registry-invalid", completed.stderr)
        self.assertEqual(self.sandbox.git_calls(), [])
        combined = self.sandbox.run(
            "check",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--json",
            combined=True,
        )
        self.assertIn("}\nerror: store-registry-invalid", combined.stdout)

    def test_preliminary_double_faults_win_over_manifest_and_patch(self) -> None:
        cases = [
            ("theme", "manifest", "theme-identity-invalid"),
            ("theme", "patch", "theme-identity-invalid"),
            ("store-json", "manifest", "store-json-invalid"),
            ("store-json", "patch", "store-json-invalid"),
        ]

        for preliminary, control, expected_category in cases:
            with self.subTest(preliminary=preliminary, control=control):
                sandbox = CompositionSandbox()
                try:
                    if preliminary == "theme":
                        (sandbox.root / "src" / "config" / "settings_schema.json").write_text(
                            "[]", encoding="utf-8"
                        )
                    else:
                        (
                            sandbox.root
                            / "stores"
                            / "alpha-store"
                            / "templates"
                            / "product.json"
                        ).write_text("invalid", encoding="utf-8")
                    control_path = "manifest.json" if control == "manifest" else "patches.json"
                    (sandbox.root / "overlays" / control_path).write_text("{}", encoding="utf-8")

                    completed = sandbox.run(
                        "check",
                        "--root",
                        str(sandbox.root),
                        "--store",
                        "alpha-store",
                        "--json",
                    )

                    self.assertEqual(completed.returncode, 1)
                    self.assert_zero_pre_report(completed.stdout)
                    self.assertTrue(
                        completed.stderr.startswith(f"error: {expected_category}:"),
                        completed.stderr,
                    )
                    self.assertNotIn("overlay-manifest-invalid", completed.stderr)
                    self.assertNotIn("patch-registry-invalid", completed.stderr)
                    self.assertEqual(sandbox.git_calls(), [])
                    self.assertEqual(sandbox.shopify_calls(), [])
                finally:
                    sandbox.close()

    def test_invalid_manifest_emits_common_partial_before_git(self) -> None:
        (self.sandbox.root / "overlays" / "manifest.json").write_text("{", encoding="utf-8")

        completed = self.check_json()
        self.assertEqual(completed.returncode, 1)
        report = json.loads(completed.stdout)
        self.assertEqual(report["store"], "alpha-store")
        self.assertEqual(report["theme_identity"]["name"], "Fixture Theme")
        self.assertEqual(report["overlay_governance"]["status"], "blocked")
        self.assertEqual(
            report["overlay_governance"]["error_code"], "overlay-manifest-invalid"
        )
        self.assertIn("overlay-manifest-invalid", completed.stderr)
        self.assertEqual(self.sandbox.git_calls(), [])

    def test_invalid_patch_registry_emits_common_partial_before_git(self) -> None:
        (self.sandbox.root / "overlays" / "patches.json").write_text("{", encoding="utf-8")

        completed = self.check_json()
        self.assertEqual(completed.returncode, 1)
        report = json.loads(completed.stdout)
        self.assertEqual(report["store"], "alpha-store")
        self.assertEqual(report["theme_identity"]["name"], "Fixture Theme")
        self.assertEqual(report["overlay_governance"]["status"], "blocked")
        self.assertEqual(
            report["overlay_governance"]["error_code"], "patch-registry-invalid"
        )
        self.assertIn("patch-registry-invalid", completed.stderr)
        self.assertEqual(self.sandbox.git_calls(), [])

    def test_missing_git_emits_common_partial_before_error(self) -> None:
        self.sandbox.close()
        self.sandbox = CompositionSandbox(with_git=False)
        deferred_violation = self.sandbox.root / "src" / "layout" / "deferred-link"
        deferred_violation.symlink_to(self.sandbox.root / "src" / "layout" / "theme.liquid")

        completed = self.check_json()
        self.assertEqual(completed.returncode, 1)
        report = json.loads(completed.stdout)
        self.assertEqual(report["store"], "alpha-store")
        self.assertEqual(report["overlay_governance"]["status"], "blocked")
        self.assertEqual(
            report["overlay_governance"]["error_code"], "patch-evaluator-unavailable"
        )
        self.assertIn("patch-evaluator-unavailable", completed.stderr)
        self.assertEqual(self.sandbox.git_calls(), [])
        self.assertFalse((self.sandbox.root / "dist").exists())
        self.assertFalse((self.sandbox.root / ".runtime").exists())

        combined = self.sandbox.run(
            "check",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--json",
            combined=True,
        )
        self.assertIn("}\nerror: patch-evaluator-unavailable", combined.stdout)

    def test_governance_blocked_has_evaluation_and_never_materializes(self) -> None:
        invalid = self.sandbox.root / "overlays" / "templates" / "invalid.json"
        invalid.parent.mkdir()
        invalid.write_text("{", encoding="utf-8")

        completed = self.check_json()
        self.assertEqual(completed.returncode, 1)
        report = json.loads(completed.stdout)
        governance = report["overlay_governance"]
        self.assertEqual(governance["status"], "blocked")
        self.assertEqual(governance["error_code"], "overlay-governance-blocked")
        self.assertEqual(
            [finding["code"] for finding in governance["evaluation"]["findings"]],
            ["overlay_json_invalid"],
        )
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])
        self.assertFalse((self.sandbox.root / "dist").exists())

    def test_build_replaces_artifact_and_reports_caller_relative_path_and_hash(self) -> None:
        arguments = (
            "build",
            "--root",
            ".",
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
        )
        first = self.sandbox.run(*arguments, cwd=self.sandbox.root)

        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual(first.stderr, "")
        self.assertRegex(
            first.stdout,
            r"^built theme for alpha-store at dist/alpha-store overlays=true status=ready deliverable=true root_sha256=[0-9a-f]{64}\n$",
        )
        output = self.sandbox.root / "dist" / "alpha-store"
        first_inventory = artifact_inventory(output)
        self.assertEqual(
            [entry["path"] for entry in first_inventory],
            [
                "config/settings_schema.json",
                "layout/theme.liquid",
                "snippets/fixture.liquid",
                "templates/product.json",
            ],
        )
        self.assertEqual({entry["mode"] for entry in first_inventory}, {"0100644"})
        self.assertEqual(
            first_inventory[0]["bytes"],
            (self.sandbox.root / "src" / "config" / "settings_schema.json").read_bytes(),
        )
        root_hash = re.search(r"root_sha256=([0-9a-f]{64})", first.stdout).group(1)
        self.assertEqual(root_hash, artifact_root_sha256(first_inventory))
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])

        (output / "stale.txt").write_text("stale", encoding="utf-8")
        unknown = output / "unknown-root" / "old.txt"
        unknown.parent.mkdir()
        unknown.write_text("old", encoding="utf-8")
        sibling = self.sandbox.root / "dist" / "beta-store"
        sibling.mkdir()
        (sibling / "keep.txt").write_text("keep", encoding="utf-8")
        self.sandbox.clear_calls()

        replacement = self.sandbox.run(*arguments, cwd=self.sandbox.root)
        self.assertEqual(replacement.returncode, 0, replacement.stderr)
        self.assertEqual(artifact_inventory(output), first_inventory)
        self.assertFalse((output / "stale.txt").exists())
        self.assertFalse((output / "unknown-root").exists())
        self.assertEqual((sibling / "keep.txt").read_text(encoding="utf-8"), "keep")
        self.assertFalse(any(path.name.startswith(".alpha-store.") for path in output.parent.iterdir()))
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_build_outside_project_fails_without_partial_artifact(self) -> None:
        outside = self.sandbox.root.parent / "outside" / "alpha-store"
        completed = self.sandbox.run(
            "build",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--out",
            str(outside),
        )

        self.assertEqual(completed.returncode, 1)
        self.assertEqual(completed.stdout, "")
        self.assertIn("materialize validate", completed.stderr)
        self.assertIn("guidance=", completed.stderr)
        self.assertFalse(outside.exists())
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_missing_required_flags_have_product_categories_and_no_json(self) -> None:
        cases = [
            ("missing check store", ("check", "--json"), "--store"),
            ("bare check store", ("check", "--store"), "--store"),
            ("check store before option", ("check", "--store", "--json"), "--store"),
            ("equals-empty check store", ("check", "--store=", "--json"), "--store"),
            ("explicit-empty check store", ("check", "--store", "", "--json"), "--store"),
            (
                "missing build store",
                ("build", "--out", "dist/alpha-store"),
                "--store",
            ),
            (
                "bare build store",
                ("build", "--out", "dist/alpha-store", "--store"),
                "--store",
            ),
            (
                "build store before option",
                ("build", "--store", "--out", "dist/alpha-store"),
                "--store",
            ),
            (
                "equals-empty build store",
                ("build", "--store=", "--out", "dist/alpha-store"),
                "--store",
            ),
            (
                "explicit-empty build store",
                ("build", "--store", "", "--out", "dist/alpha-store"),
                "--store",
            ),
            ("missing build out", ("build", "--store", "alpha-store"), "--out"),
            ("bare build out", ("build", "--store", "alpha-store", "--out"), "--out"),
            (
                "build out before option",
                ("build", "--store", "alpha-store", "--out", "--root", "."),
                "--out",
            ),
            (
                "equals-empty build out",
                ("build", "--store", "alpha-store", "--out="),
                "--out",
            ),
            (
                "explicit-empty build out",
                ("build", "--store", "alpha-store", "--out", ""),
                "--out",
            ),
        ]

        for label, arguments, flag in cases:
            with self.subTest(label=label):
                completed = self.sandbox.run(*arguments)
                self.assertEqual(completed.returncode, 1)
                self.assertEqual(completed.stdout, "")
                self.assertEqual(completed.stderr, f"error: {flag} is required\n")
        self.assertEqual(self.sandbox.git_calls(), [])
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_dash_values_do_not_rewrite_a_later_root_missing_error(self) -> None:
        cases = [
            (
                "separate build out dash",
                ("build", "--store", "alpha-store", "--out", "-", "--root"),
            ),
            ("separate check store dash", ("check", "--store", "-", "--root")),
            (
                "equals build out dash",
                ("build", "--store", "alpha-store", "--out=-", "--root"),
            ),
            ("equals check store dash", ("check", "--store=-", "--root")),
        ]

        for label, arguments in cases:
            with self.subTest(label=label):
                completed = self.sandbox.run(*arguments)
                self.assertEqual(completed.returncode, 1)
                self.assertEqual(completed.stdout, "")
                self.assertIn(
                    "a value is required for '--root <ROOT>'",
                    completed.stderr,
                )
                self.assertNotIn("--store is required", completed.stderr)
                self.assertNotIn("--out is required", completed.stderr)
        self.assertEqual(self.sandbox.git_calls(), [])
        self.assertEqual(self.sandbox.shopify_calls(), [])


if __name__ == "__main__":
    unittest.main()
