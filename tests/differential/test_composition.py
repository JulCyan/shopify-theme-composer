from __future__ import annotations

import copy
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import stat
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import (
    CompositionSandbox,
    SINGLE_PATCH_DRIFT_BYTES,
    artifact_inventory,
    artifact_root_sha256,
    assert_exact_git_contract,
    composer_binary,
)


AUDIT_BASELINE = "6fae358a6dcecb51dbc77ae775e2bf3fa665b850"
AUDITED_ORACLE_SHA256 = (
    "6e0536a8a4f4d3d3b2baf0ab1dd94ee25b09dc33e1e34d5a19888458d5a4770b"
)


class PathNormalizationContractTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory(prefix="composer-normalization-")
        self.root = Path(self.temporary.name).resolve() / "project"
        (self.root / "src").mkdir(parents=True)
        (self.root / "stores" / "alpha-store").mkdir(parents=True)
        self.report = {
            "source_root": str(self.root / "src"),
            "store_root": str(self.root / "stores" / "alpha-store"),
        }

    def tearDown(self) -> None:
        self.temporary.cleanup()

    def test_rejects_lexical_parent_alias_instead_of_resolving_it(self) -> None:
        for field in ("source_root", "store_root"):
            with self.subTest(field=field):
                expected = Path(self.report[field])
                alias_ancestor = expected.parent / f"{field}-alias-ancestor"
                alias_ancestor.mkdir()
                report = copy.deepcopy(self.report)
                report[field] = str(alias_ancestor / ".." / expected.name)

                with self.assertRaisesRegex(
                    AssertionError, f"{field} raw path mismatch"
                ):
                    normalize_project_paths(report, self.root)

    def test_rejects_symlink_alias_instead_of_resolving_it(self) -> None:
        for field in ("source_root", "store_root"):
            with self.subTest(field=field):
                expected = Path(self.report[field])
                alias = expected.parent / f"{field}-alias"
                try:
                    alias.symlink_to(expected, target_is_directory=True)
                except (NotImplementedError, OSError) as error:
                    self.skipTest(f"directory symlink unavailable: {error}")
                report = copy.deepcopy(self.report)
                report[field] = str(alias)

                with self.assertRaisesRegex(
                    AssertionError, f"{field} raw path mismatch"
                ):
                    normalize_project_paths(report, self.root)


class OracleRunnerGateTests(unittest.TestCase):
    TARGET = (
        "tests.differential.test_composition.CompositionDifferentialTests."
        "test_common_check_json_matches_after_narrow_normalization"
    )

    def run_target(self, oracle: Path | None) -> subprocess.CompletedProcess[str]:
        environment = os.environ.copy()
        if oracle is None:
            environment.pop("SHOPIFY_THEME_COMPOSER_GO_ORACLE", None)
        else:
            environment["SHOPIFY_THEME_COMPOSER_GO_ORACLE"] = str(oracle)
        return subprocess.run(
            [sys.executable, "-m", "unittest", self.TARGET, "-v"],
            cwd=Path(__file__).resolve().parents[2],
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="strict",
            timeout=30,
            check=False,
        )

    def test_unset_oracle_is_an_explicit_skip(self) -> None:
        completed = self.run_target(None)

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stdout, "")
        self.assertIn("skipped", completed.stderr)
        self.assertIn("SHOPIFY_THEME_COMPOSER_GO_ORACLE is unset", completed.stderr)

    def test_missing_and_nonexecutable_oracles_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory(prefix="composer-oracle-gate-") as temporary:
            temporary_root = Path(temporary)
            missing = temporary_root / "missing-oracle"
            nonexecutable = temporary_root / "nonexecutable-oracle"
            nonexecutable.write_bytes(b"neutral nonexecutable oracle placeholder\n")
            nonexecutable.chmod(0o644)

            for label, oracle in (("missing", missing), ("nonexecutable", nonexecutable)):
                with self.subTest(label=label):
                    completed = self.run_target(oracle)
                    self.assertNotEqual(completed.returncode, 0)
                    self.assertEqual(completed.stdout, "")
                    self.assertIn(
                        "must name a regular executable file",
                        completed.stderr,
                    )
                    self.assertNotIn("skipped", completed.stderr)

    def test_executable_oracle_with_wrong_sha256_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory(prefix="composer-oracle-drift-") as temporary:
            drifted = Path(temporary) / "drifted-oracle"
            drifted.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            drifted.chmod(0o755)

            completed = self.run_target(drifted)

        self.assertNotEqual(completed.returncode, 0)
        self.assertEqual(completed.stdout, "")
        self.assertIn("SHA-256 drifted", completed.stderr)
        self.assertNotIn("skipped", completed.stderr)


