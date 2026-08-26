from __future__ import annotations

import json
from pathlib import Path
import re
import socket
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import (
    CompositionSandbox,
    REPOSITORY_ROOT,
    SINGLE_PATCH_DRIFT_BYTES,
    artifact_inventory,
    artifact_root_sha256,
    assert_exact_git_contract,
)


DEV_CONTRACT_FIXTURES = frozenset(
    {
        "dry_run_missing.txt",
        "plan_existing_runtime.json",
        "plan_missing_runtime.json",
        "plan_unique_worktree.json",
        "shopify_theme_new.toml",
        "worktree_v2.json",
    }
)


def render_dev_contract_fixture(name: str, root: Path, *, port: int | None = None) -> bytes:
    if name not in DEV_CONTRACT_FIXTURES:
        raise AssertionError(f"untracked dev contract fixture: {name}")
    expected = (
        REPOSITORY_ROOT / "tests" / "fixtures" / "dev_contract" / name
    ).read_bytes()
    if port is not None:
        expected = expected.replace(b"49321", str(port).encode("ascii"))
    return expected.replace(b"<ROOT>", str(root).encode("utf-8"))


class DevContractFixtureReaderTests(unittest.TestCase):
    def test_reader_preserves_lexical_bytes_and_only_replaces_approved_placeholders(
        self,
    ) -> None:
        synthetic_fixture = (
            b'{  "z": [1,2],\n'
            b' "escaped": "\\u003cROOT\\u003e", "root":"<ROOT>",\n'
            b' "port":49321, "text":"49321", "a":1 }\n'
        )
        expected = (
            b'{  "z": [1,2],\n'
            b' "escaped": "\\u003cROOT\\u003e", '
            b'"root":"/synthetic/root-49321",\n'
            b' "port":55123, "text":"55123", "a":1 }\n'
        )

        with mock.patch.object(Path, "read_bytes", return_value=synthetic_fixture):
            actual = render_dev_contract_fixture(
                "plan_unique_worktree.json",
                Path("/synthetic/root-49321"),
                port=55123,
            )

        self.assertEqual(actual, expected)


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
        self.assertEqual(
            completed.stdout.encode("utf-8"),
            render_dev_contract_fixture(
                "plan_unique_worktree.json", self.sandbox.root, port=port
            ),
        )
        self.assertEqual(
            state_path.read_bytes(),
            render_dev_contract_fixture(
                "worktree_v2.json", self.sandbox.root, port=port
            ),
        )
        unique_toml = (self.sandbox.root / "shopify.theme.toml").read_bytes()
        self.assertIn(b"[environments.dev-alpha-store-wt-0123456789ab]\n", unique_toml)
        self.assertIn(f"port = {port}\n".encode("ascii"), unique_toml)
        self.assertFalse(
            (self.sandbox.root / ".runtime" / "shopify" / "alpha-store").exists()
        )
        self.assertEqual(self.sandbox.shopify_calls(), [])
        assert_exact_git_contract(self, self.sandbox)

    def test_missing_runtime_dry_run_consumes_exact_json_human_and_toml_fixtures(
        self,
    ) -> None:
        self.sandbox.install_unique_dev_contract_inputs()

        completed = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--dry-run",
            "--json",
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        self.assertEqual(
            completed.stdout.encode("utf-8"),
            render_dev_contract_fixture("plan_missing_runtime.json", self.sandbox.root),
        )
        self.assertEqual(
            (self.sandbox.root / "shopify.theme.toml").read_bytes(),
            render_dev_contract_fixture("shopify_theme_new.toml", self.sandbox.root),
        )
        self.assertFalse(
            (self.sandbox.root / ".runtime" / "shopify" / "alpha-store").exists()
        )
        self.assertFalse(
            (self.sandbox.root / ".runtime" / "shopify" / "worktree-dev.json").exists()
        )
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])

        self.sandbox.clear_calls()
        human = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--dry-run",
        )
        self.assertEqual(human.returncode, 0, human.stderr)
        self.assertEqual(human.stderr, "")
        self.assertEqual(
            human.stdout.encode("utf-8"),
            render_dev_contract_fixture("dry_run_missing.txt", self.sandbox.root),
        )
        self.assertEqual(
            (self.sandbox.root / "shopify.theme.toml").read_bytes(),
            render_dev_contract_fixture("shopify_theme_new.toml", self.sandbox.root),
        )
        assert_exact_git_contract(self, self.sandbox)
        self.assertEqual(self.sandbox.shopify_calls(), [])

    def test_existing_runtime_dry_run_consumes_exact_json_and_toml_fixtures(
        self,
    ) -> None:
        self.sandbox.install_unique_dev_contract_inputs()
        runtime = self.sandbox.root / ".runtime" / "shopify" / "alpha-store"
        (runtime / "assets").mkdir(parents=True)
        unmanaged = runtime / "assets" / "unmanaged.js"
        unmanaged.write_bytes(b"unmanaged\n")

        completed = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--dry-run",
            "--json",
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        self.assertEqual(
            completed.stdout.encode("utf-8"),
            render_dev_contract_fixture("plan_existing_runtime.json", self.sandbox.root),
        )
        self.assertEqual(
            (self.sandbox.root / "shopify.theme.toml").read_bytes(),
            render_dev_contract_fixture("shopify_theme_new.toml", self.sandbox.root),
        )
        self.assertEqual(unmanaged.read_bytes(), b"unmanaged\n")
        self.assertFalse(
            (self.sandbox.root / ".runtime" / "shopify" / "worktree-dev.json").exists()
        )
        assert_exact_git_contract(self, self.sandbox)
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