class CompositionDifferentialTests(unittest.TestCase):
    def setUp(self) -> None:
        oracle_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_ORACLE")
        if oracle_value is None:
            self.skipTest(
                "SHOPIFY_THEME_COMPOSER_GO_ORACLE is unset; optional exact-baseline "
                f"{AUDIT_BASELINE} differential is skipped"
            )
        self.oracle = Path(oracle_value)
        try:
            oracle_mode = self.oracle.lstat().st_mode
        except OSError:
            oracle_mode = 0
        if not stat.S_ISREG(oracle_mode) or not os.access(self.oracle, os.X_OK):
            self.fail(
                "SHOPIFY_THEME_COMPOSER_GO_ORACLE must name a regular executable file for audited "
                f"baseline expectation {AUDIT_BASELINE}: {self.oracle}"
            )
        actual_sha256 = hashlib.sha256(self.oracle.read_bytes()).hexdigest()
        if actual_sha256 != AUDITED_ORACLE_SHA256:
            self.fail(
                "SHOPIFY_THEME_COMPOSER_GO_ORACLE SHA-256 drifted from the caller-provided "
                f"audited executable: expected {AUDITED_ORACLE_SHA256}, got {actual_sha256}"
            )
        self.oracle = self.oracle.resolve()
        self.rust = CompositionSandbox()
        self.reference = CompositionSandbox()

    def tearDown(self) -> None:
        if hasattr(self, "rust"):
            self.rust.close()
        if hasattr(self, "reference"):
            self.reference.close()

    def test_dev_parser_go_int_bool_and_duration_boundaries_match(self) -> None:
        cases = [
            ("int-octal", ("dev", "--port", "010")),
            ("int-hex", ("dev", "--port", "0x2450")),
            ("int-binary", ("dev", "--port", "0b10")),
            ("int-underscore", ("dev", "--port", "1_000")),
            ("int-signed", ("dev", "--port", "-0x1")),
            ("int-invalid-octal", ("dev", "--port", "08")),
            (
                "int-overflow",
                ("dev", "--port", "9223372036854775808"),
            ),
            *[
                (f"bool-{value}", ("dev", f"--watch={value}"))
                for value in (
                    "1",
                    "t",
                    "T",
                    "TRUE",
                    "true",
                    "True",
                    "0",
                    "f",
                    "F",
                    "FALSE",
                    "false",
                    "False",
                    "yes",
                )
            ],
            (
                "duration-wrap-positive",
                (
                    "dev",
                    "--watch-interval",
                    "9223372036854775808ns9223372036854775808ns",
                ),
            ),
            (
                "duration-wrap-negative",
                (
                    "dev",
                    "--watch-interval",
                    "-9223372036854775808ns9223372036854775808ns",
                ),
            ),
            (
                "duration-overflow",
                ("dev", "--watch-interval", "9223372036854775808ns1ns"),
            ),
        ]

        for label, arguments in cases:
            with self.subTest(label=label):
                rust = self.rust.run(*arguments, binary=composer_binary())
                reference = self.reference.run(*arguments, binary=self.oracle)

                self.assertEqual(rust.returncode, reference.returncode)
                self.assertEqual(rust.stdout, reference.stdout)
                self.assertEqual(
                    "--store is required" in rust.stderr,
                    "--store is required" in reference.stderr,
                )

        self.assertEqual(self.rust.git_calls(), [])
        self.assertEqual(self.reference.git_calls(), [])
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])

    def test_common_check_json_matches_after_narrow_normalization(self) -> None:
        rust = self.rust.run(
            "check",
            "--root",
            str(self.rust.root),
            "--store",
            "alpha-store",
            "--json",
            binary=composer_binary(),
        )
        reference = self.reference.run(
            "check",
            "--root",
            str(self.reference.root),
            "--store",
            "alpha-store",
            "--json",
            binary=self.oracle,
        )

        self.assertEqual(rust.returncode, reference.returncode)
        self.assertEqual(rust.stderr, reference.stderr)
        rust_report = json.loads(rust.stdout)
        reference_report = json.loads(reference.stdout)
        self.assertNotIn("repository_hygiene", rust_report)
        self.assertIn("repository_hygiene", reference_report)
        reference_report.pop("repository_hygiene")
        self.assertEqual(
            normalize_project_paths(rust_report, self.rust.root),
            normalize_project_paths(reference_report, self.reference.root),
        )
        self.assertTrue(rust.stdout.endswith("\n"))
        self.assertTrue(reference.stdout.endswith("\n"))
        assert_exact_git_contract(self, self.rust)
        assert_exact_git_contract(self, self.reference)
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])

    def test_deploy_plan_artifact_report_and_runtime_authority_match(self) -> None:
        run_id = "differential-artifact"
        rust = self.rust.run(
            "deploy-plan",
            "--root",
            str(self.rust.root),
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
            "--run-id",
            run_id,
            "--json",
            binary=composer_binary(),
        )
        reference = self.reference.run(
            "deploy-plan",
            "--root",
            str(self.reference.root),
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
            "--run-id",
            run_id,
            "--json",
            binary=self.oracle,
        )

        self.assertEqual(rust.returncode, 0, rust.stderr)
        self.assertEqual(reference.returncode, 0, reference.stderr)
        self.assertEqual(rust.stderr, reference.stderr)
        rust_stdout = json.loads(rust.stdout)
        reference_stdout = json.loads(reference.stdout)
        self.assertNotIn("evidence_finalize", rust_stdout)
        self.assertEqual(
            set(reference_stdout) - set(rust_stdout),
            {"evidence_finalize"},
            "the OpenSpec-native finalization defer is the only stdout field divergence",
        )
        reference_stdout.pop("evidence_finalize")
        self.assertEqual(
            normalize_deploy_report_paths(rust_stdout, self.rust.root),
            normalize_deploy_report_paths(reference_stdout, self.reference.root),
        )

        rust_runtime = (
            self.rust.root
            / ".runtime"
            / "deploy-plan"
            / "alpha-store"
            / run_id
        )
        reference_runtime = (
            self.reference.root
            / ".runtime"
            / "deploy-plan"
            / "alpha-store"
            / run_id
        )
        rust_report_bytes = (rust_runtime / "reports" / "deploy-plan.json").read_bytes()
        reference_report_bytes = (
            reference_runtime / "reports" / "deploy-plan.json"
        ).read_bytes()
        self.assertEqual(
            top_level_json_keys(rust_report_bytes),
            top_level_json_keys(reference_report_bytes),
        )
        self.assertEqual(
            normalize_deploy_report_paths(
                json.loads(rust_report_bytes), self.rust.root
            ),
            normalize_deploy_report_paths(
                json.loads(reference_report_bytes), self.reference.root
            ),
        )

        rust_manifest = json.loads((rust_runtime / "run-manifest.json").read_bytes())
        reference_manifest = json.loads(
            (reference_runtime / "run-manifest.json").read_bytes()
        )
        for manifest in (rust_manifest, reference_manifest):
            self.assertEqual(manifest["status"], "succeeded")
            self.assertFalse(manifest["remote_write"])
            self.assertEqual(manifest["source_commit"], "a" * 40)
            self.assertEqual(len(manifest["artifacts"]), 2)
        rust_evaluation = rust_manifest["artifacts"][0]
        reference_evaluation = reference_manifest["artifacts"][0]
        self.assertEqual(rust_evaluation, reference_evaluation)
        self.assertEqual(
            (rust_runtime / rust_evaluation["path"]).read_bytes(),
            (reference_runtime / reference_evaluation["path"]).read_bytes(),
        )
        self.assertEqual(
            artifact_inventory(self.rust.root / "dist" / "alpha-store"),
            artifact_inventory(self.reference.root / "dist" / "alpha-store"),
        )
        self.assertEqual(len(self.rust.git_calls()), 10)
        self.assertEqual(len(self.reference.git_calls()), 10)
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])

    def test_unique_dev_explicit_port_matches_common_plan_state_and_toml_contract(
        self,
    ) -> None:
        for sandbox in (self.rust, self.reference):
            sandbox.install_unique_dev_contract_inputs()
            sandbox.seed_v2_worktree_state()
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]

        arguments = (
            "dev",
            "--root",
            None,
            "--store",
            "alpha-store",
            "--worktree-dev",
            "--port",
            str(port),
            "--dry-run",
            "--json",
        )
        rust_arguments = tuple(
            str(self.rust.root) if argument is None else argument for argument in arguments
        )
        reference_arguments = tuple(
            str(self.reference.root) if argument is None else argument
            for argument in arguments
        )
        rust = self.rust.run(*rust_arguments, binary=composer_binary())
        reference = self.reference.run(*reference_arguments, binary=self.oracle)

        self.assertEqual(rust.returncode, 0, rust.stderr)
        self.assertEqual(reference.returncode, 0, reference.stderr)
        self.assertEqual(rust.stderr, "")
        self.assertEqual(reference.stderr, "")
        self.assertTrue(rust.stdout.endswith("\n"))
        self.assertTrue(reference.stdout.endswith("\n"))
        self.assertFalse(rust.stdout.endswith("\n\n"))
        self.assertFalse(reference.stdout.endswith("\n\n"))
        rust_plan = json.loads(rust.stdout)
        reference_plan = json.loads(reference.stdout)
        self.assertNotIn("legacy_slot", rust_plan)
        self.assertEqual(
            set(reference_plan) - set(rust_plan),
            {"legacy_slot"},
            "only the approved nonproduct Go legacy field may be excluded",
        )
        reference_plan.pop("legacy_slot")
        self.assertEqual(
            normalize_dev_plan_paths(rust_plan, self.rust.root),
            normalize_dev_plan_paths(reference_plan, self.reference.root),
        )
        rust_state = (
            self.rust.root / ".runtime" / "shopify" / "worktree-dev.json"
        ).read_bytes()
        reference_state = (
            self.reference.root / ".runtime" / "shopify" / "worktree-dev.json"
        ).read_bytes()
        self.assertEqual(rust_state, reference_state)
        self.assertEqual(
            json.loads(rust_state)["ports"],
            {"alpha-store": port},
        )
        rust_toml = (self.rust.root / "shopify.theme.toml").read_bytes().splitlines(
            keepends=True
        )
        reference_toml = (
            self.reference.root / "shopify.theme.toml"
        ).read_bytes().splitlines(keepends=True)
        self.assertEqual(
            rust_toml[0],
            b"# Local Shopify CLI environments generated by shopify-theme-composer.\n",
        )
        self.assertTrue(
            reference_toml[0].startswith(
                b"# Local Shopify CLI environments generated by "
            )
        )
        self.assertTrue(reference_toml[0].endswith(b".\n"))
        self.assertNotEqual(reference_toml[0], rust_toml[0])
        self.assertEqual(
            rust_toml[1:],
            reference_toml[1:],
            "the deliberate product-token header divergence is the only TOML delta",
        )
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])

    def test_replacement_build_artifact_hash_modes_and_stream_facts_match(self) -> None:
        for sandbox in (self.rust, self.reference):
            output = sandbox.root / "dist" / "alpha-store"
            (output / "unknown-root").mkdir(parents=True)
            (output / "unknown-root" / "stale.txt").write_text("stale", encoding="utf-8")
            sibling = sandbox.root / "dist" / "beta-store"
            sibling.mkdir()
            (sibling / "keep.txt").write_text("keep", encoding="utf-8")

        arguments = (
            "build",
            "--root",
            ".",
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
        )
        rust = self.rust.run(*arguments, binary=composer_binary(), cwd=self.rust.root)
        reference = self.reference.run(*arguments, binary=self.oracle, cwd=self.reference.root)

        self.assertEqual(rust.returncode, reference.returncode)
        self.assertEqual(rust.stderr, reference.stderr)
        self.assertEqual(rust.stdout, reference.stdout)
        self.assertEqual(
            parse_build_facts(rust.stdout),
            {
                "store": "alpha-store",
                "out": "dist/alpha-store",
                "overlays": "true",
                "status": "ready",
                "deliverable": "true",
                "root_sha256": parse_build_facts(reference.stdout)["root_sha256"],
            },
        )

        rust_output = self.rust.root / "dist" / "alpha-store"
        reference_output = self.reference.root / "dist" / "alpha-store"
        rust_inventory = artifact_inventory(rust_output)
        reference_inventory = artifact_inventory(reference_output)
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            parse_build_facts(rust.stdout)["root_sha256"],
            parse_build_facts(reference.stdout)["root_sha256"],
        )
        for sandbox, output in (
            (self.rust, rust_output),
            (self.reference, reference_output),
        ):
            self.assertFalse((output / "unknown-root").exists())
            self.assertFalse((output / "manifest.json").exists())
            self.assertFalse((output / "patches.json").exists())
            self.assertEqual(
                (sandbox.root / "dist" / "beta-store" / "keep.txt").read_text(
                    encoding="utf-8"
                ),
                "keep",
            )
            assert_exact_git_contract(self, sandbox)
            self.assertEqual(sandbox.shopify_calls(), [])

    def test_registered_ready_replacement_check_and_build_match(self) -> None:
        rust_fixture = self.rust.install_single_patch()
        reference_fixture = self.reference.install_single_patch()

        rust_check = self.rust.run(
            "check",
            "--root",
            str(self.rust.root),
            "--store",
            "alpha-store",
            "--json",
            binary=composer_binary(),
        )
        reference_check = self.reference.run(
            "check",
            "--root",
            str(self.reference.root),
            "--store",
            "alpha-store",
            "--json",
            binary=self.oracle,
        )

        self.assertEqual(rust_check.returncode, reference_check.returncode)
        self.assertEqual(rust_check.stderr, reference_check.stderr)
        rust_report = json.loads(rust_check.stdout)
        reference_report = json.loads(reference_check.stdout)
        self.assertNotIn("repository_hygiene", rust_report)
        self.assertIn("repository_hygiene", reference_report)
        reference_report.pop("repository_hygiene")
        self.assertEqual(
            reference_report["overlay_governance"]["evaluation"]["schemaVersion"],
            2,
        )
        self.assertEqual(
            normalize_project_paths(rust_report, self.rust.root),
            normalize_project_paths(reference_report, self.reference.root),
        )
        self.assertTrue(rust_check.stdout.endswith("\n"))
        self.assertTrue(reference_check.stdout.endswith("\n"))
        assert_exact_git_contract(self, self.rust, rust_fixture)
        assert_exact_git_contract(self, self.reference, reference_fixture)
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])

        self.rust.clear_calls()
        self.reference.clear_calls()
        arguments = (
            "build",
            "--root",
            ".",
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
        )
        rust_build = self.rust.run(
            *arguments, binary=composer_binary(), cwd=self.rust.root
        )
        reference_build = self.reference.run(
            *arguments, binary=self.oracle, cwd=self.reference.root
        )

        self.assertEqual(rust_build.returncode, reference_build.returncode)
        self.assertEqual(rust_build.stderr, reference_build.stderr)
        self.assertEqual(rust_build.stdout, reference_build.stdout)
        self.assertEqual(
            artifact_inventory(self.rust.root / "dist" / "alpha-store"),
            artifact_inventory(self.reference.root / "dist" / "alpha-store"),
        )
        self.assertEqual(
            (self.rust.root / "dist" / "alpha-store" / rust_fixture.path).read_bytes(),
            rust_fixture.current_overlay_bytes,
        )
        self.assertEqual(
            (
                self.reference.root
                / "dist"
                / "alpha-store"
                / reference_fixture.path
            ).read_bytes(),
            reference_fixture.current_overlay_bytes,
        )
        assert_exact_git_contract(self, self.rust, rust_fixture)
        assert_exact_git_contract(self, self.reference, reference_fixture)
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])

    def test_registered_drift_without_intent_matches_blocked_contract(self) -> None:
        rust_fixture = self.rust.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )
        reference_fixture = self.reference.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )

        rust = self.rust.run(
            "check",
            "--root",
            str(self.rust.root),
            "--store",
            "alpha-store",
            "--json",
            binary=composer_binary(),
        )
        reference = self.reference.run(
            "check",
            "--root",
            str(self.reference.root),
            "--store",
            "alpha-store",
            "--json",
            binary=self.oracle,
        )

        self.assertEqual(rust.returncode, reference.returncode)
        self.assertEqual(rust.returncode, 1)
        assert_blocked_error_contract(self, rust.stderr)
        assert_blocked_error_contract(self, reference.stderr)
        rust_report = json.loads(rust.stdout)
        reference_report = json.loads(reference.stdout)
        self.assertNotIn("repository_hygiene", rust_report)
        self.assertIn("repository_hygiene", reference_report)
        reference_report.pop("repository_hygiene")
        self.assertEqual(
            normalize_project_paths(rust_report, self.rust.root),
            normalize_project_paths(reference_report, self.reference.root),
        )
        patch = rust_report["overlay_governance"]["evaluation"]["patches"][0]
        self.assertEqual(patch["effectiveState"], "review-required")
        self.assertEqual(
            [finding["code"] for finding in patch["findings"]],
            ["payload_content_drift"],
        )
        for sandbox, fixture in (
            (self.rust, rust_fixture),
            (self.reference, reference_fixture),
        ):
            self.assertFalse((sandbox.root / ".runtime").exists())
            self.assertFalse((sandbox.root / "dist").exists())
            assert_exact_git_contract(self, sandbox, fixture)
            self.assertEqual(sandbox.shopify_calls(), [])

    def test_review_intent_runtime_replacement_matches_current_bytes_and_side_effects(
        self,
    ) -> None:
        rust_fixture = self.rust.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )
        reference_fixture = self.reference.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )
        for sandbox in (self.rust, self.reference):
            output = sandbox.root / ".runtime" / "review" / "alpha-store"
            (output / "unknown-root").mkdir(parents=True)
            (output / "unknown-root" / "stale.txt").write_text(
                "stale", encoding="utf-8"
            )
            sibling = sandbox.root / ".runtime" / "review" / "beta-store"
            sibling.mkdir(parents=True)
            (sibling / "keep.txt").write_text("keep", encoding="utf-8")
            dist = sandbox.root / "dist" / "alpha-store"
            dist.mkdir(parents=True)
            (dist / "keep.txt").write_text(
                "deliverable remains unchanged", encoding="utf-8"
            )

        arguments = (
            "build",
            "--root",
            ".",
            "--store",
            "alpha-store",
            "--out",
            ".runtime/review/alpha-store",
            "--overlay-review-intent",
            "local neutral review",
        )
        rust = self.rust.run(*arguments, binary=composer_binary(), cwd=self.rust.root)
        reference = self.reference.run(
            *arguments, binary=self.oracle, cwd=self.reference.root
        )

        self.assertEqual(rust.returncode, reference.returncode)
        self.assertEqual(rust.returncode, 0)
        self.assertEqual(rust.stderr, reference.stderr)
        self.assertEqual(rust.stderr, "")
        self.assertEqual(rust.stdout, reference.stdout)
        rust_facts = parse_build_facts(rust.stdout)
        reference_facts = parse_build_facts(reference.stdout)
        self.assertEqual(rust_facts, reference_facts)
        self.assertEqual(rust_facts["status"], "review-only")
        self.assertEqual(rust_facts["deliverable"], "false")

        rust_output = self.rust.root / ".runtime" / "review" / "alpha-store"
        reference_output = (
            self.reference.root / ".runtime" / "review" / "alpha-store"
        )
        rust_inventory = artifact_inventory(rust_output)
        reference_inventory = artifact_inventory(reference_output)
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(rust_facts["root_sha256"], artifact_root_sha256(rust_inventory))
        self.assertEqual(
            {entry["path"]: entry for entry in rust_inventory}[rust_fixture.path],
            {
                "path": rust_fixture.path,
                "bytes": SINGLE_PATCH_DRIFT_BYTES,
                "mode": "0100755",
            },
        )
        self.assertNotEqual(
            SINGLE_PATCH_DRIFT_BYTES,
            rust_fixture.reviewed_payload_bytes,
        )
        for sandbox, fixture, output in (
            (self.rust, rust_fixture, rust_output),
            (self.reference, reference_fixture, reference_output),
        ):
            self.assertFalse((output / "unknown-root").exists())
            self.assertEqual(
                (
                    sandbox.root
                    / ".runtime"
                    / "review"
                    / "beta-store"
                    / "keep.txt"
                ).read_text(encoding="utf-8"),
                "keep",
            )
            self.assertEqual(
                (sandbox.root / "dist" / "alpha-store" / "keep.txt").read_text(
                    encoding="utf-8"
                ),
                "deliverable remains unchanged",
            )
            assert_exact_git_contract(self, sandbox, fixture)
            self.assertEqual(sandbox.shopify_calls(), [])

    def test_review_intent_dist_rejection_matches_semantics_and_zero_mutation(
        self,
    ) -> None:
        rust_fixture = self.rust.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )
        reference_fixture = self.reference.install_single_patch(
            current_overlay_bytes=SINGLE_PATCH_DRIFT_BYTES
        )
        before = {}
        for label, sandbox in (("rust", self.rust), ("reference", self.reference)):
            output = sandbox.root / "dist" / "alpha-store"
            output.mkdir(parents=True)
            (output / "keep.txt").write_text("existing artifact", encoding="utf-8")
            sibling = output.parent / ".alpha-store.neutral-sibling"
            sibling.write_text("sibling", encoding="utf-8")
            before[label] = artifact_inventory(output.parent)

        arguments = (
            "build",
            "--root",
            ".",
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
            "--overlay-review-intent",
            "local neutral review",
        )
        rust = self.rust.run(*arguments, binary=composer_binary(), cwd=self.rust.root)
        reference = self.reference.run(
            *arguments, binary=self.oracle, cwd=self.reference.root
        )

        self.assertEqual(rust.returncode, reference.returncode)
        self.assertEqual(rust.returncode, 1)
        self.assertEqual(rust.stdout, reference.stdout)
        self.assertEqual(rust.stdout, "")
        assert_rust_review_output_scope_error_contract(
            self, rust.stderr, "alpha-store"
        )
        assert_frozen_go_review_output_scope_error_contract(self, reference.stderr)
        self.assertEqual(artifact_inventory(self.rust.root / "dist"), before["rust"])
        self.assertEqual(
            artifact_inventory(self.reference.root / "dist"), before["reference"]
        )
        self.assertFalse((self.rust.root / ".runtime").exists())
        self.assertFalse((self.reference.root / ".runtime").exists())
        assert_exact_git_contract(self, self.rust, rust_fixture)
        assert_exact_git_contract(self, self.reference, reference_fixture)
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])


def normalize_project_paths(report: dict, project_root: Path) -> dict:
    normalized = copy.deepcopy(report)
    expected_source = str(project_root / "src")
    expected_store = str(project_root / "stores" / "alpha-store")
    if normalized["source_root"] != expected_source:
        raise AssertionError(
            "source_root raw path mismatch: "
            f"expected {expected_source!r}, got {normalized['source_root']!r}"
        )
    if normalized["store_root"] != expected_store:
        raise AssertionError(
            "store_root raw path mismatch: "
            f"expected {expected_store!r}, got {normalized['store_root']!r}"
        )
    normalized["source_root"] = "<PROJECT>/src"
    normalized["store_root"] = "<PROJECT>/stores/alpha-store"
    return normalized


def normalize_deploy_report_paths(report: dict, project_root: Path) -> dict:
    normalized = copy.deepcopy(report)
    expected = {
        "source_root": str(project_root / "src"),
        "store_root": str(project_root / "stores" / "alpha-store"),
        "overlays_root": str(project_root / "overlays"),
    }
    replacements = {
        "source_root": "<PROJECT>/src",
        "store_root": "<PROJECT>/stores/alpha-store",
        "overlays_root": "<PROJECT>/overlays",
    }
    for field, expected_value in expected.items():
        if normalized[field] != expected_value:
            raise AssertionError(
                f"{field} raw path mismatch: expected {expected_value!r}, "
                f"got {normalized[field]!r}"
            )
        normalized[field] = replacements[field]
    return normalized