class DevLifecycleCliBlackBoxTests(unittest.TestCase):
    def setUp(self) -> None:
        self.sandbox = CompositionSandbox()
        self.sandbox.install_unique_dev_contract_inputs()
        self.expected_shopify_calls = 0

    def tearDown(self) -> None:
        try:
            calls = self.sandbox.shopify_calls()
            self.assertEqual(len(calls), self.expected_shopify_calls, calls)
            self.assertNotIn("delete", [call["argv"][1] for call in calls])
        finally:
            self.sandbox.close()

    def free_port(self) -> int:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("127.0.0.1", 0))
            return listener.getsockname()[1]

    def install_existing_runtime(self) -> Path:
        runtime = self.sandbox.root / ".runtime" / "shopify" / "alpha-store"
        (runtime / "assets").mkdir(parents=True)
        (runtime / "assets" / "unmanaged.txt").write_text(
            "unmanaged\n", encoding="utf-8"
        )
        return runtime

    def run_unique(self, scenario: str):
        self.sandbox.environment["COMPOSER_FAKE_SHOPIFY_SCENARIO"] = scenario
        return self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--worktree-dev",
            "--port",
            str(self.free_port()),
            "--watch=false",
        )

    def test_existing_context_lists_then_devs_with_exact_appended_id(self) -> None:
        runtime = self.install_existing_runtime()
        self.sandbox.seed_v2_worktree_state()
        self.expected_shopify_calls = 2

        completed = self.run_unique("unique-existing")

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertIn(
            "development theme resolved: id=004242 context=Development (012345-alpha-host)\n",
            completed.stdout,
        )
        self.assertIn(
            "development themes: shopify theme list --store example.myshopify.com --role development --json\n",
            completed.stdout,
        )
        self.assertIn(
            "cleanup is manual; stopping dev does not delete the theme: "
            "shopify theme delete --store example.myshopify.com --theme 004242\n",
            completed.stdout,
        )
        self.assertNotIn("list-captured-hidden", completed.stdout)
        self.assertIn("fake-list-stderr\n", completed.stderr)
        self.assertIn("fake-dev-stderr\n", completed.stderr)

        calls = self.sandbox.shopify_calls()
        self.assertEqual([call["argv"][1] for call in calls], ["list", "dev"])
        self.assertEqual(
            calls[0],
            {
                "agent_ids": "s:shopify-theme-composer|r:dev-hot-reload",
                "agent_info": "n:shopify-theme-composer|v:0.1.0|p:none|m:none",
                "argv": [
                    "theme",
                    "list",
                    "--store",
                    "example.myshopify.com",
                    "--role",
                    "development",
                    "--name",
                    "Development (012345-alpha-host)",
                    "--json",
                    "--no-color",
                ],
                "cwd": str(self.sandbox.root),
            },
        )
        self.assertEqual(calls[1]["argv"][-2:], ["--theme", "004242"])
        self.assertEqual(calls[1]["argv"][0:4], ["theme", "dev", "--environment", "dev-alpha-store-wt-0123456789ab"])
        self.assertIn(str(runtime), calls[1]["argv"])

    def test_absent_context_pushes_once_and_nonzero_valid_allocation_continues(self) -> None:
        self.install_existing_runtime()
        self.sandbox.seed_v2_worktree_state()
        self.expected_shopify_calls = 3

        completed = self.run_unique("unique-absent")

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertIn("development theme resolved: id=424242", completed.stdout)
        self.assertNotIn("push-captured-hidden", completed.stdout)
        calls = self.sandbox.shopify_calls()
        self.assertEqual(
            [call["argv"][1] for call in calls], ["list", "push", "dev"]
        )
        self.assertEqual(calls[2]["argv"][-2:], ["--theme", "424242"])

    def test_child_positive_exit_is_the_cli_exit_and_streams_remain_separate(self) -> None:
        self.install_existing_runtime()
        self.sandbox.environment["COMPOSER_FAKE_SHOPIFY_SCENARIO"] = "dev-exit-23"
        self.expected_shopify_calls = 1

        completed = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--theme",
            "explicit-theme",
            "--watch=false",
        )

        self.assertEqual(completed.returncode, 23)
        self.assertTrue(completed.stdout.endswith("fake-dev-stdout\n"))
        self.assertIn("fake-dev-stderr\n", completed.stderr)
        self.assertIn("dev-shopify-exited", completed.stderr)
        arguments = self.sandbox.shopify_calls()[0]["argv"]
        self.assertLess(arguments.index("--theme"), arguments.index("--path"))

    def test_missing_runtime_pull_success_precedes_dev(self) -> None:
        self.sandbox.environment["COMPOSER_FAKE_SHOPIFY_SCENARIO"] = "pull-success"
        self.expected_shopify_calls = 2

        completed = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--watch=false",
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertLess(
            completed.stdout.index("runtime hydration:"),
            completed.stdout.index("fake-pull-stdout"),
        )
        self.assertLess(
            completed.stdout.index("fake-pull-stdout"),
            completed.stdout.index("dev plan for alpha-store:"),
        )
        self.assertEqual(
            [call["argv"][1] for call in self.sandbox.shopify_calls()],
            ["pull", "dev"],
        )
        self.assertTrue(
            (
                self.sandbox.root
                / ".runtime"
                / "shopify"
                / "alpha-store"
                / "assets"
                / "pulled.txt"
            ).is_file()
        )

    def test_missing_runtime_pull_success_then_default_watch_allocates_and_runs_child(
        self,
    ) -> None:
        self.sandbox.environment["COMPOSER_FAKE_SHOPIFY_SCENARIO"] = "pull-success"
        self.sandbox.seed_v2_worktree_state()
        self.expected_shopify_calls = 3

        completed = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--worktree-dev",
            "--port",
            str(self.free_port()),
        )

        calls = self.sandbox.shopify_calls()
        self.assertEqual(
            [call["argv"][1] for call in calls], ["pull", "list", "dev"]
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        hydration = completed.stdout.index("runtime hydration:")
        pull = completed.stdout.index("fake-pull-stdout\n")
        plan = completed.stdout.index("dev plan for alpha-store:")
        target = completed.stdout.index("dev target: store=alpha-store")
        self.assertLess(hydration, pull)
        self.assertLess(pull, plan)
        self.assertLess(plan, target)
        resolving = completed.stdout.index("resolving isolated Development theme:")
        self.assertLess(target, resolving)
        self.assertIn("fake-pull-stderr\n", completed.stderr)
        self.assertIn("fake-list-stderr\n", completed.stderr)
        self.assertIn("fake-dev-stderr\n", completed.stderr)
        self.assertNotIn("fake-push-stderr\n", completed.stderr)
        self.assertNotIn("delete", [call["argv"][1] for call in calls])
        runtime = self.sandbox.root / ".runtime" / "shopify" / "alpha-store"
        self.assertTrue((runtime / "assets" / "pulled.txt").is_file())
        self.assertTrue((runtime / "layout" / "theme.liquid").is_file())
        self.assertTrue((self.sandbox.root / "shopify.theme.toml").is_file())
        self.assertTrue(
            (
                self.sandbox.root
                / ".runtime"
                / "shopify"
                / "worktree-dev.json"
            ).is_file()
        )

    def test_positive_pull_failure_retains_partial_runtime_and_exact_exit(self) -> None:
        self.sandbox.environment["COMPOSER_FAKE_SHOPIFY_SCENARIO"] = "pull-fail-17"
        self.expected_shopify_calls = 1

        completed = self.sandbox.run(
            "dev",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--watch=false",
        )

        self.assertEqual(completed.returncode, 17)
        self.assertIn("runtime hydration:", completed.stdout)
        self.assertIn("fake-pull-stdout", completed.stdout)
        self.assertNotIn("dev target:", completed.stdout)
        self.assertIn("dev-runtime-hydration-failed", completed.stderr)
        self.assertIn("retained", completed.stderr)
        self.assertEqual(self.sandbox.shopify_calls()[0]["argv"][1], "pull")
        self.assertTrue(
            (
                self.sandbox.root
                / ".runtime"
                / "shopify"
                / "alpha-store"
                / "assets"
                / "pulled.txt"
            ).is_file()
        )
        self.assertTrue((self.sandbox.root / "shopify.theme.toml").is_file())


if __name__ == "__main__":
    unittest.main()