def top_level_json_keys(body: bytes) -> list[str]:
    return [
        line.split('"', 2)[1]
        for line in body.decode("utf-8").splitlines()
        if line.startswith('  "')
    ]


def normalize_dev_plan_paths(plan: dict, project_root: Path) -> dict:
    normalized = copy.deepcopy(plan)
    runtime_root = str(project_root / ".runtime" / "shopify" / "alpha-store")
    toml_path = str(project_root / "shopify.theme.toml")
    if normalized["runtime_root"] != runtime_root:
        raise AssertionError(
            "runtime_root raw path mismatch: "
            f"expected {runtime_root!r}, got {normalized['runtime_root']!r}"
        )
    if normalized["toml_path"] != toml_path:
        raise AssertionError(
            "toml_path raw path mismatch: "
            f"expected {toml_path!r}, got {normalized['toml_path']!r}"
        )
    normalized["runtime_root"] = "<PROJECT>/.runtime/shopify/alpha-store"
    normalized["toml_path"] = "<PROJECT>/shopify.theme.toml"
    for field in (
        "development_theme_command",
        "command",
        "runtime_hydration_command",
    ):
        normalized[field] = [
            "<PROJECT>/.runtime/shopify/alpha-store"
            if value == runtime_root
            else value
            for value in normalized[field]
        ]
    return normalized


def assert_blocked_error_contract(test_case: unittest.TestCase, stderr: str) -> None:
    lowered = stderr.lower()
    test_case.assertIn("overlay-governance-blocked", lowered)
    test_case.assertRegex(lowered, r"(?:overlay|composition)")
    test_case.assertRegex(lowered, r"block(?:ed|ing)")


def assert_review_output_scope_context(
    test_case: unittest.TestCase, stderr: str
) -> None:
    lowered = stderr.lower()
    test_case.assertIn("review-only output", lowered)
    test_case.assertIn("must stay", lowered)
    test_case.assertIn(".runtime", lowered)


def assert_frozen_go_review_output_scope_error_contract(
    test_case: unittest.TestCase, stderr: str
) -> None:
    assert_review_output_scope_context(test_case, stderr)
    test_case.assertNotIn(".runtime or dist", stderr.lower())


def assert_rust_review_output_scope_error_contract(
    test_case: unittest.TestCase, stderr: str, store: str
) -> None:
    assert_review_output_scope_context(test_case, stderr)
    test_case.assertIn("materialize validate", stderr.lower())
    test_case.assertEqual(stderr.count("guidance="), 1)
    guidance = stderr.split("guidance=", 1)[1]
    test_case.assertEqual(
        guidance,
        f'"choose a canonical project-local .runtime/.../{store} target for review-only output"\n',
    )
    test_case.assertNotIn("dist", guidance.lower())


BUILD_LINE = re.compile(
    r"^built theme for (?P<store>[^ ]+) at (?P<out>[^ ]+) "
    r"overlays=(?P<overlays>true|false) status=(?P<status>[^ ]+) "
    r"deliverable=(?P<deliverable>true|false) "
    r"root_sha256=(?P<root_sha256>[0-9a-f]{64})\n$"
)


def parse_build_facts(stdout: str) -> dict[str, str]:
    match = BUILD_LINE.fullmatch(stdout)
    if match is None:
        raise AssertionError(f"unexpected build summary: {stdout!r}")
    return match.groupdict()


if __name__ == "__main__":
    unittest.main()
