from __future__ import annotations

import copy
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import artifact_inventory, artifact_root_sha256, composer_binary
from deploy_cli_test_support import (
    SYNTHETIC_CREDENTIAL_SENTINEL,
    SYNTHETIC_ORIGIN,
    DeploySandbox,
)


AUDIT_BASELINE = "6fae358a6dcecb51dbc77ae775e2bf3fa665b850"
AUDITED_ORACLE_SHA256 = (
    "6e0536a8a4f4d3d3b2baf0ab1dd94ee25b09dc33e1e34d5a19888458d5a4770b"
)
WORKFLOW_SOURCE_SHA256 = (
    "3a38791dcd8e979c9de0a2d0573e073ab232c26aff62ca3dff0b9c4aeb8369c8"
)
LINEAGE_SOURCE_SHA256 = (
    "286cc7a06a73ab3cd621171ca24366ec66e9c6b534b40b67dd04b9ac87be74da"
)
MAIN_SOURCE_SHA256 = (
    "bd313bfffa30a1e3606b96a4b44d42eb330682e4129c0e405f9cd44c6cf5fd12"
)
RUNARTIFACT_SOURCE_SHA256 = (
    "03acae848ea6dbca1a39ea03b78fa7ce7795837570de616444c549cc5f4dc8f1"
)
THEME_CHECK_SOURCE_SHA256 = (
    "139558ef9cbf3494c37c8e0dff96f2e66d62aa04049329c01a142b448051a40b"
)

NEUTRAL_FIXED_STORE_CLAIM = "all configured store rollouts have not been completed"
TAINTED_IDENTITY = "synthetic-tainted-identity"
NEUTRAL_INITIAL_CLAIMS = [
    "deploy branch push has not been executed",
    "Shopify Connector readback has not been executed",
    "Shopify theme push or publish has not been executed",
    NEUTRAL_FIXED_STORE_CLAIM,
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
]
RUNTIME_REMOTE_CLAIM = "Shopify remote state was not read back by this local run"
RUNTIME_PATH_CLAIM = NEUTRAL_INITIAL_CLAIMS[-1]
NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS = [
    RUNTIME_REMOTE_CLAIM,
    "source commit unavailable because the project root is not a Git worktree",
    "source worktree was dirty when the runtime run began",
    "source HEAD was detached when the runtime run began",
    RUNTIME_PATH_CLAIM,
]
ORIGIN_SAMPLE_CLAIM = (
    "connected origin identity samples do not bind subsequent Git network children"
)
RUNTIME_SYMLINK_CLAIM = (
    "runtime manifest and artifact validation symlink preflight does not bind "
    "subsequent file reads"
)
REPORT_READ_CLAIM = (
    "runtime step report final read is not identity-bound to prior artifact validation"
)
NEUTRAL_SYNC_FAILURE_CLAIMS = [*NEUTRAL_INITIAL_CLAIMS, ORIGIN_SAMPLE_CLAIM]
NEUTRAL_ARTIFACT_RUNTIME_REJECTION_CLAIMS = [
    *NEUTRAL_INITIAL_CLAIMS,
    ORIGIN_SAMPLE_CLAIM,
    RUNTIME_SYMLINK_CLAIM,
    REPORT_READ_CLAIM,
]
NEUTRAL_PUSH_INCOMPLETE_CLAIMS = [
    "deploy branch push final verification is incomplete",
    "Shopify Connector readback has not been completed",
    "Shopify theme publish has not been executed",
    NEUTRAL_FIXED_STORE_CLAIM,
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    ORIGIN_SAMPLE_CLAIM,
    RUNTIME_SYMLINK_CLAIM,
    REPORT_READ_CLAIM,
]
NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS = [
    "deploy branch final remote CAS is incomplete",
    "Shopify theme publish has not been executed",
    NEUTRAL_FIXED_STORE_CLAIM,
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    ORIGIN_SAMPLE_CLAIM,
    RUNTIME_SYMLINK_CLAIM,
    REPORT_READ_CLAIM,
    "governed readback Git blob lookup has no internal timeout or cancellation context",
    "readback temporary-directory cleanup outcome is not observable",
]
STEP_SUMMARIES = [
    "Synchronize the connected deploy branch with native git pull",
    "Materialize and validate the deploy-ready Shopify theme artifact",
    "Create the governed artifact commit and native two-parent deploy merge",
    "Push the exact governed deploy merge SHA with a non-force refspec",
    "Pull scoped Shopify theme paths and compare exact governed bytes",
]
ARTIFACT_RUNTIME_REJECTION_SUMMARIES = [
    "Connected deploy branch synchronization completed (up-to-date)",
    "step artifact failed during runtime-report-load",
    *STEP_SUMMARIES[2:],
]
NEUTRAL_PASSED_CLAIMS = [
    "Theme Check was not requested and the deploy merge cannot be claimed as Theme Check passed",
    "Shopify theme publish has not been executed",
    NEUTRAL_FIXED_STORE_CLAIM,
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
    "governed readback Git blob lookup has no internal timeout or cancellation context",
    "readback temporary-directory cleanup outcome is not observable",
]
NO_CONTENT_LIMITATION = (
    "this deploy changed no theme-tree content and does not prove a Shopify "
    "Connector content write"
)
NEUTRAL_NO_CONTENT_PASSED_CLAIMS = [
    NEUTRAL_PASSED_CLAIMS[0],
    NO_CONTENT_LIMITATION,
    *NEUTRAL_PASSED_CLAIMS[1:],
]
NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS = [
    "post-deploy Theme Check did not pass",
    "artifact reachability through the deploy merge second parent does not prove Theme Check passed",
    "Shopify theme publish has not been executed",
    NEUTRAL_FIXED_STORE_CLAIM,
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    ORIGIN_SAMPLE_CLAIM,
    RUNTIME_SYMLINK_CLAIM,
    REPORT_READ_CLAIM,
    "governed readback Git blob lookup has no internal timeout or cancellation context",
    "readback temporary-directory cleanup outcome is not observable",
    "Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded",
    "Theme Check executable identity samples do not bind intervening child executions",
    "Theme Check temporary snapshot cleanup outcome is not observable",
]
THEME_CHECK_JSON_CAPTURE_CLAIM = (
    "Theme Check JSON child capture has no internal timeout or output bound"
)
NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS = [
    *NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS,
    THEME_CHECK_JSON_CAPTURE_CLAIM,
]
NEUTRAL_NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS = [
    NO_CONTENT_LIMITATION,
    *NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS,
]
NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS = [
    *NEUTRAL_INITIAL_CLAIMS,
    ORIGIN_SAMPLE_CLAIM,
    RUNTIME_SYMLINK_CLAIM,
    REPORT_READ_CLAIM,
    "Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded",
    "Theme Check executable identity samples do not bind intervening child executions",
    "Theme Check temporary snapshot cleanup outcome is not observable",
]
NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS = [
    *NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS,
    THEME_CHECK_JSON_CAPTURE_CLAIM,
]
NEUTRAL_LIVE_PASSED_CLAIMS = [
    "Shopify theme publish has not been executed",
    NEUTRAL_FIXED_STORE_CLAIM,
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
    "Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded",
    "Theme Check executable identity samples do not bind intervening child executions",
    "Theme Check temporary snapshot cleanup outcome is not observable",
    "Theme Check JSON child capture has no internal timeout or output bound",
    "governed readback Git blob lookup has no internal timeout or cancellation context",
    "readback temporary-directory cleanup outcome is not observable",
]
EXECUTION_SUMMARIES = [
    "Connected deploy branch synchronization completed (up-to-date)",
    "Deploy artifact governance validated",
    "Governed artifact lineage validated",
    "Deploy branch push and post-push remote-ref verification passed",
    "Shopify theme readback passed and final remote CAS matched",
]
POST_THEME_CHECK_STEP_SUMMARIES = [
    *STEP_SUMMARIES,
    "Run Shopify Theme Check against the exact governed deploy commit after readback",
]
POST_THEME_CHECK_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES,
    "step theme-check failed during text-process",
]
POST_THEME_CHECK_JSON_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES,
    "step theme-check failed during json-process",
]
POST_THEME_CHECK_TEXT_PARSE_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES,
    "step theme-check failed during text-parse",
]
POST_THEME_CHECK_JSON_PARSE_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES,
    "step theme-check failed during json-parse",
]
POST_THEME_CHECK_CONSISTENCY_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES,
    "step theme-check failed during consistency",
]
POST_THEME_CHECK_CLI_IDENTITY_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES,
    "step theme-check failed during cli-identity",
]
POST_THEME_CHECK_INPUT_FREEZE_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES,
    "step theme-check failed during input-freeze",
]
PRE_THEME_CHECK_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step theme-check failed during text-process",
    *STEP_SUMMARIES[3:],
]
PRE_THEME_CHECK_JSON_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step theme-check failed during json-process",
    *STEP_SUMMARIES[3:],
]
PRE_THEME_CHECK_TEXT_PARSE_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step theme-check failed during text-parse",
    *STEP_SUMMARIES[3:],
]
PRE_THEME_CHECK_JSON_PARSE_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step theme-check failed during json-parse",
    *STEP_SUMMARIES[3:],
]
PRE_THEME_CHECK_CONSISTENCY_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step theme-check failed during consistency",
    *STEP_SUMMARIES[3:],
]
PRE_THEME_CHECK_CLI_IDENTITY_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step theme-check failed during cli-identity",
    *STEP_SUMMARIES[3:],
]
PRE_THEME_CHECK_INPUT_FREEZE_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step theme-check failed during input-freeze",
    *STEP_SUMMARIES[3:],
]
FINAL_CAS_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:4],
    "step readback failed during final-remote-cas",
]
LIVE_STEP_SUMMARIES = [
    *STEP_SUMMARIES[:3],
    "Run Shopify Theme Check against the exact governed deploy candidate before push",
    *STEP_SUMMARIES[3:],
]
LIVE_EXECUTION_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "Pre-push Theme Check passed",
    *EXECUTION_SUMMARIES[3:],
]
TARGET_LIST_ERROR = (
    "target resolution failed: shopify theme list failed; inspect the declared "
    "Shopify target and retry"
)
TARGET_LIST_RESOLUTION_ERROR = (
    "shopify-cli-exit: Shopify CLI exited with status 23; inspect Shopify CLI "
    "locally and retry"
)
LINEAGE_PARENT_ERROR = (
    "inspect connected repository head: connected-git-exit: Git exited with "
    "status 23; verify local Git and retry"
)
SYNC_FAILURE_STOP_REASON = (
    "deploy-branch-sync failed: native connected deploy pull failed; inspect the "
    "connected repository and retry"
)
PUSH_FAILURE_STOP_REASON = "push failed: governed exact-ref push failed"
SYNC_FAILURE_MANIFEST_ERROR = (
    "native connected deploy pull failed; inspect the connected repository and retry"
)
PUSH_FAILURE_MANIFEST_ERROR = "governed exact-ref push failed"
SOURCE_GATE_ERROR = "source branch gate failed during current-branch: Git exited with status 23"
ARTIFACT_RUNTIME_REJECTION_ERROR = (
    "deploy-plan runtime is not terminal clean attached evidence"
)
ARTIFACT_RUNTIME_REJECTION_STOP_REASON = (
    "artifact failed: " + ARTIFACT_RUNTIME_REJECTION_ERROR
)
POST_THEME_CHECK_ERROR = (
    "Theme Check text child failed; inspect Shopify CLI locally and retry"
)
POST_THEME_CHECK_JSON_ERROR = (
    "Theme Check JSON child failed; inspect Shopify CLI locally and retry"
)
FINAL_CAS_STOP_REASON = (
    "readback failed: deploy branch moved during Shopify Connector readback"
)
FINAL_CAS_ERROR = "deploy branch moved during Shopify Connector readback"
FINAL_CAS_UNAVAILABLE_STOP_REASON = (
    "readback failed: read final remote deploy ref after Shopify readback"
)
FINAL_CAS_UNAVAILABLE_ERROR = "read final remote deploy ref after Shopify readback"
POST_THEME_CHECK_STOP_REASON = "theme-check failed: " + POST_THEME_CHECK_ERROR
POST_THEME_CHECK_JSON_STOP_REASON = "theme-check failed: " + POST_THEME_CHECK_JSON_ERROR
PRE_THEME_CHECK_TEXT_PARSE_ERROR = (
    "Theme Check text output is missing its unique summary marker"
)
PRE_THEME_CHECK_TEXT_PARSE_STOP_REASON = (
    "theme-check failed: " + PRE_THEME_CHECK_TEXT_PARSE_ERROR
)
PRE_THEME_CHECK_JSON_PARSE_ERROR = (
    "Theme Check JSON could not be decoded as a single file-result array"
)
PRE_THEME_CHECK_JSON_PARSE_STOP_REASON = (
    "theme-check failed: " + PRE_THEME_CHECK_JSON_PARSE_ERROR
)
THEME_CHECK_CONSISTENCY_ERROR = (
    "Theme Check text and JSON severity totals do not match"
)
THEME_CHECK_CONSISTENCY_STOP_REASON = (
    "theme-check failed: " + THEME_CHECK_CONSISTENCY_ERROR
)
THEME_CHECK_IDENTITY_ERROR = "Shopify CLI identity changed during Theme Check"
THEME_CHECK_IDENTITY_STOP_REASON = "theme-check failed: " + THEME_CHECK_IDENTITY_ERROR
THEME_CHECK_IDENTITY_PROCESS_ERROR = (
    "Shopify CLI version child failed; inspect Shopify CLI locally and retry"
)
THEME_CHECK_IDENTITY_PROCESS_STOP_REASON = (
    "theme-check failed: " + THEME_CHECK_IDENTITY_PROCESS_ERROR
)
THEME_CHECK_CONFIG_DRIFT_ERROR = "Theme Check config changed during validation"
THEME_CHECK_CONFIG_DRIFT_STOP_REASON = (
    "theme-check failed: " + THEME_CHECK_CONFIG_DRIFT_ERROR
)
THEME_CHECK_CONFIG_READ_ERROR = "read Theme Check config"
THEME_CHECK_CONFIG_READ_STOP_REASON = (
    "theme-check failed: " + THEME_CHECK_CONFIG_READ_ERROR
)
SYNC_FAILURE_SUMMARIES = [
    "step deploy-branch-sync failed during pull",
    *STEP_SUMMARIES[1:],
]
PUSH_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step push failed during push-command",
    STEP_SUMMARIES[4],
]
POST_PUSH_BINDING_FAILURE_SUMMARIES = [
    *EXECUTION_SUMMARIES[:3],
    "step push failed during post-push-remote-binding",
    STEP_SUMMARIES[4],
]


class DeployCliDifferentialTests(unittest.TestCase):
    def setUp(self) -> None:
        oracle_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_ORACLE")
        source_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_SOURCE")
        if oracle_value is None or source_value is None:
            self.skipTest(
                "audited Go oracle/source are unset; optional exact-baseline deploy CLI "
                f"{AUDIT_BASELINE} differential is skipped"
            )

        self.oracle = Path(oracle_value)
        mode = self.oracle.lstat().st_mode if self.oracle.exists() else 0
        if not stat.S_ISREG(mode) or not os.access(self.oracle, os.X_OK):
            self.fail("audited Go deploy CLI oracle must be an executable regular file")
        if hashlib.sha256(self.oracle.read_bytes()).hexdigest() != AUDITED_ORACLE_SHA256:
            self.fail("audited Go deploy CLI oracle SHA-256 drifted")
        self.oracle = self.oracle.resolve()

        self.source = Path(source_value).resolve()
        workflow_source = audited_source_file(
            self.source / "internal" / "deployworkflow" / "workflow.go",
            WORKFLOW_SOURCE_SHA256,
        )
        lineage_source = audited_source_file(
            self.source / "internal" / "artifactlineage" / "lineage.go",
            LINEAGE_SOURCE_SHA256,
        )
        main_source = audited_source_file(
            self.source / "cmd" / "shopify-theme" / "main.go",
            MAIN_SOURCE_SHA256,
        )
        audited_source_file(
            self.source / "internal" / "runartifact" / "runartifact.go",
            RUNARTIFACT_SOURCE_SHA256,
        )
        audited_source_file(
            self.source / "internal" / "deployworkflow" / "themecheck.go",
            THEME_CHECK_SOURCE_SHA256,
        )
        if (self.source / ".git").exists():
            head = subprocess.run(
                ["git", "-C", str(self.source), "rev-parse", "HEAD"],
                check=False,
                capture_output=True,
                text=True,
            )
            if head.returncode != 0 or head.stdout.strip() != AUDIT_BASELINE:
                self.fail("audited Go deploy CLI source SHA drifted")

        self.source_initial_claims = extract_source_initial_claims(workflow_source)
        self.source_passed_claims = extract_source_passed_claims(workflow_source)
        self.source_runtime_fallback_claims = extract_source_runtime_fallback_claims(
            main_source
        )
        self.source_live_passed_claims = self.source_passed_claims[1:]
        source_no_content_claim = extract_source_string_constant(
            workflow_source,
            "noContentDeliveryCannotClaim",
        )
        self.source_no_content_claim = source_no_content_claim
        self.source_no_content_passed_claims = [
            self.source_passed_claims[0],
            source_no_content_claim,
            *self.source_passed_claims[1:],
        ]
        if len(self.source_no_content_passed_claims) != 5:
            self.fail("audited source no-content Cannot Claim count drifted")
        if len(self.source_live_passed_claims) != 3:
            self.fail("audited source Live passed Cannot Claim count drifted")
        self.source_push_incomplete_claims = extract_source_claim_function(
            workflow_source,
            "connectorPushVerificationIncompleteCannotClaim",
        )
        self.source_post_theme_check_failure_claims = extract_source_claim_function(
            workflow_source,
            "postThemeCheckFailureCannotClaim",
        )
        self.source_no_content_post_theme_check_failure_claims = [
            source_no_content_claim,
            *self.source_post_theme_check_failure_claims,
        ]
        self.source_final_cas_incomplete_claims = extract_source_final_cas_claims(
            workflow_source,
            self.source_passed_claims,
        )
        artifact_namespace, deploy_namespace = extract_source_namespaces(lineage_source)
        self.artifact_namespace = artifact_namespace
        self.deploy_namespace = deploy_namespace
        self.rust = DeploySandbox()
        self.reference = DeploySandbox(
            artifact_namespace=artifact_namespace,
            deploy_namespace=deploy_namespace,
        )

    def tearDown(self) -> None:
        if hasattr(self, "rust"):
            self.rust.close()
        if hasattr(self, "reference"):
            self.reference.close()

    def test_dry_plan_report_manifest_and_failure_order_match_after_closed_normalization(
        self,
    ) -> None:
        run_id = "deploy-cli-dry-differential"
        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )

        if rust.returncode != 0 or reference.returncode != 0:
            self.fail("dry deploy CLI differential did not complete successfully")
        if rust.stderr or reference.stderr:
            self.fail("dry deploy CLI differential emitted unexpected stderr")
        self.assertTrue(rust.stdout.endswith("\n"))
        self.assertTrue(reference.stdout.endswith("\n"))

        rust_stdout = json.loads(rust.stdout)
        reference_stdout = json.loads(reference.stdout)
        normalized_rust_stdout = normalize_dry_plan(
            rust_stdout,
            sandbox=self.rust,
            binary=composer_binary(),
            rust_side=True,
            source_initial_claims=self.source_initial_claims,
            merged_stdout=True,
        )
        normalized_reference_stdout = normalize_dry_plan(
            reference_stdout,
            sandbox=self.reference,
            binary=self.oracle,
            rust_side=False,
            source_initial_claims=self.source_initial_claims,
            merged_stdout=True,
        )
        assert_safe_equal(
            self,
            normalized_rust_stdout,
            normalized_reference_stdout,
            "dry merged stdout",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report_bytes = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report_bytes = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        normalized_rust_report = normalize_dry_plan(
            json.loads(rust_report_bytes),
            sandbox=self.rust,
            binary=composer_binary(),
            rust_side=True,
            source_initial_claims=self.source_initial_claims,
            merged_stdout=False,
        )
        normalized_reference_report = normalize_dry_plan(
            json.loads(reference_report_bytes),
            sandbox=self.reference,
            binary=self.oracle,
            rust_side=False,
            source_initial_claims=self.source_initial_claims,
            merged_stdout=False,
        )
        assert_safe_equal(
            self,
            normalized_rust_report,
            normalized_reference_report,
            "dry persisted report",
        )

        rust_manifest = json.loads((rust_runtime / "run-manifest.json").read_bytes())
        reference_manifest = json.loads(
            (reference_runtime / "run-manifest.json").read_bytes()
        )
        normalized_rust_manifest = normalize_dry_manifest(
            rust_manifest,
            sandbox=self.rust,
            report_bytes=rust_report_bytes,
            rust_side=True,
        )
        normalized_reference_manifest = normalize_dry_manifest(
            reference_manifest,
            sandbox=self.reference,
            report_bytes=reference_report_bytes,
            rust_side=False,
        )
        assert_safe_equal(
            self,
            normalized_rust_manifest,
            normalized_reference_manifest,
            "dry runtime manifest",
        )

        rust_events = normalize_paths(
            self.rust.events(), self.rust, composer_binary()
        )
        reference_events = normalize_paths(
            self.reference.events(), self.reference, self.oracle
        )
        assert_safe_equal(self, rust_events, reference_events, "dry child call order")
        self.assertEqual(len(rust_events), 9)
        self.assertFalse((self.rust.root / "dist" / "alpha-store").exists())
        self.assertFalse((self.reference.root / "dist" / "alpha-store").exists())
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

    def test_full_delivery_machine_evidence_artifact_hash_and_child_order_match(
        self,
    ) -> None:
        run_id = "deploy-cli-full-differential"
        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        if rust.returncode != 0 or reference.returncode != 0:
            self.fail("full deploy CLI differential did not complete successfully")
        if rust.stderr or reference.stderr:
            self.fail("full deploy CLI differential emitted unexpected stderr")
        self.assertTrue(rust.stdout.endswith("\n"))
        self.assertTrue(reference.stdout.endswith("\n"))

        normalized_rust_stdout = normalize_full_report(
            json.loads(rust.stdout),
            sandbox=self.rust,
            binary=composer_binary(),
            rust_side=True,
            source_initial_claims=self.source_initial_claims,
            source_passed_claims=self.source_passed_claims,
            merged_stdout=True,
        )
        normalized_reference_stdout = normalize_full_report(
            json.loads(reference.stdout),
            sandbox=self.reference,
            binary=self.oracle,
            rust_side=False,
            source_initial_claims=self.source_initial_claims,
            source_passed_claims=self.source_passed_claims,
            merged_stdout=True,
        )
        assert_safe_equal(
            self,
            normalized_rust_stdout,
            normalized_reference_stdout,
            "full merged stdout",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report_bytes = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report_bytes = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        normalized_rust_report = normalize_full_report(
            json.loads(rust_report_bytes),
            sandbox=self.rust,
            binary=composer_binary(),
            rust_side=True,
            source_initial_claims=self.source_initial_claims,
            source_passed_claims=self.source_passed_claims,
            merged_stdout=False,
        )
        normalized_reference_report = normalize_full_report(
            json.loads(reference_report_bytes),
            sandbox=self.reference,
            binary=self.oracle,
            rust_side=False,
            source_initial_claims=self.source_initial_claims,
            source_passed_claims=self.source_passed_claims,
            merged_stdout=False,
        )
        assert_safe_equal(
            self,
            normalized_rust_report,
            normalized_reference_report,
            "full persisted report",
        )

        rust_manifest = json.loads((rust_runtime / "run-manifest.json").read_bytes())
        reference_manifest = json.loads(
            (reference_runtime / "run-manifest.json").read_bytes()
        )
        normalized_rust_manifest = normalize_execution_manifest(
            rust_manifest,
            sandbox=self.rust,
            report_bytes=rust_report_bytes,
            rust_side=True,
            source_passed_claims=self.source_passed_claims,
        )
        normalized_reference_manifest = normalize_execution_manifest(
            reference_manifest,
            sandbox=self.reference,
            report_bytes=reference_report_bytes,
            rust_side=False,
            source_passed_claims=self.source_passed_claims,
        )
        assert_safe_equal(
            self,
            normalized_rust_manifest,
            normalized_reference_manifest,
            "full runtime manifest",
        )

        rust_dist = self.rust.root / "dist" / "alpha-store"
        reference_dist = self.reference.root / "dist" / "alpha-store"
        rust_inventory = artifact_inventory(rust_dist)
        reference_inventory = artifact_inventory(reference_dist)
        if rust_inventory != reference_inventory:
            self.fail("full deploy governed theme artifact bytes or modes diverged")
        rust_root_sha256 = artifact_root_sha256(rust_inventory)
        reference_root_sha256 = artifact_root_sha256(reference_inventory)
        self.assertEqual(rust_root_sha256, reference_root_sha256)
        self.assertEqual(
            normalized_rust_report["steps"][1]["evidence"]["artifact_root_sha256"],
            rust_root_sha256,
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "full child argv/cwd/fd/env/order",
        )
        self.assertEqual(len(rust_events), 126)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

    def test_eventual_readback_mismatch_retries_until_verified_in_both(self) -> None:
        run_id = "deploy-cli-eventual-readback-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_PULL_SCENARIO"] = "eventual"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (0, 0))
        self.assertEqual((rust.stderr, reference.stderr), ("", ""))
        assert_safe_equal(
            self,
            normalize_full_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=True,
            ),
            normalize_full_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=True,
            ),
            "eventual readback merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        rust_report_value = json.loads(rust_report)
        reference_report_value = json.loads(reference_report)
        assert_safe_equal(
            self,
            normalize_full_report(
                rust_report_value,
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=False,
            ),
            normalize_full_report(
                reference_report_value,
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=False,
            ),
            "eventual readback persisted report",
        )
        for report in (rust_report_value, reference_report_value):
            self.assertEqual(report["status"], "passed")
            self.assertEqual(report["deployment_status"], "readback_verified")
            readback = next(
                step for step in report["steps"] if step["id"] == "readback"
            )
            self.assertEqual(readback["status"], "passed")
            self.assertEqual(readback["evidence"]["readback_attempts"], 2)
            self.assertEqual(readback["evidence"]["readback_poll_interval"], "5s")
            self.assertEqual(readback["evidence"]["readback_poll_timeout"], "2m0s")
            self.assertEqual(
                readback["evidence"]["final_remote_cas_status"],
                "passed",
            )

        assert_safe_equal(
            self,
            normalize_execution_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_passed_claims=self.source_passed_claims,
            ),
            normalize_execution_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_passed_claims=self.source_passed_claims,
            ),
            "eventual readback runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "eventual readback child order",
        )
        self.assertEqual(len(rust_events), 127)
        for sandbox in (self.rust, self.reference):
            pulls = [
                event
                for event in sandbox.events()
                if event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
            ]
            self.assertEqual(len(pulls), 2)
            roots = [
                Path(event["argv"][event["argv"].index("--path") + 1])
                for event in pulls
            ]
            self.assertNotEqual(roots[0], roots[1])
            self.assertTrue(all(not root.exists() for root in roots))
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_final_remote_cas_mismatch_preserves_readback_fact_in_both(self) -> None:
        run_id = "deploy-cli-final-cas-mismatch-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
                "final-cas-mismatch"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (1, 1))
        assert_safe_equal(
            self,
            normalize_final_cas_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=True,
            ),
            normalize_final_cas_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=True,
            ),
            "final remote CAS mismatch merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_final_cas_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=False,
            ),
            normalize_final_cas_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=False,
            ),
            "final remote CAS mismatch persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_final_cas_incomplete_claims,
                neutral_claims=NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS,
                expected_rust_error=FINAL_CAS_ERROR,
                fixed_claim_index=2,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_final_cas_incomplete_claims,
                neutral_claims=NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS,
                expected_rust_error=FINAL_CAS_ERROR,
                fixed_claim_index=2,
            ),
            "final remote CAS mismatch runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "final remote CAS mismatch child order",
        )
        self.assertEqual(len(rust_events), 126)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_final_remote_cas_child_failure_preserves_readback_and_exit_in_both(
        self,
    ) -> None:
        run_id = "deploy-cli-final-cas-unavailable-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
                "final-cas-unavailable"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (29, 29))
        self.assertNotIn(SYNTHETIC_CREDENTIAL_SENTINEL, rust.stderr)
        assert_safe_equal(
            self,
            normalize_final_cas_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=True,
                remote_unavailable=True,
            ),
            normalize_final_cas_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=True,
                remote_unavailable=True,
            ),
            "final remote CAS child failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_final_cas_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=False,
                remote_unavailable=True,
            ),
            normalize_final_cas_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=False,
                remote_unavailable=True,
            ),
            "final remote CAS child failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_final_cas_incomplete_claims,
                neutral_claims=NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS,
                expected_rust_error=FINAL_CAS_UNAVAILABLE_ERROR,
                fixed_claim_index=2,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_final_cas_incomplete_claims,
                neutral_claims=NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS,
                expected_rust_error=FINAL_CAS_UNAVAILABLE_ERROR,
                fixed_claim_index=2,
            ),
            "final remote CAS child failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "final remote CAS child failure order",
        )
        self.assertEqual(len(rust_events), 126)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_no_content_final_cas_failure_uses_source_vector_in_both(self) -> None:
        run_id = "deploy-cli-no-content-final-cas-mismatch-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_NO_CONTENT"] = "1"
            sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
                "final-cas-mismatch"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (1, 1))
        rust_merged = json.loads(rust.stdout)
        reference_merged = json.loads(reference.stdout)
        self.assertNotIn(NO_CONTENT_LIMITATION, rust_merged["cannot_claim"])
        self.assertNotIn(
            self.source_no_content_claim,
            reference_merged["cannot_claim"],
        )
        assert_safe_equal(
            self,
            normalize_final_cas_failure_report(
                rust_merged,
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=True,
                deploy_delta_path_count=0,
            ),
            normalize_final_cas_failure_report(
                reference_merged,
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=True,
                deploy_delta_path_count=0,
            ),
            "no-content final remote CAS mismatch merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_final_cas_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=False,
                deploy_delta_path_count=0,
            ),
            normalize_final_cas_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_final_cas_claims=self.source_final_cas_incomplete_claims,
                merged_stdout=False,
                deploy_delta_path_count=0,
            ),
            "no-content final remote CAS mismatch persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_final_cas_incomplete_claims,
                neutral_claims=NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS,
                expected_rust_error=FINAL_CAS_ERROR,
                fixed_claim_index=2,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_final_cas_incomplete_claims,
                neutral_claims=NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS,
                expected_rust_error=FINAL_CAS_ERROR,
                fixed_claim_index=2,
            ),
            "no-content final remote CAS mismatch runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "no-content final remote CAS mismatch child order",
        )
        self.assertEqual(len(rust_events), 126)
        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

    def test_no_content_delivery_passes_with_exact_claim_and_child_order(self) -> None:
        run_id = "deploy-cli-no-content-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_NO_CONTENT"] = "1"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (0, 0))
        self.assertEqual((rust.stderr, reference.stderr), ("", ""))
        assert_safe_equal(
            self,
            normalize_full_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_no_content_passed_claims,
                neutral_passed_claims=NEUTRAL_NO_CONTENT_PASSED_CLAIMS,
                fixed_claim_index=3,
                deploy_delta_path_count=0,
                merged_stdout=True,
            ),
            normalize_full_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_no_content_passed_claims,
                neutral_passed_claims=NEUTRAL_NO_CONTENT_PASSED_CLAIMS,
                fixed_claim_index=3,
                deploy_delta_path_count=0,
                merged_stdout=True,
            ),
            "no-content merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        rust_report_value = json.loads(rust_report)
        reference_report_value = json.loads(reference_report)
        assert_safe_equal(
            self,
            normalize_full_report(
                rust_report_value,
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_no_content_passed_claims,
                neutral_passed_claims=NEUTRAL_NO_CONTENT_PASSED_CLAIMS,
                fixed_claim_index=3,
                deploy_delta_path_count=0,
                merged_stdout=False,
            ),
            normalize_full_report(
                reference_report_value,
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_no_content_passed_claims,
                neutral_passed_claims=NEUTRAL_NO_CONTENT_PASSED_CLAIMS,
                fixed_claim_index=3,
                deploy_delta_path_count=0,
                merged_stdout=False,
            ),
            "no-content persisted report",
        )
        for report in (rust_report_value, reference_report_value):
            push = next(step for step in report["steps"] if step["id"] == "push")
            self.assertFalse(push["evidence"]["deploy_content_changed"])
            self.assertEqual(push["evidence"]["deploy_delta_paths"], [])

        assert_safe_equal(
            self,
            normalize_execution_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_passed_claims=self.source_no_content_passed_claims,
                neutral_passed_claims=NEUTRAL_NO_CONTENT_PASSED_CLAIMS,
                fixed_claim_index=3,
            ),
            normalize_execution_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_passed_claims=self.source_no_content_passed_claims,
                neutral_passed_claims=NEUTRAL_NO_CONTENT_PASSED_CLAIMS,
                fixed_claim_index=3,
            ),
            "no-content runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(self, rust_events, reference_events, "no-content child order")
        self.assertEqual(len(rust_events), 126)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_post_theme_check_text_failure_preserves_verified_readback_in_both(self) -> None:
        run_id = "deploy-cli-post-theme-check-text-failure-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "5"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (23, 23))
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                merged_stdout=True,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                merged_stdout=True,
            ),
            "post Theme Check failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                merged_stdout=False,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                merged_stdout=False,
            ),
            "post Theme Check failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_post_theme_check_failure_claims,
                neutral_claims=NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_post_theme_check_failure_claims,
                neutral_claims=NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_ERROR,
            ),
            "post Theme Check failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "post Theme Check failure child order",
        )
        self.assertEqual(len(rust_events), 134)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(
            sum(event.get("tool") == "git" and "push" in event.get("argv", []) for event in rust_events),
            1,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "pull"]
                for event in rust_events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_post_theme_check_json_failure_adds_attempted_capture_limit_in_both(self) -> None:
        run_id = "deploy-cli-post-theme-check-json-failure-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "6"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (23, 23))
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=POST_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=True,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=POST_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=True,
            ),
            "post Theme Check JSON failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=POST_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=False,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=POST_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=False,
            ),
            "post Theme Check JSON failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_post_theme_check_failure_claims,
                neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_JSON_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_post_theme_check_failure_claims,
                neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_JSON_ERROR,
            ),
            "post Theme Check JSON failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "post Theme Check JSON failure child order",
        )
        self.assertEqual(len(rust_events), 135)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "check"]
                for event in rust_events
            ),
            2,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", []) == ["version"]
                for event in rust_events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_post_theme_check_text_parse_failure_preserves_readback_in_both(self) -> None:
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="text-parse-failure",
            run_id="deploy-cli-post-theme-check-text-parse-failure-differential",
            failure_phase="text-parse",
            expected_children=134,
            expected_theme_check_children=1,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS,
            expected_summaries=POST_THEME_CHECK_TEXT_PARSE_FAILURE_SUMMARIES,
            expected_error=PRE_THEME_CHECK_TEXT_PARSE_ERROR,
            expected_stop_reason=PRE_THEME_CHECK_TEXT_PARSE_STOP_REASON,
            raw_payload=b"synthetic Theme Check text without a summary marker",
        )

    def test_post_theme_check_json_parse_failure_preserves_readback_in_both(self) -> None:
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="json-parse-failure",
            run_id="deploy-cli-post-theme-check-json-parse-failure-differential",
            failure_phase="json-parse",
            expected_children=135,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=POST_THEME_CHECK_JSON_PARSE_FAILURE_SUMMARIES,
            expected_error=PRE_THEME_CHECK_JSON_PARSE_ERROR,
            expected_stop_reason=PRE_THEME_CHECK_JSON_PARSE_STOP_REASON,
            raw_payload=b"synthetic invalid Theme Check JSON payload",
        )

    def test_post_theme_check_consistency_failure_preserves_readback_in_both(self) -> None:
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="consistency-severity-failure",
            run_id="deploy-cli-post-theme-check-consistency-failure-differential",
            failure_phase="consistency",
            expected_children=135,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=POST_THEME_CHECK_CONSISTENCY_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_CONSISTENCY_ERROR,
            expected_stop_reason=THEME_CHECK_CONSISTENCY_STOP_REASON,
            raw_payload=b"synthetic Theme Check consistency raw sentinel",
        )

    def test_post_theme_check_cli_identity_drift_preserves_readback_in_both(self) -> None:
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="identity-mismatch",
            run_id="deploy-cli-post-theme-check-identity-mismatch-differential",
            failure_phase="cli-identity",
            process_category=None,
            expected_children=136,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=POST_THEME_CHECK_CLI_IDENTITY_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_IDENTITY_ERROR,
            expected_stop_reason=THEME_CHECK_IDENTITY_STOP_REASON,
            raw_payload=b"3.99.1-synthetic-drift",
            expected_version_children=2,
        )

    def test_post_theme_check_initial_identity_child_failure_preserves_readback_in_both(
        self,
    ) -> None:
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "4"
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="",
            run_id="deploy-cli-post-theme-check-initial-identity-child-failure-differential",
            failure_phase="cli-identity",
            process_category="nonzero",
            expected_exit_status=23,
            expected_returncode=23,
            expected_children=133,
            expected_theme_check_children=0,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS,
            expected_summaries=POST_THEME_CHECK_CLI_IDENTITY_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_IDENTITY_PROCESS_ERROR,
            expected_stop_reason=THEME_CHECK_IDENTITY_PROCESS_STOP_REASON,
            raw_payload=b"synthetic-credential-sentinel",
        )

    def test_post_theme_check_after_identity_child_failure_matches_source_generic_failure(
        self,
    ) -> None:
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="",
            run_id="deploy-cli-post-theme-check-after-identity-child-failure-differential",
            failure_phase="cli-identity",
            expected_children=136,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=[
                *EXECUTION_SUMMARIES,
                "Shopify CLI identity changed during Theme Check",
            ],
            expected_error=THEME_CHECK_IDENTITY_ERROR,
            expected_stop_reason=THEME_CHECK_IDENTITY_STOP_REASON,
            raw_payload=b"synthetic-credential-sentinel",
            expected_version_children=2,
            shopify_fail_calls="7",
            source_empty_evidence=True,
        )

    def test_post_theme_check_config_drift_preserves_readback_in_both(self) -> None:
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="config-drift",
            run_id="deploy-cli-post-theme-check-config-drift-differential",
            failure_phase="input-freeze",
            expected_children=140,
            expected_git_children=133,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=POST_THEME_CHECK_INPUT_FREEZE_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_CONFIG_DRIFT_ERROR,
            expected_stop_reason=THEME_CHECK_CONFIG_DRIFT_STOP_REASON,
            raw_payload=b"synthetic Theme Check config drift raw sentinel",
            expected_version_children=2,
        )

    def test_post_theme_check_missing_config_preserves_readback_in_both(self) -> None:
        self._assert_post_theme_check_validation_failure_in_both(
            scenario="config-missing",
            run_id="deploy-cli-post-theme-check-missing-config-differential",
            failure_phase="input-freeze",
            expected_children=140,
            expected_git_children=133,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=POST_THEME_CHECK_INPUT_FREEZE_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_CONFIG_READ_ERROR,
            expected_stop_reason=THEME_CHECK_CONFIG_READ_STOP_REASON,
            raw_payload=b"synthetic Theme Check missing config raw sentinel",
            expected_version_children=2,
        )

    def _assert_post_theme_check_validation_failure_in_both(
        self,
        *,
        scenario: str,
        run_id: str,
        failure_phase: str,
        expected_children: int,
        expected_theme_check_children: int,
        neutral_claims: list[str],
        expected_summaries: list[str],
        expected_error: str,
        expected_stop_reason: str,
        raw_payload: bytes,
        process_category: str | None = "validation",
        expected_exit_status: int | None = None,
        expected_returncode: int = 1,
        expected_version_children: int = 1,
        expected_git_children: int = 129,
        shopify_fail_calls: str | None = None,
        source_empty_evidence: bool = False,
    ) -> None:
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = scenario
            if shopify_fail_calls is not None:
                sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = (
                    shopify_fail_calls
                )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )
        self.assertEqual(
            (rust.returncode, reference.returncode),
            (expected_returncode, expected_returncode),
        )
        safe_evidence: dict[str, object] = {}
        if not source_empty_evidence:
            safe_evidence["failure_phase"] = failure_phase
            if process_category is not None:
                safe_evidence["process_category"] = process_category
            if expected_exit_status is not None:
                safe_evidence["exit_status"] = expected_exit_status
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=True,
                source_empty_theme_check_evidence=source_empty_evidence,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=True,
                source_empty_theme_check_evidence=source_empty_evidence,
            ),
            f"post Theme Check {failure_phase} failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=False,
                source_empty_theme_check_evidence=source_empty_evidence,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_post_theme_check_failure_claims,
                neutral_post_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=False,
                source_empty_theme_check_evidence=source_empty_evidence,
            ),
            f"post Theme Check {failure_phase} failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_post_theme_check_failure_claims,
                neutral_claims=neutral_claims,
                expected_rust_error=expected_error,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_post_theme_check_failure_claims,
                neutral_claims=neutral_claims,
                expected_rust_error=expected_error,
            ),
            f"post Theme Check {failure_phase} failure runtime manifest",
        )

        self.assertNotIn(raw_payload, rust.stdout.encode() + rust_report)
        self.assertNotIn(
            raw_payload,
            (rust_runtime / "run-manifest.json").read_bytes(),
        )
        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            f"post Theme Check {failure_phase} failure child order",
        )
        self.assertEqual(len(rust_events), expected_children)
        self.assertEqual(
            sum(event.get("tool") == "git" for event in rust_events),
            expected_git_children,
        )
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "check"]
                for event in rust_events
            ),
            expected_theme_check_children,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", []) == ["version"]
                for event in rust_events
            ),
            expected_version_children,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "git" and "push" in event.get("argv", [])
                for event in rust_events
            ),
            1,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "pull"]
                for event in rust_events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_no_content_post_theme_check_failure_keeps_both_claims_in_both(
        self,
    ) -> None:
        run_id = "deploy-cli-no-content-post-theme-check-failure-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_NO_CONTENT"] = "1"
            sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "5"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (23, 23))
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_no_content_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
                deploy_delta_path_count=0,
                fixed_claim_index=4,
                merged_stdout=True,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_no_content_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
                deploy_delta_path_count=0,
                fixed_claim_index=4,
                merged_stdout=True,
            ),
            "no-content post Theme Check failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_post_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_no_content_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
                deploy_delta_path_count=0,
                fixed_claim_index=4,
                merged_stdout=False,
            ),
            normalize_post_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_post_claims=self.source_no_content_post_theme_check_failure_claims,
                neutral_post_claims=NEUTRAL_NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
                deploy_delta_path_count=0,
                fixed_claim_index=4,
                merged_stdout=False,
            ),
            "no-content post Theme Check failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_no_content_post_theme_check_failure_claims,
                neutral_claims=NEUTRAL_NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_ERROR,
                fixed_claim_index=4,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_no_content_post_theme_check_failure_claims,
                neutral_claims=NEUTRAL_NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_ERROR,
                fixed_claim_index=4,
            ),
            "no-content post Theme Check failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "no-content post Theme Check failure child order",
        )
        self.assertEqual(len(rust_events), 134)
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_pre_theme_check_text_failure_stops_before_remote_write_in_both(self) -> None:
        run_id = "deploy-cli-pre-theme-check-text-failure-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "3"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (23, 23))
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            "pre Theme Check failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            "pre Theme Check failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_ERROR,
            ),
            "pre Theme Check failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "pre Theme Check failure child order",
        )
        self.assertEqual(len(rust_events), 112)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertFalse(any("push" in event.get("argv", []) for event in rust_events))
        self.assertFalse(
            any(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "pull"]
                for event in rust_events
            )
        )

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_pre_theme_check_json_failure_stops_before_remote_write_in_both(self) -> None:
        run_id = "deploy-cli-pre-theme-check-json-failure-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "4"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (23, 23))
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=PRE_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=True,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=PRE_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=True,
            ),
            "pre Theme Check JSON failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=PRE_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=False,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_failure_phase="json-process",
                expected_summaries=PRE_THEME_CHECK_JSON_FAILURE_SUMMARIES,
                expected_stop_reason=POST_THEME_CHECK_JSON_STOP_REASON,
                merged_stdout=False,
            ),
            "pre Theme Check JSON failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_JSON_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_rust_error=POST_THEME_CHECK_JSON_ERROR,
            ),
            "pre Theme Check JSON failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "pre Theme Check JSON failure child order",
        )
        self.assertEqual(len(rust_events), 113)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "check"]
                for event in rust_events
            ),
            2,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", []) == ["version"]
                for event in rust_events
            ),
            1,
        )
        self.assertFalse(any("push" in event.get("argv", []) for event in rust_events))
        self.assertFalse(
            any(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "pull"]
                for event in rust_events
            )
        )
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_pre_theme_check_text_parse_failure_withholds_raw_output_in_both(self) -> None:
        run_id = "deploy-cli-pre-theme-check-text-parse-failure-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = (
                "text-parse-failure"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (1, 1))
        safe_evidence = {
            "failure_phase": "text-parse",
            "process_category": "validation",
        }
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_TEXT_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_TEXT_PARSE_STOP_REASON,
                merged_stdout=True,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_TEXT_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_TEXT_PARSE_STOP_REASON,
                merged_stdout=True,
            ),
            "pre Theme Check text parse failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_TEXT_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_TEXT_PARSE_STOP_REASON,
                merged_stdout=False,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_TEXT_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_TEXT_PARSE_STOP_REASON,
                merged_stdout=False,
            ),
            "pre Theme Check text parse failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=PRE_THEME_CHECK_TEXT_PARSE_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS,
                expected_rust_error=PRE_THEME_CHECK_TEXT_PARSE_ERROR,
            ),
            "pre Theme Check text parse failure runtime manifest",
        )

        raw_text = b"synthetic Theme Check text without a summary marker"
        self.assertNotIn(raw_text, rust.stdout.encode() + rust_report)
        self.assertNotIn(
            raw_text,
            (rust_runtime / "run-manifest.json").read_bytes(),
        )
        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "pre Theme Check text parse failure child order",
        )
        self.assertEqual(len(rust_events), 112)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "check"]
                for event in rust_events
            ),
            1,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", []) == ["version"]
                for event in rust_events
            ),
            1,
        )
        self.assertFalse(any("push" in event.get("argv", []) for event in rust_events))
        self.assertFalse(
            any(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "pull"]
                for event in rust_events
            )
        )
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_pre_theme_check_json_parse_failure_withholds_raw_payload_in_both(self) -> None:
        run_id = "deploy-cli-pre-theme-check-json-parse-failure-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = (
                "json-parse-failure"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (1, 1))
        safe_evidence = {
            "failure_phase": "json-parse",
            "process_category": "validation",
        }
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_JSON_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_JSON_PARSE_STOP_REASON,
                merged_stdout=True,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_JSON_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_JSON_PARSE_STOP_REASON,
                merged_stdout=True,
            ),
            "pre Theme Check JSON parse failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_JSON_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_JSON_PARSE_STOP_REASON,
                merged_stdout=False,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_evidence=safe_evidence,
                expected_summaries=PRE_THEME_CHECK_JSON_PARSE_FAILURE_SUMMARIES,
                expected_stop_reason=PRE_THEME_CHECK_JSON_PARSE_STOP_REASON,
                merged_stdout=False,
            ),
            "pre Theme Check JSON parse failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_rust_error=PRE_THEME_CHECK_JSON_PARSE_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
                expected_rust_error=PRE_THEME_CHECK_JSON_PARSE_ERROR,
            ),
            "pre Theme Check JSON parse failure runtime manifest",
        )

        raw_json = b"synthetic invalid Theme Check JSON payload"
        self.assertNotIn(raw_json, rust.stdout.encode() + rust_report)
        self.assertNotIn(
            raw_json,
            (rust_runtime / "run-manifest.json").read_bytes(),
        )
        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "pre Theme Check JSON parse failure child order",
        )
        self.assertEqual(len(rust_events), 113)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "check"]
                for event in rust_events
            ),
            2,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", []) == ["version"]
                for event in rust_events
            ),
            1,
        )
        self.assertFalse(any("push" in event.get("argv", []) for event in rust_events))
        self.assertFalse(
            any(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "pull"]
                for event in rust_events
            )
        )
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_pre_theme_check_consistency_failure_stops_remote_write_in_both(self) -> None:
        self._assert_pre_theme_check_validation_failure_in_both(
            scenario="consistency-severity-failure",
            run_id="deploy-cli-pre-theme-check-consistency-failure-differential",
            failure_phase="consistency",
            expected_children=113,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=PRE_THEME_CHECK_CONSISTENCY_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_CONSISTENCY_ERROR,
            expected_stop_reason=THEME_CHECK_CONSISTENCY_STOP_REASON,
            raw_payload=b"synthetic Theme Check consistency raw sentinel",
        )

    def test_pre_theme_check_cli_identity_drift_stops_remote_write_in_both(self) -> None:
        self._assert_pre_theme_check_validation_failure_in_both(
            scenario="identity-mismatch",
            run_id="deploy-cli-pre-theme-check-identity-mismatch-differential",
            failure_phase="cli-identity",
            process_category=None,
            expected_children=114,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=PRE_THEME_CHECK_CLI_IDENTITY_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_IDENTITY_ERROR,
            expected_stop_reason=THEME_CHECK_IDENTITY_STOP_REASON,
            raw_payload=b"3.99.1-synthetic-drift",
            expected_version_children=2,
        )

    def test_pre_theme_check_initial_identity_child_failure_stops_remote_write_in_both(
        self,
    ) -> None:
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "2"
        self._assert_pre_theme_check_validation_failure_in_both(
            scenario="",
            run_id="deploy-cli-pre-theme-check-initial-identity-child-failure-differential",
            failure_phase="cli-identity",
            process_category="nonzero",
            expected_exit_status=23,
            expected_returncode=23,
            expected_children=111,
            expected_theme_check_children=0,
            neutral_claims=NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS,
            expected_summaries=PRE_THEME_CHECK_CLI_IDENTITY_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_IDENTITY_PROCESS_ERROR,
            expected_stop_reason=THEME_CHECK_IDENTITY_PROCESS_STOP_REASON,
            raw_payload=b"synthetic-credential-sentinel",
        )

    def test_pre_theme_check_config_drift_stops_remote_write_in_both(self) -> None:
        self._assert_pre_theme_check_validation_failure_in_both(
            scenario="config-drift",
            run_id="deploy-cli-pre-theme-check-config-drift-differential",
            failure_phase="input-freeze",
            expected_children=118,
            expected_git_children=113,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=PRE_THEME_CHECK_INPUT_FREEZE_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_CONFIG_DRIFT_ERROR,
            expected_stop_reason=THEME_CHECK_CONFIG_DRIFT_STOP_REASON,
            raw_payload=b"synthetic Theme Check config drift raw sentinel",
            expected_version_children=2,
        )

    def test_pre_theme_check_missing_config_stops_remote_write_in_both(self) -> None:
        self._assert_pre_theme_check_validation_failure_in_both(
            scenario="config-missing",
            run_id="deploy-cli-pre-theme-check-missing-config-differential",
            failure_phase="input-freeze",
            expected_children=118,
            expected_git_children=113,
            expected_theme_check_children=2,
            neutral_claims=NEUTRAL_PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            expected_summaries=PRE_THEME_CHECK_INPUT_FREEZE_FAILURE_SUMMARIES,
            expected_error=THEME_CHECK_CONFIG_READ_ERROR,
            expected_stop_reason=THEME_CHECK_CONFIG_READ_STOP_REASON,
            raw_payload=b"synthetic Theme Check missing config raw sentinel",
            expected_version_children=2,
        )

    def _assert_pre_theme_check_validation_failure_in_both(
        self,
        *,
        scenario: str,
        run_id: str,
        failure_phase: str,
        expected_children: int,
        expected_theme_check_children: int,
        neutral_claims: list[str],
        expected_summaries: list[str],
        expected_error: str,
        expected_stop_reason: str,
        raw_payload: bytes,
        process_category: str | None = "validation",
        expected_exit_status: int | None = None,
        expected_returncode: int = 1,
        expected_version_children: int = 1,
        expected_git_children: int = 109,
    ) -> None:
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = scenario

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )
        self.assertEqual(
            (rust.returncode, reference.returncode),
            (expected_returncode, expected_returncode),
        )
        safe_evidence = {"failure_phase": failure_phase}
        if process_category is not None:
            safe_evidence["process_category"] = process_category
        if expected_exit_status is not None:
            safe_evidence["exit_status"] = expected_exit_status
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=True,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=True,
            ),
            f"pre Theme Check {failure_phase} failure merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_pre_theme_check_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=False,
            ),
            normalize_pre_theme_check_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                neutral_claims=neutral_claims,
                expected_evidence=safe_evidence,
                expected_summaries=expected_summaries,
                expected_stop_reason=expected_stop_reason,
                merged_stdout=False,
            ),
            f"pre Theme Check {failure_phase} failure persisted report",
        )
        rust_manifest = (rust_runtime / "run-manifest.json").read_bytes()
        reference_manifest = (reference_runtime / "run-manifest.json").read_bytes()
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads(rust_manifest),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_initial_claims,
                neutral_claims=neutral_claims,
                expected_rust_error=expected_error,
            ),
            normalize_execution_failure_manifest(
                json.loads(reference_manifest),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_initial_claims,
                neutral_claims=neutral_claims,
                expected_rust_error=expected_error,
            ),
            f"pre Theme Check {failure_phase} failure runtime manifest",
        )

        self.assertNotIn(
            raw_payload,
            rust.stdout.encode() + rust.stderr.encode() + rust_report + rust_manifest,
        )
        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            f"pre Theme Check {failure_phase} failure child order",
        )
        self.assertEqual(len(rust_events), expected_children)
        self.assertEqual(
            sum(event.get("tool") == "git" for event in rust_events),
            expected_git_children,
        )
        self.assertEqual(
            sum(event.get("tool") == "shopify" for event in rust_events),
            expected_children - expected_git_children,
        )
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "check"]
                for event in rust_events
            ),
            expected_theme_check_children,
        )
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", []) == ["version"]
                for event in rust_events
            ),
            expected_version_children,
        )
        self.assertFalse(any("push" in event.get("argv", []) for event in rust_events))
        self.assertFalse(
            any(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "pull"]
                for event in rust_events
            )
        )
        self.assertTrue(all("publish" not in event.get("argv", []) for event in rust_events))

        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )

    def test_live_pre_delivery_remains_unpublished_and_matches_closed_evidence(self) -> None:
        run_id = "deploy-cli-live-pre-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_THEME_ROLE"] = "main"
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--confirm-live", "42"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--confirm-live", "42"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (0, 0))
        self.assertEqual((rust.stderr, reference.stderr), ("", ""))
        normalized_rust_stdout = normalize_full_report(
            json.loads(rust.stdout),
            sandbox=self.rust,
            binary=composer_binary(),
            rust_side=True,
            source_initial_claims=self.source_initial_claims,
            source_passed_claims=self.source_live_passed_claims,
            merged_stdout=True,
            live_pre=True,
        )
        normalized_reference_stdout = normalize_full_report(
            json.loads(reference.stdout),
            sandbox=self.reference,
            binary=self.oracle,
            rust_side=False,
            source_initial_claims=self.source_initial_claims,
            source_passed_claims=self.source_live_passed_claims,
            merged_stdout=True,
            live_pre=True,
        )
        assert_safe_equal(
            self,
            normalized_rust_stdout,
            normalized_reference_stdout,
            "Live pre merged stdout",
        )
        plan = normalized_rust_stdout.get("plan")
        if not isinstance(plan, dict):
            self.fail("Live pre normalized report lost Plan")
        self.assertTrue(plan.get("live_write"))
        self.assertFalse(plan.get("publish_invoked"))

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report_bytes = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report_bytes = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_full_report(
                json.loads(rust_report_bytes),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_live_passed_claims,
                merged_stdout=False,
                live_pre=True,
            ),
            normalize_full_report(
                json.loads(reference_report_bytes),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_live_passed_claims,
                merged_stdout=False,
                live_pre=True,
            ),
            "Live pre persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report_bytes,
                rust_side=True,
                source_passed_claims=self.source_live_passed_claims,
                neutral_passed_claims=NEUTRAL_LIVE_PASSED_CLAIMS,
                fixed_claim_index=1,
            ),
            normalize_execution_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report_bytes,
                rust_side=False,
                source_passed_claims=self.source_live_passed_claims,
                neutral_passed_claims=NEUTRAL_LIVE_PASSED_CLAIMS,
                fixed_claim_index=1,
            ),
            "Live pre runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "Live pre child argv/cwd/fd/env/order",
        )
        self.assertEqual(len(rust_events), 140)
        self.assertTrue(
            all("publish" not in event.get("argv", []) for event in rust_events)
        )
        self.rust.assert_live_delivery_temp_cleanup(self)
        self.reference.assert_live_delivery_temp_cleanup(self)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

    def test_post_theme_check_inherited_ratchet_null_slices_match_source(self) -> None:
        run_id = "deploy-cli-post-theme-check-inherited-ratchet-differential"
        for sandbox in (self.rust, self.reference):
            config = sandbox.root / "config" / "theme-check.deploy.yml"
            config.parent.mkdir(parents=True, exist_ok=True)
            config.write_text("root: .\n", encoding="utf-8")
            sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = (
                "inherited-error"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual((rust.returncode, reference.returncode), (0, 0))
        rust_report = json.loads(rust.stdout)
        reference_report = json.loads(reference.stdout)
        for report in (rust_report, reference_report):
            self.assertEqual(report["status"], "passed")
            self.assertEqual(report["deployment_status"], "readback_verified")
            self.assertEqual(report["theme_check_status"], "passed")
        rust_theme_check = next(
            step for step in rust_report["steps"] if step["id"] == "theme-check"
        )
        reference_theme_check = next(
            step
            for step in reference_report["steps"]
            if step["id"] == "theme-check"
        )
        rust_evidence = copy.deepcopy(rust_theme_check["evidence"])
        reference_evidence = copy.deepcopy(reference_theme_check["evidence"])
        for evidence in (rust_evidence, reference_evidence):
            for field in (
                "changed_files",
                "removed_files",
                "unchanged_mismatch_files",
                "blocking_errors",
            ):
                self.assertIn(field, evidence)
                self.assertIsNone(evidence[field], field)
        normalize_theme_check_success_evidence(rust_evidence, rust_side=True)
        normalize_theme_check_success_evidence(reference_evidence, rust_side=False)
        assert_safe_equal(
            self,
            normalize_paths(rust_evidence, self.rust, composer_binary()),
            normalize_paths(reference_evidence, self.reference, self.oracle),
            "post Theme Check inherited ratchet evidence",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "post Theme Check inherited ratchet child order",
        )
        self.assertEqual(len(rust_events), 144)
        self.assertEqual(
            sum(
                event.get("tool") == "shopify"
                and event.get("argv", [])[:2] == ["theme", "check"]
                for event in rust_events
            ),
            4,
        )
        self.assertEqual(
            artifact_inventory(self.rust.root / "dist" / "alpha-store"),
            artifact_inventory(self.reference.root / "dist" / "alpha-store"),
        )

    def test_runtime_source_inspection_failure_continues_and_executor_report_wins(self) -> None:
        run_id = "deploy-cli-runtime-source-fallback-differential"
        self.rust.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "1"
        self.reference.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "1"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (0, 0))
        self.assertEqual((rust.stderr, reference.stderr), ("", ""))
        assert_safe_equal(
            self,
            normalize_full_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=True,
            ),
            normalize_full_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=True,
            ),
            "runtime source fallback execution stdout",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report_bytes = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report_bytes = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        rust_report = json.loads(rust_report_bytes)
        reference_report = json.loads(reference_report_bytes)
        assert_safe_equal(
            self,
            normalize_full_report(
                rust_report,
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=False,
            ),
            normalize_full_report(
                reference_report,
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=False,
            ),
            "runtime source fallback execution report",
        )
        fallback_tail = {
            "source commit unavailable because the project root is not a Git worktree",
            "source worktree was dirty when the runtime run began",
            "source HEAD was detached when the runtime run began",
        }
        self.assertTrue(fallback_tail.isdisjoint(rust_report["cannot_claim"]))

        assert_safe_equal(
            self,
            normalize_execution_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report_bytes,
                rust_side=True,
                source_passed_claims=self.source_passed_claims,
            ),
            normalize_execution_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report_bytes,
                rust_side=False,
                source_passed_claims=self.source_passed_claims,
            ),
            "runtime source fallback execution manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "runtime source fallback child order",
        )
        self.assertEqual(len(rust_events), 124)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

    def test_runtime_source_inspection_failure_dry_and_early_vectors_match(self) -> None:
        dry_run_id = "deploy-cli-runtime-source-fallback-dry-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "1"
        rust_dry = self.rust.run_deploy(
            dry_run_id,
            binary=composer_binary(),
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )
        reference_dry = self.reference.run_deploy(
            dry_run_id,
            binary=self.oracle,
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )
        self.assertEqual((rust_dry.returncode, reference_dry.returncode), (0, 0))
        assert_safe_equal(
            self,
            normalize_dry_plan(
                json.loads(rust_dry.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            normalize_dry_plan(
                json.loads(reference_dry.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            "runtime source fallback dry stdout",
        )
        rust_dry_runtime = self.rust.runtime_root(dry_run_id)
        reference_dry_runtime = self.reference.runtime_root(dry_run_id)
        rust_dry_report = (rust_dry_runtime / "reports" / "deploy.json").read_bytes()
        reference_dry_report = (
            reference_dry_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_dry_plan(
                json.loads(rust_dry_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            normalize_dry_plan(
                json.loads(reference_dry_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            "runtime source fallback dry report",
        )
        assert_safe_equal(
            self,
            normalize_dry_manifest(
                json.loads((rust_dry_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_dry_report,
                rust_side=True,
                source_runtime_claims=self.source_runtime_fallback_claims,
                neutral_runtime_claims=NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS,
            ),
            normalize_dry_manifest(
                json.loads(
                    (reference_dry_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_dry_report,
                rust_side=False,
                source_runtime_claims=self.source_runtime_fallback_claims,
                neutral_runtime_claims=NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS,
            ),
            "runtime source fallback dry manifest",
        )
        rust_dry_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_dry_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_dry_events,
            reference_dry_events,
            "runtime source fallback dry child order",
        )
        self.assertEqual(len(rust_dry_events), 7)

        for sandbox in (self.rust, self.reference):
            sandbox.reset_observations()
            sandbox.environment.pop("COMPOSER_DEPLOY_GIT_FAIL_CALL", None)
            sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALLS"] = "1,2"
        early_run_id = "deploy-cli-runtime-source-fallback-early-differential"
        rust_early = self.rust.run_deploy(
            early_run_id,
            binary=composer_binary(),
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )
        reference_early = self.reference.run_deploy(
            early_run_id,
            binary=self.oracle,
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )
        self.assertEqual((rust_early.returncode, reference_early.returncode), (23, 23))
        self.assertEqual((rust_early.stdout, reference_early.stdout), ("", ""))
        rust_early_runtime = self.rust.runtime_root(early_run_id)
        reference_early_runtime = self.reference.runtime_root(early_run_id)
        rust_early_report = (
            rust_early_runtime / "reports" / "deploy.json"
        ).read_bytes()
        reference_early_report = (
            reference_early_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_early_failure_report(
                json.loads(rust_early_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                expected_phase="source-branch-gate",
                expected_rust_error=SOURCE_GATE_ERROR,
                source_runtime_claims=self.source_runtime_fallback_claims,
                neutral_runtime_claims=NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS,
            ),
            normalize_early_failure_report(
                json.loads(reference_early_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                expected_phase="source-branch-gate",
                expected_rust_error=SOURCE_GATE_ERROR,
                source_runtime_claims=self.source_runtime_fallback_claims,
                neutral_runtime_claims=NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS,
            ),
            "runtime source fallback early report",
        )
        assert_safe_equal(
            self,
            normalize_early_failure_manifest(
                json.loads((rust_early_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_early_report,
                rust_side=True,
                expected_rust_error=SOURCE_GATE_ERROR,
                source_runtime_claims=self.source_runtime_fallback_claims,
                neutral_runtime_claims=NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS,
            ),
            normalize_early_failure_manifest(
                json.loads(
                    (reference_early_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_early_report,
                rust_side=False,
                expected_rust_error=SOURCE_GATE_ERROR,
                source_runtime_claims=self.source_runtime_fallback_claims,
                neutral_runtime_claims=NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS,
            ),
            "runtime source fallback early manifest",
        )
        rust_early_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_early_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_early_events,
            reference_early_events,
            "runtime source fallback early child order",
        )
        self.assertEqual(len(rust_early_events), 2)
        self.assertEqual(
            runtime_files(rust_early_runtime),
            runtime_files(reference_early_runtime),
        )

    def test_runtime_source_state_matrix_dry_early_and_executor_selection_match(self) -> None:
        state_cases = [
            ("clean", False, False),
            ("dirty", True, False),
            ("detached", False, True),
            ("dirty-detached", True, True),
        ]
        for label, dirty, detached in state_cases:
            with self.subTest(shape="dry", state=label):
                for sandbox in (self.rust, self.reference):
                    sandbox.reset_observations()
                    for key, enabled in (
                        ("COMPOSER_DEPLOY_INITIAL_SOURCE_DIRTY", dirty),
                        ("COMPOSER_DEPLOY_INITIAL_SOURCE_DETACHED", detached),
                    ):
                        if enabled:
                            sandbox.environment[key] = "1"
                        else:
                            sandbox.environment.pop(key, None)

                source_runtime_claims = [self.source_runtime_fallback_claims[0]]
                neutral_runtime_claims = [NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS[0]]
                if dirty:
                    source_runtime_claims.append(self.source_runtime_fallback_claims[2])
                    neutral_runtime_claims.append(
                        NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS[2]
                    )
                if detached:
                    source_runtime_claims.append(self.source_runtime_fallback_claims[3])
                    neutral_runtime_claims.append(
                        NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS[3]
                    )
                neutral_runtime_claims.append(RUNTIME_PATH_CLAIM)

                run_id = f"deploy-cli-runtime-source-state-{label}-dry-differential"
                rust = self.rust.run_deploy(
                    run_id,
                    binary=composer_binary(),
                    source_class="dev",
                    dry_run=True,
                    configured=False,
                    json_output=True,
                )
                reference = self.reference.run_deploy(
                    run_id,
                    binary=self.oracle,
                    source_class="dev",
                    dry_run=True,
                    configured=False,
                    json_output=True,
                )

                self.assertEqual((rust.returncode, reference.returncode), (0, 0))
                assert_safe_equal(
                    self,
                    normalize_dry_plan(
                        json.loads(rust.stdout),
                        sandbox=self.rust,
                        binary=composer_binary(),
                        rust_side=True,
                        source_initial_claims=self.source_initial_claims,
                        merged_stdout=True,
                    ),
                    normalize_dry_plan(
                        json.loads(reference.stdout),
                        sandbox=self.reference,
                        binary=self.oracle,
                        rust_side=False,
                        source_initial_claims=self.source_initial_claims,
                        merged_stdout=True,
                    ),
                    f"runtime source state {label} dry stdout",
                )
                rust_runtime = self.rust.runtime_root(run_id)
                reference_runtime = self.reference.runtime_root(run_id)
                rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
                reference_report = (
                    reference_runtime / "reports" / "deploy.json"
                ).read_bytes()
                assert_safe_equal(
                    self,
                    normalize_dry_plan(
                        json.loads(rust_report),
                        sandbox=self.rust,
                        binary=composer_binary(),
                        rust_side=True,
                        source_initial_claims=self.source_initial_claims,
                        merged_stdout=False,
                    ),
                    normalize_dry_plan(
                        json.loads(reference_report),
                        sandbox=self.reference,
                        binary=self.oracle,
                        rust_side=False,
                        source_initial_claims=self.source_initial_claims,
                        merged_stdout=False,
                    ),
                    f"runtime source state {label} dry report",
                )
                assert_safe_equal(
                    self,
                    normalize_dry_manifest(
                        json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                        sandbox=self.rust,
                        report_bytes=rust_report,
                        rust_side=True,
                        source_runtime_claims=source_runtime_claims,
                        neutral_runtime_claims=neutral_runtime_claims,
                    ),
                    normalize_dry_manifest(
                        json.loads(
                            (reference_runtime / "run-manifest.json").read_bytes()
                        ),
                        sandbox=self.reference,
                        report_bytes=reference_report,
                        rust_side=False,
                        source_runtime_claims=source_runtime_claims,
                        neutral_runtime_claims=neutral_runtime_claims,
                    ),
                    f"runtime source state {label} dry manifest",
                )
                rust_events = normalize_full_events(
                    self.rust.events(), self.rust, composer_binary(), rust_side=True
                )
                reference_events = normalize_full_events(
                    self.reference.events(),
                    self.reference,
                    self.oracle,
                    rust_side=False,
                )
                assert_safe_equal(
                    self,
                    rust_events,
                    reference_events,
                    f"runtime source state {label} dry child order",
                )
                self.assertEqual(len(rust_events), 9)
                self.assertEqual(
                    runtime_files(rust_runtime), runtime_files(reference_runtime)
                )

        source_runtime_claims = [
            self.source_runtime_fallback_claims[0],
            self.source_runtime_fallback_claims[2],
            self.source_runtime_fallback_claims[3],
        ]
        neutral_runtime_claims = [
            NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS[0],
            NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS[2],
            NEUTRAL_RUNTIME_SOURCE_FALLBACK_CLAIMS[3],
            RUNTIME_PATH_CLAIM,
        ]
        for sandbox in (self.rust, self.reference):
            sandbox.reset_observations()
            sandbox.environment["COMPOSER_DEPLOY_INITIAL_SOURCE_DIRTY"] = "1"
            sandbox.environment["COMPOSER_DEPLOY_INITIAL_SOURCE_DETACHED"] = "1"

        early_run_id = "deploy-cli-runtime-source-state-dirty-detached-early-differential"
        rust_early = self.rust.run_deploy(
            early_run_id,
            binary=composer_binary(),
            configured=False,
        )
        reference_early = self.reference.run_deploy(
            early_run_id,
            binary=self.oracle,
            configured=False,
        )
        self.assertEqual((rust_early.returncode, reference_early.returncode), (1, 1))
        self.assertEqual((rust_early.stdout, reference_early.stdout), ("", ""))
        rust_early_runtime = self.rust.runtime_root(early_run_id)
        reference_early_runtime = self.reference.runtime_root(early_run_id)
        rust_early_report = (
            rust_early_runtime / "reports" / "deploy.json"
        ).read_bytes()
        reference_early_report = (
            reference_early_runtime / "reports" / "deploy.json"
        ).read_bytes()
        missing_selector_error = (
            "real deploy requires --target-theme-id or --target-theme-name"
        )
        assert_safe_equal(
            self,
            normalize_early_failure_report(
                json.loads(rust_early_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                expected_phase="target-identity-validation",
                expected_rust_error=missing_selector_error,
                source_runtime_claims=source_runtime_claims,
                neutral_runtime_claims=neutral_runtime_claims,
            ),
            normalize_early_failure_report(
                json.loads(reference_early_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                expected_phase="target-identity-validation",
                expected_rust_error=missing_selector_error,
                source_runtime_claims=source_runtime_claims,
                neutral_runtime_claims=neutral_runtime_claims,
            ),
            "runtime dirty detached early report",
        )
        assert_safe_equal(
            self,
            normalize_early_failure_manifest(
                json.loads((rust_early_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_early_report,
                rust_side=True,
                expected_rust_error=missing_selector_error,
                source_runtime_claims=source_runtime_claims,
                neutral_runtime_claims=neutral_runtime_claims,
            ),
            normalize_early_failure_manifest(
                json.loads(
                    (reference_early_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_early_report,
                rust_side=False,
                expected_rust_error=missing_selector_error,
                source_runtime_claims=source_runtime_claims,
                neutral_runtime_claims=neutral_runtime_claims,
            ),
            "runtime dirty detached early manifest",
        )
        rust_early_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_early_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_early_events,
            reference_early_events,
            "runtime dirty detached early child order",
        )
        self.assertEqual(len(rust_early_events), 9)
        self.assertEqual(
            runtime_files(rust_early_runtime), runtime_files(reference_early_runtime)
        )

        for sandbox in (self.rust, self.reference):
            sandbox.reset_observations()
        executor_run_id = (
            "deploy-cli-runtime-source-state-dirty-detached-executor-differential"
        )
        rust_executor = self.rust.run_deploy(
            executor_run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference_executor = self.reference.run_deploy(
            executor_run_id,
            binary=self.oracle,
            json_output=True,
        )
        self.assertEqual(
            (rust_executor.returncode, reference_executor.returncode), (0, 0)
        )
        assert_safe_equal(
            self,
            normalize_full_report(
                json.loads(rust_executor.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=True,
            ),
            normalize_full_report(
                json.loads(reference_executor.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=True,
            ),
            "runtime dirty detached executor stdout",
        )
        rust_executor_runtime = self.rust.runtime_root(executor_run_id)
        reference_executor_runtime = self.reference.runtime_root(executor_run_id)
        rust_executor_report = (
            rust_executor_runtime / "reports" / "deploy.json"
        ).read_bytes()
        reference_executor_report = (
            reference_executor_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_full_report(
                json.loads(rust_executor_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=False,
            ),
            normalize_full_report(
                json.loads(reference_executor_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_passed_claims=self.source_passed_claims,
                merged_stdout=False,
            ),
            "runtime dirty detached executor report",
        )
        assert_safe_equal(
            self,
            normalize_execution_manifest(
                json.loads(
                    (rust_executor_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.rust,
                report_bytes=rust_executor_report,
                rust_side=True,
                source_passed_claims=self.source_passed_claims,
            ),
            normalize_execution_manifest(
                json.loads(
                    (reference_executor_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_executor_report,
                rust_side=False,
                source_passed_claims=self.source_passed_claims,
            ),
            "runtime dirty detached executor manifest",
        )
        rust_executor_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_executor_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_executor_events,
            reference_executor_events,
            "runtime dirty detached executor child order",
        )
        self.assertEqual(len(rust_executor_events), 126)
        self.assertEqual(
            runtime_files(rust_executor_runtime),
            runtime_files(reference_executor_runtime),
        )
        for report in (
            json.loads(rust_executor_report),
            json.loads(reference_executor_report),
        ):
            self.assertTrue(
                all(
                    claim not in report["cannot_claim"]
                    for claim in source_runtime_claims[1:]
                )
            )

    def test_persistent_dirty_detached_stops_at_runtime_consumer_in_both(self) -> None:
        run_id = "deploy-cli-persistent-dirty-detached-runtime-consumer-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_PERSISTENT_SOURCE_DIRTY"] = "1"
            sandbox.environment["COMPOSER_DEPLOY_PERSISTENT_SOURCE_DETACHED"] = "1"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (1, 1))
        assert_safe_equal(
            self,
            normalize_artifact_runtime_rejection_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            normalize_artifact_runtime_rejection_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            "persistent dirty detached merged failure report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_artifact_runtime_rejection_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            normalize_artifact_runtime_rejection_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            "persistent dirty detached persisted failure report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_ARTIFACT_RUNTIME_REJECTION_CLAIMS,
                expected_rust_error=ARTIFACT_RUNTIME_REJECTION_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_ARTIFACT_RUNTIME_REJECTION_CLAIMS,
                expected_rust_error=ARTIFACT_RUNTIME_REJECTION_ERROR,
            ),
            "persistent dirty detached top-level manifest",
        )

        source_child_claims = [
            self.source_runtime_fallback_claims[0],
            self.source_runtime_fallback_claims[2],
            self.source_runtime_fallback_claims[3],
        ]
        neutral_child_claims = [*source_child_claims, RUNTIME_PATH_CLAIM]
        rust_child = (
            self.rust.root / ".runtime" / "deploy-plan" / "alpha-store" / run_id
        )
        reference_child = (
            self.reference.root
            / ".runtime"
            / "deploy-plan"
            / "alpha-store"
            / run_id
        )
        assert_safe_equal(
            self,
            normalize_child_runtime_manifest(
                json.loads((rust_child / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                runtime_root=rust_child,
                rust_side=True,
                source_claims=source_child_claims,
                neutral_claims=neutral_child_claims,
            ),
            normalize_child_runtime_manifest(
                json.loads((reference_child / "run-manifest.json").read_bytes()),
                sandbox=self.reference,
                runtime_root=reference_child,
                rust_side=False,
                source_claims=source_child_claims,
                neutral_claims=neutral_child_claims,
            ),
            "persistent dirty detached deploy-plan child manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "persistent dirty detached child order",
        )
        self.assertEqual(len(rust_events), 40)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertEqual(runtime_files(rust_child), runtime_files(reference_child))
        self.assertTrue(
            (rust_child / "reports" / "deploy-plan.json").is_file()
        )
        self.assertTrue(
            (reference_child / "reports" / "deploy-plan.json").is_file()
        )
        self.assertFalse(any("push" in event.get("argv", []) for event in rust_events))

    def test_target_list_failure_exit_report_and_child_stop_order_match(self) -> None:
        run_id = "deploy-cli-target-list-failure-differential"
        self.rust.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL"] = "1"
        self.reference.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL"] = "1"
        rust = self.rust.run_deploy(run_id, binary=composer_binary())
        reference = self.reference.run_deploy(run_id, binary=self.oracle)

        self.assertEqual((rust.returncode, reference.returncode), (1, 1))
        if rust.stdout or reference.stdout:
            self.fail("target-list failure unexpectedly emitted JSON stdout")
        self.assertNotIn(SYNTHETIC_CREDENTIAL_SENTINEL, rust.stderr)

        rust_report_bytes = (
            self.rust.runtime_root(run_id) / "reports" / "deploy.json"
        ).read_bytes()
        reference_report_bytes = (
            self.reference.runtime_root(run_id) / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_early_failure_report(
                json.loads(rust_report_bytes),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                expected_phase="target-resolution",
                expected_rust_error=TARGET_LIST_ERROR,
                expected_rust_target_error=TARGET_LIST_RESOLUTION_ERROR,
            ),
            normalize_early_failure_report(
                json.loads(reference_report_bytes),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                expected_phase="target-resolution",
                expected_rust_error=TARGET_LIST_ERROR,
                expected_rust_target_error=TARGET_LIST_RESOLUTION_ERROR,
            ),
            "target-list failure report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        assert_safe_equal(
            self,
            normalize_early_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report_bytes,
                rust_side=True,
                expected_rust_error=TARGET_LIST_ERROR,
            ),
            normalize_early_failure_manifest(
                json.loads((reference_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.reference,
                report_bytes=reference_report_bytes,
                rust_side=False,
                expected_rust_error=TARGET_LIST_ERROR,
            ),
            "target-list failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "target-list failure child stop order",
        )
        self.assertEqual(len(rust_events), 10)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertFalse((self.rust.root / "dist" / "alpha-store").exists())
        self.assertFalse((self.reference.root / "dist" / "alpha-store").exists())

    def test_sync_pull_failure_report_manifest_and_failure_order_match(self) -> None:
        run_id = "deploy-cli-sync-pull-failure-differential"
        self.rust.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "21"
        self.reference.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "21"
        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (23, 23))
        self.assertNotIn(SYNTHETIC_CREDENTIAL_SENTINEL, rust.stderr)
        self.assertTrue(rust.stdout.endswith("\n"))
        self.assertTrue(reference.stdout.endswith("\n"))
        assert_safe_equal(
            self,
            normalize_sync_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            normalize_sync_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=True,
            ),
            "sync-pull failure merged stdout",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report_bytes = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report_bytes = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_sync_failure_report(
                json.loads(rust_report_bytes),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            normalize_sync_failure_report(
                json.loads(reference_report_bytes),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                merged_stdout=False,
            ),
            "sync-pull failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report_bytes,
                rust_side=True,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_SYNC_FAILURE_CLAIMS,
                expected_rust_error=SYNC_FAILURE_MANIFEST_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads((reference_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.reference,
                report_bytes=reference_report_bytes,
                rust_side=False,
                source_claims=self.source_initial_claims,
                neutral_claims=NEUTRAL_SYNC_FAILURE_CLAIMS,
                expected_rust_error=SYNC_FAILURE_MANIFEST_ERROR,
            ),
            "sync-pull failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "sync-pull failure child order",
        )
        self.assertEqual(len(rust_events), 25)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertFalse((self.rust.root / "dist" / "alpha-store").exists())
        self.assertFalse((self.reference.root / "dist" / "alpha-store").exists())

    def test_ambiguous_push_failure_report_artifact_and_order_match(self) -> None:
        for scenario in (
            "post-push-confirmed",
            "post-push-mismatch",
            "post-push-unavailable",
        ):
            with self.subTest(scenario=scenario):
                rust_sandbox = DeploySandbox()
                reference_sandbox = DeploySandbox(
                    artifact_namespace=self.artifact_namespace,
                    deploy_namespace=self.deploy_namespace,
                )
                try:
                    for sandbox in (rust_sandbox, reference_sandbox):
                        sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "116"
                        sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = scenario
                    run_id = f"deploy-cli-{scenario}-differential"
                    rust = rust_sandbox.run_deploy(
                        run_id,
                        binary=composer_binary(),
                        json_output=True,
                    )
                    reference = reference_sandbox.run_deploy(
                        run_id,
                        binary=self.oracle,
                        json_output=True,
                    )

                    self.assertEqual(
                        (rust.returncode, reference.returncode),
                        (23, 23),
                    )
                    self.assertNotIn(SYNTHETIC_CREDENTIAL_SENTINEL, rust.stderr)
                    self.assertTrue(rust.stdout.endswith("\n"))
                    self.assertTrue(reference.stdout.endswith("\n"))
                    assert_safe_equal(
                        self,
                        normalize_push_failure_report(
                            json.loads(rust.stdout),
                            sandbox=rust_sandbox,
                            binary=composer_binary(),
                            rust_side=True,
                            source_initial_claims=self.source_initial_claims,
                            source_push_claims=self.source_push_incomplete_claims,
                            merged_stdout=True,
                            remote_unavailable=scenario == "post-push-unavailable",
                        ),
                        normalize_push_failure_report(
                            json.loads(reference.stdout),
                            sandbox=reference_sandbox,
                            binary=self.oracle,
                            rust_side=False,
                            source_initial_claims=self.source_initial_claims,
                            source_push_claims=self.source_push_incomplete_claims,
                            merged_stdout=True,
                            remote_unavailable=scenario == "post-push-unavailable",
                        ),
                        "ambiguous push merged stdout",
                    )

                    rust_runtime = rust_sandbox.runtime_root(run_id)
                    reference_runtime = reference_sandbox.runtime_root(run_id)
                    rust_report_bytes = (
                        rust_runtime / "reports" / "deploy.json"
                    ).read_bytes()
                    reference_report_bytes = (
                        reference_runtime / "reports" / "deploy.json"
                    ).read_bytes()
                    assert_safe_equal(
                        self,
                        normalize_push_failure_report(
                            json.loads(rust_report_bytes),
                            sandbox=rust_sandbox,
                            binary=composer_binary(),
                            rust_side=True,
                            source_initial_claims=self.source_initial_claims,
                            source_push_claims=self.source_push_incomplete_claims,
                            merged_stdout=False,
                            remote_unavailable=scenario == "post-push-unavailable",
                        ),
                        normalize_push_failure_report(
                            json.loads(reference_report_bytes),
                            sandbox=reference_sandbox,
                            binary=self.oracle,
                            rust_side=False,
                            source_initial_claims=self.source_initial_claims,
                            source_push_claims=self.source_push_incomplete_claims,
                            merged_stdout=False,
                            remote_unavailable=scenario == "post-push-unavailable",
                        ),
                        "ambiguous push persisted report",
                    )
                    assert_safe_equal(
                        self,
                        normalize_execution_failure_manifest(
                            json.loads(
                                (rust_runtime / "run-manifest.json").read_bytes()
                            ),
                            sandbox=rust_sandbox,
                            report_bytes=rust_report_bytes,
                            rust_side=True,
                            source_claims=self.source_push_incomplete_claims,
                            neutral_claims=NEUTRAL_PUSH_INCOMPLETE_CLAIMS,
                            expected_rust_error=PUSH_FAILURE_MANIFEST_ERROR,
                        ),
                        normalize_execution_failure_manifest(
                            json.loads(
                                (reference_runtime / "run-manifest.json").read_bytes()
                            ),
                            sandbox=reference_sandbox,
                            report_bytes=reference_report_bytes,
                            rust_side=False,
                            source_claims=self.source_push_incomplete_claims,
                            neutral_claims=NEUTRAL_PUSH_INCOMPLETE_CLAIMS,
                            expected_rust_error=PUSH_FAILURE_MANIFEST_ERROR,
                        ),
                        "ambiguous push runtime manifest",
                    )

                    rust_events = normalize_full_events(
                        rust_sandbox.events(),
                        rust_sandbox,
                        composer_binary(),
                        rust_side=True,
                    )
                    reference_events = normalize_full_events(
                        reference_sandbox.events(),
                        reference_sandbox,
                        self.oracle,
                        rust_side=False,
                    )
                    assert_safe_equal(
                        self,
                        rust_events,
                        reference_events,
                        "ambiguous push child order",
                    )
                    self.assertEqual(len(rust_events), 120)
                    rust_inventory = artifact_inventory(
                        rust_sandbox.root / "dist" / "alpha-store"
                    )
                    reference_inventory = artifact_inventory(
                        reference_sandbox.root / "dist" / "alpha-store"
                    )
                    self.assertEqual(rust_inventory, reference_inventory)
                    self.assertEqual(
                        artifact_root_sha256(rust_inventory),
                        artifact_root_sha256(reference_inventory),
                    )
                    self.assertEqual(
                        runtime_files(rust_runtime),
                        runtime_files(reference_runtime),
                    )
                finally:
                    rust_sandbox.close()
                    reference_sandbox.close()

    def test_post_push_remote_lookup_failure_report_artifact_and_order_match(
        self,
    ) -> None:
        run_id = "deploy-cli-post-push-binding-unavailable-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
                "post-push-unavailable"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (29, 29))
        self.assertNotIn(SYNTHETIC_CREDENTIAL_SENTINEL, rust.stderr)
        assert_safe_equal(
            self,
            normalize_post_push_binding_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_push_claims=self.source_push_incomplete_claims,
                merged_stdout=True,
            ),
            normalize_post_push_binding_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_push_claims=self.source_push_incomplete_claims,
                merged_stdout=True,
            ),
            "post-push remote lookup failure merged stdout",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_post_push_binding_failure_report(
                json.loads(rust_report),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                source_initial_claims=self.source_initial_claims,
                source_push_claims=self.source_push_incomplete_claims,
                merged_stdout=False,
            ),
            normalize_post_push_binding_failure_report(
                json.loads(reference_report),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                source_initial_claims=self.source_initial_claims,
                source_push_claims=self.source_push_incomplete_claims,
                merged_stdout=False,
            ),
            "post-push remote lookup failure persisted report",
        )
        assert_safe_equal(
            self,
            normalize_execution_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report,
                rust_side=True,
                source_claims=self.source_push_incomplete_claims,
                neutral_claims=NEUTRAL_PUSH_INCOMPLETE_CLAIMS,
                expected_rust_error=PUSH_FAILURE_MANIFEST_ERROR,
            ),
            normalize_execution_failure_manifest(
                json.loads(
                    (reference_runtime / "run-manifest.json").read_bytes()
                ),
                sandbox=self.reference,
                report_bytes=reference_report,
                rust_side=False,
                source_claims=self.source_push_incomplete_claims,
                neutral_claims=NEUTRAL_PUSH_INCOMPLETE_CLAIMS,
                expected_rust_error=PUSH_FAILURE_MANIFEST_ERROR,
            ),
            "post-push remote lookup failure runtime manifest",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "post-push remote lookup failure child order",
        )
        self.assertEqual(len(rust_events), 120)
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in rust_events
            )
        )
        rust_inventory = artifact_inventory(self.rust.root / "dist" / "alpha-store")
        reference_inventory = artifact_inventory(
            self.reference.root / "dist" / "alpha-store"
        )
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            artifact_root_sha256(rust_inventory),
            artifact_root_sha256(reference_inventory),
        )
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))

    def test_successful_push_post_ref_mismatch_omits_remote_sha_in_both(self) -> None:
        run_id = "deploy-cli-post-push-binding-mismatch-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
                "post-push-mismatch"
            )

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (1, 1))
        normalize_arguments = {
            "source_initial_claims": self.source_initial_claims,
            "source_push_claims": self.source_push_incomplete_claims,
            "expected_process_category": "validation",
            "expected_exit_status": None,
        }
        assert_safe_equal(
            self,
            normalize_post_push_binding_failure_report(
                json.loads(rust.stdout),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                merged_stdout=True,
                **normalize_arguments,
            ),
            normalize_post_push_binding_failure_report(
                json.loads(reference.stdout),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                merged_stdout=True,
                **normalize_arguments,
            ),
            "post-push mismatch merged report",
        )

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        assert_safe_equal(
            self,
            normalize_post_push_binding_failure_report(
                json.loads((rust_runtime / "reports" / "deploy.json").read_bytes()),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                merged_stdout=False,
                **normalize_arguments,
            ),
            normalize_post_push_binding_failure_report(
                json.loads(
                    (reference_runtime / "reports" / "deploy.json").read_bytes()
                ),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                merged_stdout=False,
                **normalize_arguments,
            ),
            "post-push mismatch persisted report",
        )

        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "post-push mismatch child order",
        )
        self.assertEqual(len(rust_events), 120)
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in rust_events
            )
        )

    def test_fixed_store_claim_slot_rejects_broad_reorder_delete_mutants(self) -> None:
        source_claims = list(self.source_initial_claims)
        normalized = normalize_claim_vector(
            source_claims,
            rust_side=False,
            source_claims=source_claims,
            neutral_claims=NEUTRAL_INITIAL_CLAIMS,
            fixed_index=3,
        )
        self.assertEqual(normalized, NEUTRAL_INITIAL_CLAIMS)
        self.assertEqual(
            normalize_claim_vector(
                list(NEUTRAL_INITIAL_CLAIMS),
                rust_side=True,
                source_claims=source_claims,
                neutral_claims=NEUTRAL_INITIAL_CLAIMS,
                fixed_index=3,
            ),
            NEUTRAL_INITIAL_CLAIMS,
        )

        number = re.search(r"\d+", source_claims[3])
        if number is None:
            self.fail("audited fixed-store claim no longer has a numeric slot")
        numeric_mutant = list(source_claims)
        numeric_mutant[3] = (
            source_claims[3][: number.start()]
            + str(int(number.group()) + 1)
            + source_claims[3][number.end() :]
        )
        reordered = list(source_claims)
        reordered[2], reordered[3] = reordered[3], reordered[2]
        deleted = [*source_claims[:3], *source_claims[4:]]
        nonfixed_mutant = list(source_claims)
        nonfixed_mutant[0] = nonfixed_mutant[0] + chr(0x78)
        for label, mutant in (
            ("numeric", numeric_mutant),
            ("reordered", reordered),
            ("deleted", deleted),
            ("nonfixed", nonfixed_mutant),
            ("skipped", []),
        ):
            try:
                normalize_claim_vector(
                    mutant,
                    rust_side=False,
                    source_claims=source_claims,
                    neutral_claims=NEUTRAL_INITIAL_CLAIMS,
                    fixed_index=3,
                )
            except AssertionError:
                continue
            self.fail(f"claim normalizer accepted the {label} mutant")

        fixed_bytes = source_claims[3].encode("utf-8")
        tracked = subprocess.check_output(
            ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
        )
        for raw_path in tracked.split(b"\0"):
            if not raw_path:
                continue
            path = Path(os.fsdecode(raw_path))
            if path.name == ".env" or path.name.startswith(".env."):
                continue
            body = path.read_bytes()
            if b"\0" not in body[:8192] and fixed_bytes in body:
                self.fail("audited fixed-store claim leaked into a tracked project file")

    def test_readback_oid_taint_stops_before_cross_child_argv(self) -> None:
        run_id = "deploy-cli-readback-oid-taint-differential"
        for sandbox in (self.rust, self.reference):
            sandbox.environment["COMPOSER_DEPLOY_TAINT_VALUE"] = TAINTED_IDENTITY
            sandbox.environment["COMPOSER_DEPLOY_TAINT_READBACK_OID"] = "1"

        rust = self.rust.run_deploy(
            run_id,
            binary=composer_binary(),
            json_output=True,
        )
        reference = self.reference.run_deploy(
            run_id,
            binary=self.oracle,
            json_output=True,
        )

        self.assertEqual((rust.returncode, reference.returncode), (1, 97))
        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        self.assertEqual((len(rust_events), len(reference_events)), (123, 124))
        assert_safe_equal(
            self,
            rust_events[:122],
            reference_events[:122],
            "readback OID taint pre-injection child order",
        )
        self.assertFalse(any(event.get("tainted_argv") for event in rust_events))
        tainted_reference = [
            event for event in reference_events if event.get("tainted_argv")
        ]
        self.assertEqual(len(tainted_reference), 1)
        self.assertEqual(
            tainted_reference[0]["argv"][-3:],
            ["cat-file", "blob", "<tainted-identity>"],
        )
        self.assertEqual(
            (tainted_reference[0]["call"], tainted_reference[0]["sequence"]),
            (121, 123),
        )

        rust_final = copy.deepcopy(rust_events[-1])
        reference_final = copy.deepcopy(reference_events[-1])
        self.assertEqual(
            (rust_final.pop("call"), rust_final.pop("sequence")),
            (121, 123),
        )
        self.assertEqual(
            (reference_final.pop("call"), reference_final.pop("sequence")),
            (122, 124),
        )
        assert_safe_equal(
            self,
            rust_final,
            reference_final,
            "readback OID taint post-stop bookkeeping child",
        )
        assert_tainted_identity_absent_from_rust_outputs(
            self,
            rust,
            self.rust.runtime_root(run_id),
        )

    def test_lineage_parent_failure_exit_report_and_child_stop_order_match(self) -> None:
        run_id = "deploy-cli-lineage-parent-failure-differential"
        self.rust.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "14"
        self.reference.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "14"
        rust = self.rust.run_deploy(run_id, binary=composer_binary())
        reference = self.reference.run_deploy(run_id, binary=self.oracle)

        self.assertEqual((rust.returncode, reference.returncode), (23, 23))
        if rust.stdout or reference.stdout:
            self.fail("lineage-parent failure unexpectedly emitted JSON stdout")
        self.assertNotIn(SYNTHETIC_CREDENTIAL_SENTINEL, rust.stderr)

        rust_runtime = self.rust.runtime_root(run_id)
        reference_runtime = self.reference.runtime_root(run_id)
        rust_report_bytes = (rust_runtime / "reports" / "deploy.json").read_bytes()
        reference_report_bytes = (
            reference_runtime / "reports" / "deploy.json"
        ).read_bytes()
        assert_safe_equal(
            self,
            normalize_early_failure_report(
                json.loads(rust_report_bytes),
                sandbox=self.rust,
                binary=composer_binary(),
                rust_side=True,
                expected_phase="deploy-lineage-parent-resolution",
                expected_rust_error=LINEAGE_PARENT_ERROR,
            ),
            normalize_early_failure_report(
                json.loads(reference_report_bytes),
                sandbox=self.reference,
                binary=self.oracle,
                rust_side=False,
                expected_phase="deploy-lineage-parent-resolution",
                expected_rust_error=LINEAGE_PARENT_ERROR,
            ),
            "lineage-parent failure report",
        )
        assert_safe_equal(
            self,
            normalize_early_failure_manifest(
                json.loads((rust_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.rust,
                report_bytes=rust_report_bytes,
                rust_side=True,
                expected_rust_error=LINEAGE_PARENT_ERROR,
            ),
            normalize_early_failure_manifest(
                json.loads((reference_runtime / "run-manifest.json").read_bytes()),
                sandbox=self.reference,
                report_bytes=reference_report_bytes,
                rust_side=False,
                expected_rust_error=LINEAGE_PARENT_ERROR,
            ),
            "lineage-parent failure runtime manifest",
        )
        rust_events = normalize_full_events(
            self.rust.events(), self.rust, composer_binary(), rust_side=True
        )
        reference_events = normalize_full_events(
            self.reference.events(), self.reference, self.oracle, rust_side=False
        )
        assert_safe_equal(
            self,
            rust_events,
            reference_events,
            "lineage-parent failure child stop order",
        )
        self.assertEqual(len(rust_events), 15)
        self.assertEqual(runtime_files(rust_runtime), runtime_files(reference_runtime))
        self.assertFalse((self.rust.root / "dist" / "alpha-store").exists())
        self.assertFalse((self.reference.root / "dist" / "alpha-store").exists())


def audited_source_file(path: Path, expected_sha256: str) -> str:
    if not path.is_file():
        raise AssertionError("audited Go deploy CLI source locator is unavailable")
    body = path.read_bytes()
    if hashlib.sha256(body).hexdigest() != expected_sha256:
        raise AssertionError("audited Go deploy CLI source locator drifted")
    return body.decode("utf-8", errors="strict")


def assert_tainted_identity_absent_from_rust_outputs(
    test_case: unittest.TestCase,
    completed: subprocess.CompletedProcess[str],
    runtime_root: Path,
) -> None:
    taint = TAINTED_IDENTITY.encode("utf-8")
    if taint in completed.stdout.encode() or taint in completed.stderr.encode():
        test_case.fail("tainted identity escaped into Rust process output")
    if not runtime_root.exists():
        return
    for path in runtime_root.rglob("*"):
        if path.is_symlink() or not path.is_file():
            continue
        if taint in path.read_bytes():
            test_case.fail("tainted identity escaped into a Rust runtime artifact")


def extract_source_initial_claims(source: str) -> list[str]:
    function = re.search(
        r"func initialCannotClaim\(\) \[\]string \{\s*"
        r"return \[\]string\{(?P<body>.*?)\n\s*\}\s*\n\}",
        source,
        re.DOTALL,
    )
    operator = re.search(
        r"operatorBindingCannotClaim\s*=\s*(?P<value>\"(?:\\.|[^\"\\])*\")",
        source,
    )
    if function is None or operator is None:
        raise AssertionError("audited source Cannot Claim locator shape drifted")
    literals = re.findall(r'"(?:\\.|[^"\\])*"', function.group("body"))
    if len(literals) != 4:
        raise AssertionError("audited source Cannot Claim literal count drifted")
    values = [decode_go_quoted(value) for value in literals]
    values.append(decode_go_quoted(operator.group("value")))
    if len(values) != 5 or any(not value for value in values):
        raise AssertionError("audited source Cannot Claim vector shape drifted")
    return values


def extract_source_runtime_fallback_claims(source: str) -> list[str]:
    function = re.search(
        r"func beginRuntime\([^)]*\) \(\*runartifact\.Run, \[\]string, error\) \{"
        r"(?P<body>.*?)\n\}",
        source,
        re.DOTALL,
    )
    if function is None:
        raise AssertionError("audited source runtime provenance locator drifted")
    body = function.group("body")
    patterns = [
        r"cannotClaim := \[\]string\{(?P<value>\"(?:\\.|[^\"\\])*\")\}",
        r"sourceErr != nil \{.*?cannotClaim = append\(cannotClaim, (?P<value>\"(?:\\.|[^\"\\])*\")\)",
        r"source\.WorktreeDirty \{\s*cannotClaim = append\(cannotClaim, (?P<value>\"(?:\\.|[^\"\\])*\")\)",
        r"source\.Detached \{\s*cannotClaim = append\(cannotClaim, (?P<value>\"(?:\\.|[^\"\\])*\")\)",
    ]
    values = []
    for pattern in patterns:
        matched = re.search(pattern, body, re.DOTALL)
        if matched is None:
            raise AssertionError("audited source runtime provenance claim shape drifted")
        values.append(decode_go_quoted(matched.group("value")))
    if len(values) != 4 or any(not value for value in values):
        raise AssertionError("audited source runtime provenance count drifted")
    return values


def extract_source_string_constant(source: str, name: str) -> str:
    matches = re.findall(
        rf"\b{re.escape(name)}\s*=\s*(?P<value>\"(?:\\.|[^\"\\])*\")",
        source,
    )
    if len(matches) != 1:
        raise AssertionError("audited source string constant locator drifted")
    value = decode_go_quoted(matches[0])
    if not value:
        raise AssertionError("audited source string constant is empty")
    return value


def extract_source_passed_claims(source: str) -> list[str]:
    passed = re.search(
        r"report\.Status = StatusPassed\s*"
        r"report\.CannotClaim = \[\]string\{(?P<base>.*?)\n\s*\}"
        r"(?P<tail>.*?)return report, nil",
        source,
        re.DOTALL,
    )
    operator = re.search(
        r"operatorBindingCannotClaim\s*=\s*(?P<value>\"(?:\\.|[^\"\\])*\")",
        source,
    )
    if passed is None or operator is None:
        raise AssertionError("audited source passed Cannot Claim locator shape drifted")
    base = re.findall(r'"(?:\\.|[^"\\])*"', passed.group("base"))
    theme_check = re.search(
        r"if plan\.ThemeCheckMode == ThemeCheckModeNone \{\s*"
        r"report\.CannotClaim = append\(\[\]string\{"
        r"(?P<value>\"(?:\\.|[^\"\\])*\")\}",
        passed.group("tail"),
        re.DOTALL,
    )
    if len(base) != 2 or theme_check is None:
        raise AssertionError("audited source passed Cannot Claim vector shape drifted")
    values = [decode_go_quoted(theme_check.group("value"))]
    values.extend(decode_go_quoted(value) for value in base)
    values.append(decode_go_quoted(operator.group("value")))
    if len(values) != 4 or any(not value for value in values):
        raise AssertionError("audited source passed Cannot Claim count drifted")
    return values


def extract_source_final_cas_claims(
    source: str,
    source_passed_claims: list[str],
) -> list[str]:
    function = re.search(
        r"func failedReadbackCannotClaim\(result StepResult\) \[\]string \{"
        r"(?P<body>.*?)\n\}",
        source,
        re.DOTALL,
    )
    if function is None or len(source_passed_claims) != 4:
        raise AssertionError("audited source failed-readback claim locator drifted")
    body = function.group("body")
    failed = re.search(
        r'case "failed":\s*reason = (?P<value>"(?:\\.|[^"\\])*")',
        body,
        re.DOTALL,
    )
    if failed is None or "operatorBindingCannotClaim" not in body:
        raise AssertionError("audited source final-CAS claim branch drifted")
    reason = decode_go_quoted(failed.group("value"))
    values = [reason, *source_passed_claims[1:]]
    if len(values) != 4 or any(not value for value in values):
        raise AssertionError("audited source final-CAS claim vector drifted")
    return values


def extract_source_claim_function(source: str, function: str) -> list[str]:
    matched = re.search(
        rf"func {re.escape(function)}\(\) \[\]string \{{\s*"
        rf"return \[\]string\{{(?P<body>.*?)\n\s*\}}\s*\n\}}",
        source,
        re.DOTALL,
    )
    operator = re.search(
        r"operatorBindingCannotClaim\s*=\s*(?P<value>\"(?:\\.|[^\"\\])*\")",
        source,
    )
    if matched is None or operator is None:
        raise AssertionError("audited source Cannot Claim function locator drifted")
    body = matched.group("body")
    literals = re.findall(r'"(?:\\.|[^"\\])*"', body)
    if len(literals) != 4 or "operatorBindingCannotClaim" not in body:
        raise AssertionError("audited source Cannot Claim function shape drifted")
    values = [decode_go_quoted(value) for value in literals]
    values.append(decode_go_quoted(operator.group("value")))
    if len(values) != 5 or any(not value for value in values):
        raise AssertionError("audited source Cannot Claim function count drifted")
    return values


def extract_source_namespaces(source: str) -> tuple[str, str]:
    artifact = extract_namespace(source, "artifactMessage", "Lineage-Version")
    deploy = extract_namespace(source, "deployMergeMessage", "Version")
    if not artifact or not deploy or artifact == deploy:
        raise AssertionError("audited source lineage namespace shape drifted")
    return artifact, deploy


def extract_namespace(source: str, function: str, marker: str) -> str:
    matched = re.search(
        rf"func {function}\([^)]*\) string \{{(?P<body>.*?)\n\}}",
        source,
        re.DOTALL,
    )
    if matched is None:
        raise AssertionError("audited source lineage function locator drifted")
    literals = re.findall(r'"(?:\\.|[^"\\])*"', matched.group("body"))
    if len(literals) != 1:
        raise AssertionError("audited source lineage format shape drifted")
    template = decode_go_quoted(literals[0])
    namespace = re.search(rf"\n\n([^\n:]*){re.escape(marker)}:", template)
    if namespace is None:
        raise AssertionError("audited source lineage namespace marker drifted")
    return namespace.group(1)


def decode_go_quoted(value: str) -> str:
    try:
        decoded = json.loads(value)
    except json.JSONDecodeError as error:
        raise AssertionError("audited source quoted literal is unsupported") from error
    if not isinstance(decoded, str):
        raise AssertionError("audited source quoted literal is not a string")
    return decoded


def normalize_early_failure_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    expected_phase: str,
    expected_rust_error: str,
    expected_rust_target_error: str | None = None,
    source_runtime_claims: list[str] | None = None,
    neutral_runtime_claims: list[str] | None = None,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    if normalized.get("phase") != expected_phase:
        raise AssertionError("early failure phase drifted")
    normalize_runtime_claim_vector(
        normalized,
        rust_side=rust_side,
        source_runtime_claims=source_runtime_claims,
        neutral_runtime_claims=neutral_runtime_claims,
    )
    normalize_diagnostic_field(
        normalized,
        "error",
        rust_side=rust_side,
        expected_rust=expected_rust_error,
    )
    target = normalized.get("target_resolution")
    if expected_rust_target_error is not None:
        if not isinstance(target, dict):
            raise AssertionError("early target resolution shape drifted")
        normalize_diagnostic_field(
            target,
            "error",
            rust_side=rust_side,
            expected_rust=expected_rust_target_error,
        )
    if expected_phase == "source-branch-gate":
        gate = normalized.get("source_branch_gate")
        if not isinstance(gate, dict):
            raise AssertionError("failed source gate projection shape drifted")
        normalize_failed_source_gate_projection(gate, rust_side=rust_side)
    return normalize_paths(normalized, sandbox, binary)


def normalize_failed_source_gate_projection(
    gate: dict[str, object],
    *,
    rust_side: bool,
) -> None:
    if rust_side:
        if gate.pop("current_branch_matched", None) is not False:
            raise AssertionError("Rust failed source gate branch projection drifted")
        if gate.pop("head_identity_kind", None) != "unavailable":
            raise AssertionError("Rust failed source gate identity projection drifted")
        if any(field in gate for field in ("current_branch", "head", "origin_head", "main_ancestor")):
            raise AssertionError("Rust failed source gate exposed source zero-value fields")
    else:
        if "current_branch_matched" in gate or "head_identity_kind" in gate:
            raise AssertionError("source failed gate unexpectedly exposed Rust safe projection")
        for field in ("current_branch", "head", "origin_head"):
            if gate.pop(field, None) != "":
                raise AssertionError("source failed gate string zero-value shape drifted")
        if gate.pop("main_ancestor", None) is not False:
            raise AssertionError("source failed gate boolean zero-value shape drifted")


def normalize_early_failure_manifest(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    report_bytes: bytes,
    rust_side: bool,
    expected_rust_error: str,
    source_runtime_claims: list[str] | None = None,
    neutral_runtime_claims: list[str] | None = None,
) -> dict[str, object]:
    normalized = normalize_dry_manifest(
        value,
        sandbox=sandbox,
        report_bytes=report_bytes,
        rust_side=rust_side,
        source_runtime_claims=source_runtime_claims,
        neutral_runtime_claims=neutral_runtime_claims,
    )
    if not isinstance(normalized, dict):
        raise AssertionError("early failure manifest shape drifted")
    normalize_diagnostic_field(
        normalized,
        "error",
        rust_side=rust_side,
        expected_rust=expected_rust_error,
    )
    return normalized


def normalize_runtime_claim_vector(
    value: dict[str, object],
    *,
    rust_side: bool,
    source_runtime_claims: list[str] | None = None,
    neutral_runtime_claims: list[str] | None = None,
) -> None:
    claims = value.get("cannot_claim")
    source_expected = source_runtime_claims or [RUNTIME_REMOTE_CLAIM]
    neutral_expected = neutral_runtime_claims or [
        RUNTIME_REMOTE_CLAIM,
        RUNTIME_PATH_CLAIM,
    ]
    if rust_side:
        if claims != neutral_expected:
            raise AssertionError("Rust runtime Cannot Claim vector drifted")
    elif claims != source_expected:
        raise AssertionError("source runtime Cannot Claim vector drifted")
    value["cannot_claim"] = list(neutral_expected)


def normalize_claim_vector(
    value: object,
    *,
    rust_side: bool,
    source_claims: list[str],
    neutral_claims: list[str],
    fixed_index: int,
) -> list[str]:
    if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
        raise AssertionError("Cannot Claim vector shape drifted")
    if fixed_index < 0 or fixed_index >= len(source_claims):
        raise AssertionError("fixed-store claim slot is unavailable")
    if len(neutral_claims) < len(source_claims):
        raise AssertionError("neutral Cannot Claim prefix is incomplete")
    if neutral_claims[fixed_index] != NEUTRAL_FIXED_STORE_CLAIM:
        raise AssertionError("neutral fixed-store claim slot drifted")
    source_fixed = source_claims[fixed_index]
    if (
        not source_fixed
        or source_fixed == NEUTRAL_FIXED_STORE_CLAIM
        or source_claims.count(source_fixed) != 1
    ):
        raise AssertionError("source fixed-store claim slot shape drifted")
    expected = neutral_claims if rust_side else source_claims
    if value != expected:
        raise AssertionError("Cannot Claim bytes, order, or length drifted")
    return list(neutral_claims)


def normalize_diagnostic_field(
    value: dict[str, object],
    field: str,
    *,
    rust_side: bool,
    expected_rust: str,
) -> None:
    diagnostic = value.get(field)
    if rust_side:
        if diagnostic != expected_rust or SYNTHETIC_CREDENTIAL_SENTINEL in diagnostic:
            raise AssertionError("Rust safe diagnostic projection drifted")
    elif not isinstance(diagnostic, str) or not diagnostic:
        raise AssertionError("source diagnostic shape drifted")
    value[field] = "<approved-diagnostic-sanitization>"


def normalize_sync_failure_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    merged_stdout: bool,
) -> dict[str, object]:
    normalized = normalize_execution_failure_base(
        value,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        source_claims=source_initial_claims,
        neutral_claims=NEUTRAL_SYNC_FAILURE_CLAIMS,
        expected_statuses=["failed", "skipped", "skipped", "skipped", "skipped"],
        expected_summaries=SYNC_FAILURE_SUMMARIES,
        expected_stop_reason=SYNC_FAILURE_STOP_REASON,
        merged_stdout=merged_stdout,
    )
    steps = normalized.get("steps")
    if not isinstance(steps, list):
        raise AssertionError("sync failure steps shape drifted")
    evidence = steps[0].get("evidence")
    if not isinstance(evidence, dict):
        raise AssertionError("sync failure evidence shape drifted")
    normalize_sync_failure_evidence(evidence, rust_side=rust_side)
    return normalize_paths(normalized, sandbox, binary)


def normalize_artifact_runtime_rejection_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    merged_stdout: bool,
) -> dict[str, object]:
    normalized = normalize_execution_failure_base(
        value,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        source_claims=source_initial_claims,
        neutral_claims=NEUTRAL_ARTIFACT_RUNTIME_REJECTION_CLAIMS,
        expected_statuses=["passed", "failed", "skipped", "skipped", "skipped"],
        expected_summaries=ARTIFACT_RUNTIME_REJECTION_SUMMARIES,
        expected_stop_reason=ARTIFACT_RUNTIME_REJECTION_STOP_REASON,
        merged_stdout=merged_stdout,
    )
    steps = normalized.get("steps")
    if not isinstance(steps, list):
        raise AssertionError("artifact runtime rejection steps shape drifted")
    sync = steps[0].get("evidence")
    if not isinstance(sync, dict):
        raise AssertionError("artifact runtime rejection sync evidence drifted")
    if rust_side:
        if "pull_output" in sync or "source_fetch_output" in sync:
            raise AssertionError("Rust artifact rejection exposed sync child output")
        if (
            sync.get("pull_status") != "succeeded"
            or sync.get("remote_head_status") != "resolved"
            or sync.get("source_fetch_status") != "succeeded"
        ):
            raise AssertionError("Rust artifact rejection sync projection drifted")
    else:
        for field in ("pull_output", "source_fetch_output"):
            raw = sync.pop(field, None)
            if not isinstance(raw, str):
                raise AssertionError("source artifact rejection sync output shape drifted")
        sync.update(
            {
                "pull_status": "succeeded",
                "remote_head_status": "resolved",
                "source_fetch_status": "succeeded",
            }
        )

    safe_artifact_evidence = {
        "failure_phase": "runtime-report-load",
        "process_category": "validation",
    }
    artifact = steps[1]
    if rust_side:
        if artifact.get("evidence") != safe_artifact_evidence:
            raise AssertionError("Rust artifact rejection safe evidence drifted")
    else:
        if "evidence" in artifact:
            raise AssertionError("source artifact rejection evidence shape drifted")
        artifact["evidence"] = dict(safe_artifact_evidence)
    return normalize_paths(normalized, sandbox, binary)


def normalize_post_theme_check_failure_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    source_post_claims: list[str],
    merged_stdout: bool,
    neutral_post_claims: list[str] = NEUTRAL_POST_THEME_CHECK_FAILURE_CLAIMS,
    deploy_delta_path_count: int = 1,
    fixed_claim_index: int = 3,
    expected_failure_phase: str = "text-process",
    expected_evidence: dict[str, object] | None = None,
    expected_summaries: list[str] | None = None,
    expected_stop_reason: str = POST_THEME_CHECK_STOP_REASON,
    source_empty_theme_check_evidence: bool = False,
) -> dict[str, object]:
    if expected_summaries is None:
        expected_summaries = POST_THEME_CHECK_FAILURE_SUMMARIES
    normalized = normalize_execution_failure_base(
        value,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        source_claims=source_post_claims,
        neutral_claims=neutral_post_claims,
        expected_statuses=[
            "passed",
            "passed",
            "passed",
            "passed",
            "passed",
            "failed",
        ],
        expected_summaries=expected_summaries,
        expected_stop_reason=expected_stop_reason,
        merged_stdout=merged_stdout,
        expected_step_ids=[
            "deploy-branch-sync",
            "artifact",
            "artifact-lineage-merge",
            "push",
            "readback",
            "theme-check",
        ],
        plan_step_summaries=POST_THEME_CHECK_STEP_SUMMARIES,
        fixed_claim_index=fixed_claim_index,
    )
    normalize_target_urls(normalized.get("readback"), rust_side=rust_side)
    steps = normalized.get("steps")
    if not isinstance(steps, list):
        raise AssertionError("post Theme Check failure steps shape drifted")
    normalize_success_prefix_evidence(steps, rust_side=rust_side)

    push = steps[3].get("evidence")
    if not isinstance(push, dict):
        raise AssertionError("post Theme Check failure push evidence drifted")
    if rust_side:
        if "output" in push:
            raise AssertionError("Rust post Theme Check failure exposed push output")
        if (
            push.get("deploy_delta_path_count") != deploy_delta_path_count
            or push.get("deploy_delta_paths_withheld") is not False
        ):
            raise AssertionError("Rust post Theme Check push projection drifted")
    else:
        raw = push.pop("output", None)
        if not isinstance(raw, str):
            raise AssertionError("source post Theme Check push output shape drifted")
        push["deploy_delta_path_count"] = deploy_delta_path_count
        push["deploy_delta_paths_withheld"] = False

    safe_theme_check_evidence = (
        {
            "exit_status": 23,
            "failure_phase": expected_failure_phase,
            "process_category": "nonzero",
        }
        if expected_evidence is None
        else dict(expected_evidence)
    )
    theme_check = steps[5]
    if source_empty_theme_check_evidence:
        if "evidence" in theme_check:
            raise AssertionError(
                "source-generic post Theme Check failure exposed structured evidence"
            )
    elif rust_side:
        if theme_check.get("evidence") != safe_theme_check_evidence:
            raise AssertionError("Rust post Theme Check failure evidence drifted")
    else:
        if "evidence" in theme_check:
            raise AssertionError("source post Theme Check failure evidence shape drifted")
        theme_check["evidence"] = dict(safe_theme_check_evidence)
    return normalize_paths(normalized, sandbox, binary)


def normalize_pre_theme_check_failure_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    merged_stdout: bool,
    neutral_claims: list[str] = NEUTRAL_PRE_THEME_CHECK_FAILURE_CLAIMS,
    expected_failure_phase: str = "text-process",
    expected_evidence: dict[str, object] | None = None,
    expected_summaries: list[str] | None = None,
    expected_stop_reason: str = POST_THEME_CHECK_STOP_REASON,
) -> dict[str, object]:
    if expected_summaries is None:
        expected_summaries = PRE_THEME_CHECK_FAILURE_SUMMARIES
    normalized = normalize_execution_failure_base(
        value,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        source_claims=source_initial_claims,
        neutral_claims=neutral_claims,
        expected_statuses=[
            "passed",
            "passed",
            "passed",
            "failed",
            "skipped",
            "skipped",
        ],
        expected_summaries=expected_summaries,
        expected_stop_reason=expected_stop_reason,
        merged_stdout=merged_stdout,
        expected_step_ids=[
            "deploy-branch-sync",
            "artifact",
            "artifact-lineage-merge",
            "theme-check",
            "push",
            "readback",
        ],
        plan_step_summaries=LIVE_STEP_SUMMARIES,
    )
    steps = normalized.get("steps")
    if not isinstance(steps, list):
        raise AssertionError("pre Theme Check failure steps shape drifted")
    normalize_success_prefix_evidence(steps, rust_side=rust_side)

    safe_theme_check_evidence = (
        {
            "exit_status": 23,
            "failure_phase": expected_failure_phase,
            "process_category": "nonzero",
        }
        if expected_evidence is None
        else dict(expected_evidence)
    )
    theme_check = steps[3]
    if rust_side:
        if theme_check.get("evidence") != safe_theme_check_evidence:
            raise AssertionError("Rust pre Theme Check failure evidence drifted")
    else:
        if "evidence" in theme_check:
            raise AssertionError("source pre Theme Check failure evidence shape drifted")
        theme_check["evidence"] = dict(safe_theme_check_evidence)
    return normalize_paths(normalized, sandbox, binary)


def normalize_final_cas_failure_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    source_final_cas_claims: list[str],
    merged_stdout: bool,
    remote_unavailable: bool = False,
    deploy_delta_path_count: int = 1,
) -> dict[str, object]:
    normalized = normalize_execution_failure_base(
        value,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        source_claims=source_final_cas_claims,
        neutral_claims=NEUTRAL_FINAL_CAS_INCOMPLETE_CLAIMS,
        expected_statuses=["passed", "passed", "passed", "passed", "failed"],
        expected_summaries=FINAL_CAS_FAILURE_SUMMARIES,
        expected_stop_reason=(
            FINAL_CAS_UNAVAILABLE_STOP_REASON
            if remote_unavailable
            else FINAL_CAS_STOP_REASON
        ),
        merged_stdout=merged_stdout,
        fixed_claim_index=2,
    )
    steps = normalized.get("steps")
    if not isinstance(steps, list):
        raise AssertionError("final remote CAS failure steps shape drifted")
    normalize_success_prefix_evidence(steps, rust_side=rust_side)

    push = steps[3].get("evidence")
    readback = steps[4].get("evidence")
    if not isinstance(push, dict) or not isinstance(readback, dict):
        raise AssertionError("final remote CAS failure evidence shape drifted")
    if rust_side:
        if "output" in push:
            raise AssertionError("Rust final-CAS prefix exposed push output")
        if (
            push.get("deploy_delta_path_count") != deploy_delta_path_count
            or push.get("deploy_delta_paths_withheld") is not False
        ):
            raise AssertionError("Rust final-CAS push projection drifted")
    else:
        raw = push.pop("output", None)
        if not isinstance(raw, str):
            raise AssertionError("source final-CAS push output shape drifted")
        push["deploy_delta_path_count"] = deploy_delta_path_count
        push["deploy_delta_paths_withheld"] = False

    safe_failure: dict[str, object] = {
        "failure_phase": "final-remote-cas",
        "process_category": "nonzero" if remote_unavailable else "validation",
    }
    if remote_unavailable:
        safe_failure["exit_status"] = 29
    if rust_side:
        if "final_remote_cas_error" in readback:
            raise AssertionError("Rust final-CAS failure exposed child diagnostics")
        if any(readback.get(key) != expected for key, expected in safe_failure.items()):
            raise AssertionError("Rust final-CAS safe failure projection drifted")
    else:
        if any(key in readback for key in safe_failure):
            raise AssertionError("source final-CAS unexpectedly exposed Rust projection")
        raw = readback.pop("final_remote_cas_error", None)
        if remote_unavailable:
            if not isinstance(raw, str) or not raw:
                raise AssertionError("source final-CAS child diagnostic shape drifted")
        elif raw is not None:
            raise AssertionError("source final-CAS mismatch exposed child diagnostic")
        readback.update(safe_failure)
    expected_remote_sha = "" if remote_unavailable else "f" * 40
    if (
        readback.get("readback_attempts") != 1
        or readback.get("readback_poll_interval") != "5s"
        or readback.get("readback_poll_timeout") != "2m0s"
        or readback.get("final_remote_sha") != expected_remote_sha
        or readback.get("final_remote_cas_status") != "failed"
        or "artifact_commit" in readback
    ):
        raise AssertionError("final remote CAS evidence facts drifted")

    target_readback = normalized.get("readback")
    normalize_target_urls(target_readback, rust_side=rust_side)
    if not isinstance(target_readback, dict) or target_readback.get("status") != "passed":
        raise AssertionError("final remote CAS lost passed readback fact")
    return normalize_paths(normalized, sandbox, binary)


def normalize_push_failure_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    source_push_claims: list[str],
    merged_stdout: bool,
    remote_unavailable: bool,
) -> dict[str, object]:
    normalized = normalize_execution_failure_base(
        value,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        source_claims=source_push_claims,
        neutral_claims=NEUTRAL_PUSH_INCOMPLETE_CLAIMS,
        expected_statuses=["passed", "passed", "passed", "failed", "skipped"],
        expected_summaries=PUSH_FAILURE_SUMMARIES,
        expected_stop_reason=PUSH_FAILURE_STOP_REASON,
        merged_stdout=merged_stdout,
    )
    steps = normalized.get("steps")
    if not isinstance(steps, list):
        raise AssertionError("push failure steps shape drifted")
    normalize_success_prefix_evidence(steps, rust_side=rust_side)
    evidence = steps[3].get("evidence")
    if not isinstance(evidence, dict):
        raise AssertionError("push failure evidence shape drifted")
    normalize_push_failure_evidence(
        evidence,
        rust_side=rust_side,
        remote_unavailable=remote_unavailable,
    )
    return normalize_paths(normalized, sandbox, binary)


def normalize_post_push_binding_failure_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    source_push_claims: list[str],
    merged_stdout: bool,
    expected_process_category: str = "nonzero",
    expected_exit_status: int | None = 29,
) -> dict[str, object]:
    normalized = normalize_execution_failure_base(
        value,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        source_claims=source_push_claims,
        neutral_claims=NEUTRAL_PUSH_INCOMPLETE_CLAIMS,
        expected_statuses=["passed", "passed", "passed", "failed", "skipped"],
        expected_summaries=POST_PUSH_BINDING_FAILURE_SUMMARIES,
        expected_stop_reason=PUSH_FAILURE_STOP_REASON,
        merged_stdout=merged_stdout,
    )
    steps = normalized.get("steps")
    if not isinstance(steps, list):
        raise AssertionError("post-push binding failure steps shape drifted")
    normalize_success_prefix_evidence(steps, rust_side=rust_side)
    evidence = steps[3].get("evidence")
    if not isinstance(evidence, dict):
        raise AssertionError("post-push binding failure evidence shape drifted")
    normalize_post_push_binding_failure_evidence(
        evidence,
        rust_side=rust_side,
        expected_process_category=expected_process_category,
        expected_exit_status=expected_exit_status,
    )
    return normalize_paths(normalized, sandbox, binary)


def normalize_execution_failure_base(
    value: dict[str, object],
    *,
    rust_side: bool,
    source_initial_claims: list[str],
    source_claims: list[str],
    neutral_claims: list[str],
    expected_statuses: list[str],
    expected_summaries: list[str],
    expected_stop_reason: str,
    merged_stdout: bool,
    expected_step_ids: list[str] | None = None,
    plan_step_summaries: list[str] = STEP_SUMMARIES,
    fixed_claim_index: int = 3,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    normalize_trace_action(
        normalized,
        rust_side=rust_side,
        merged_stdout=merged_stdout,
    )
    plan = normalized.get("plan")
    if not isinstance(plan, dict):
        raise AssertionError("failure execution Plan shape drifted")
    normalize_plan_payload(
        plan,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        step_summaries=plan_step_summaries,
    )
    connected_origin = plan.pop("connected_origin", None)
    if rust_side:
        if connected_origin is not None:
            raise AssertionError("Rust failure Plan exposed connected origin bytes")
    elif connected_origin != SYNTHETIC_ORIGIN:
        raise AssertionError("source failure connected origin observation drifted")
    normalize_target_urls(plan.get("target"), rust_side=rust_side)

    if rust_side:
        if normalized.get("stage") != "Shopify Theme Composer deploy execution":
            raise AssertionError("Rust failure execution stage drifted")
    else:
        normalized["stage"] = "Shopify Theme Composer deploy execution"

    normalized["cannot_claim"] = normalize_claim_vector(
        normalized.get("cannot_claim"),
        rust_side=rust_side,
        source_claims=source_claims,
        neutral_claims=neutral_claims,
        fixed_index=fixed_claim_index,
    )

    steps = normalized.get("steps")
    expected_ids = expected_step_ids or [
        "deploy-branch-sync",
        "artifact",
        "artifact-lineage-merge",
        "push",
        "readback",
    ]
    if not isinstance(steps, list) or [step.get("id") for step in steps] != expected_ids:
        raise AssertionError("failure ordered step shape drifted")
    if [step.get("status") for step in steps] != expected_statuses:
        raise AssertionError("failure ordered step status drifted")
    summaries = [step.get("summary") for step in steps]
    if rust_side:
        if summaries != expected_summaries:
            raise AssertionError("Rust failure step summaries drifted")
    elif not all(isinstance(summary, str) and summary for summary in summaries):
        raise AssertionError("source failure step summary shape drifted")
    for step, summary in zip(steps, expected_summaries):
        step["summary"] = summary

    normalize_diagnostic_field(
        normalized,
        "stop_reason",
        rust_side=rust_side,
        expected_rust=expected_stop_reason,
    )
    return normalized


def normalize_trace_action(
    value: dict[str, object],
    *,
    rust_side: bool,
    merged_stdout: bool,
) -> None:
    evidence_finalize = value.pop("evidence_finalize", None)
    if rust_side:
        if evidence_finalize is not None:
            raise AssertionError("Rust failure output exposed a retired evidence finalizer")
    elif merged_stdout:
        if evidence_finalize_shape(evidence_finalize) != {
            "command": ["string"] * 11,
            "eligible": "boolean",
            "requires_explicit_action": "boolean",
        }:
            raise AssertionError("source failure evidence finalizer shape drifted")
    elif evidence_finalize is not None:
        raise AssertionError("source failure report unexpectedly included trace action")


def normalize_target_urls(value: object, *, rust_side: bool) -> None:
    if not isinstance(value, dict):
        raise AssertionError("execution target URL shape drifted")
    neutral_preview = "https://example.myshopify.com?preview_theme_id=42"
    neutral_editor = "https://example.myshopify.com/admin/themes/42/editor"
    source_preview = "https://example.myshopify.com.myshopify.com?preview_theme_id=42"
    source_editor = (
        "https://example.myshopify.com.myshopify.com/admin/themes/42/editor"
    )
    if rust_side:
        if (
            value.get("preview_url") != neutral_preview
            or value.get("editor_url") != neutral_editor
        ):
            raise AssertionError("Rust full-domain Shopify URL adapter drifted")
    else:
        if (
            value.get("preview_url") != source_preview
            or value.get("editor_url") != source_editor
        ):
            raise AssertionError("source Shopify URL construction drifted")
        value["preview_url"] = neutral_preview
        value["editor_url"] = neutral_editor


def normalize_sync_failure_evidence(
    evidence: dict[str, object],
    *,
    rust_side: bool,
) -> None:
    safe_fields: dict[str, object] = {
        "conflict_paths_withheld": False,
        "exit_status": 23,
        "failure_phase": "pull",
        "process_category": "nonzero",
        "pull_status": "failed",
        "remote_head_status": "resolved",
    }
    if rust_side:
        if "pull_output" in evidence:
            raise AssertionError("Rust sync failure exposed child output")
        if any(evidence.get(key) != expected for key, expected in safe_fields.items()):
            raise AssertionError("Rust sync failure safe projection drifted")
    else:
        raw = evidence.pop("pull_output", None)
        if not isinstance(raw, str) or not raw:
            raise AssertionError("source sync failure output shape drifted")
        evidence.update(safe_fields)


def normalize_success_prefix_evidence(
    steps: list[dict[str, object]],
    *,
    rust_side: bool,
) -> None:
    sync = steps[0].get("evidence")
    lineage = steps[2].get("evidence")
    if not isinstance(sync, dict) or not isinstance(lineage, dict):
        raise AssertionError("successful failure-prefix evidence shape drifted")
    if rust_side:
        if "pull_output" in sync or "source_fetch_output" in sync:
            raise AssertionError("Rust successful sync prefix exposed child output")
        if (
            sync.get("pull_status") != "succeeded"
            or sync.get("remote_head_status") != "resolved"
            or sync.get("source_fetch_status") != "succeeded"
            or lineage.get("readback_paths_withheld") is not False
        ):
            raise AssertionError("Rust successful failure-prefix projection drifted")
    else:
        for field in ("pull_output", "source_fetch_output"):
            raw = sync.pop(field, None)
            if not isinstance(raw, str):
                raise AssertionError("source successful sync output shape drifted")
        sync.update(
            {
                "pull_status": "succeeded",
                "remote_head_status": "resolved",
                "source_fetch_status": "succeeded",
            }
        )
        lineage["readback_paths_withheld"] = False


def normalize_push_failure_evidence(
    evidence: dict[str, object],
    *,
    rust_side: bool,
    remote_unavailable: bool,
) -> None:
    safe_fields: dict[str, object] = {
        "deploy_delta_path_count": 1,
        "deploy_delta_paths_withheld": False,
        "exit_status": 23,
        "failure_phase": "push-command",
        "post_push_verification_stage": "push-command-outcome",
        "process_category": "nonzero",
    }
    raw_fields = ["output", "push_command_error"]
    if remote_unavailable:
        raw_fields.append("remote_binding_error")
    if rust_side:
        if any(field in evidence for field in raw_fields):
            raise AssertionError("Rust push failure exposed child diagnostics")
        if any(evidence.get(key) != expected for key, expected in safe_fields.items()):
            raise AssertionError("Rust push failure safe projection drifted")
    else:
        for field in raw_fields:
            raw = evidence.pop(field, None)
            if not isinstance(raw, str) or not raw:
                raise AssertionError("source push failure diagnostic shape drifted")
        if not remote_unavailable and "remote_binding_error" in evidence:
            raise AssertionError("source mismatch unexpectedly included readback error")
        evidence.update(safe_fields)


def normalize_post_push_binding_failure_evidence(
    evidence: dict[str, object],
    *,
    rust_side: bool,
    expected_process_category: str,
    expected_exit_status: int | None,
) -> None:
    safe_fields: dict[str, object] = {
        "deploy_delta_path_count": 1,
        "deploy_delta_paths_withheld": False,
        "failure_phase": "post-push-remote-binding",
        "post_push_verification_stage": "remote-binding",
        "process_category": expected_process_category,
    }
    if expected_exit_status is not None:
        safe_fields["exit_status"] = expected_exit_status
    if "remote_sha" in evidence:
        raise AssertionError("unavailable post-push lookup exposed remote SHA")
    if rust_side:
        if "output" in evidence or "post_push_verification_error" in evidence:
            raise AssertionError("Rust post-push lookup failure exposed child diagnostics")
        if any(evidence.get(key) != expected for key, expected in safe_fields.items()):
            raise AssertionError("Rust post-push lookup safe projection drifted")
    else:
        for field in ("output", "post_push_verification_error"):
            raw = evidence.pop(field, None)
            if not isinstance(raw, str) or not raw:
                raise AssertionError("source post-push lookup diagnostic shape drifted")
        evidence.update(safe_fields)


def normalize_execution_failure_manifest(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    report_bytes: bytes,
    rust_side: bool,
    source_claims: list[str],
    neutral_claims: list[str],
    expected_rust_error: str,
    fixed_claim_index: int = 3,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    normalize_manifest_timestamps(normalized)
    normalized["cannot_claim"] = normalize_claim_vector(
        normalized.get("cannot_claim"),
        rust_side=rust_side,
        source_claims=source_claims,
        neutral_claims=neutral_claims,
        fixed_index=fixed_claim_index,
    )
    normalize_registered_report(normalized, report_bytes)
    normalize_diagnostic_field(
        normalized,
        "error",
        rust_side=rust_side,
        expected_rust=expected_rust_error,
    )
    return normalize_paths(normalized, sandbox, None)


def normalize_dry_plan(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    merged_stdout: bool,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    evidence_finalize = normalized.pop("evidence_finalize", None)
    if rust_side:
        if evidence_finalize is not None:
            raise AssertionError("Rust dry output exposed a retired evidence finalizer")
    elif merged_stdout:
        if evidence_finalize_shape(evidence_finalize) != {
            "command": ["string"] * 11,
            "eligible": "boolean",
            "requires_explicit_action": "boolean",
        }:
            raise AssertionError("source evidence finalizer shape drifted")
    elif evidence_finalize is not None:
        raise AssertionError("source persisted report unexpectedly included trace action")

    normalized["cannot_claim"] = normalize_claim_vector(
        normalized.get("cannot_claim"),
        rust_side=rust_side,
        source_claims=source_initial_claims,
        neutral_claims=NEUTRAL_INITIAL_CLAIMS,
        fixed_index=3,
    )

    requested_target = normalized.get("requested_target")
    if not isinstance(requested_target, dict):
        raise AssertionError("dry requested target shape drifted")
    if rust_side:
        if requested_target.get("expected_name") != (
            "Shopify Theme Composer Development - Alpha Store"
        ):
            raise AssertionError("Rust neutral expected theme name drifted")
    else:
        requested_target["expected_name"] = (
            "Shopify Theme Composer Development - Alpha Store"
        )

    steps = normalized.get("steps")
    if not isinstance(steps, list) or len(steps) != len(STEP_SUMMARIES):
        raise AssertionError("dry ordered step shape drifted")
    if rust_side:
        if [step.get("summary") for step in steps] != STEP_SUMMARIES:
            raise AssertionError("Rust neutral deploy summaries drifted")
    else:
        for step, summary in zip(steps, STEP_SUMMARIES):
            step["summary"] = summary

    gate = normalized.get("source_branch_gate")
    if not isinstance(gate, dict):
        raise AssertionError("dry source gate shape drifted")
    if rust_side:
        if gate.pop("current_branch_matched", None) is not True:
            raise AssertionError("Rust source gate branch projection drifted")
        if gate.pop("head_identity_kind", None) != "canonical-pair":
            raise AssertionError("Rust source gate identity projection drifted")
    else:
        if "main_ancestor" not in gate or gate.pop("main_ancestor") is not False:
            raise AssertionError("source dev gate optional main ancestor shape drifted")

    return normalize_paths(normalized, sandbox, binary)


def normalize_full_report(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    binary: Path,
    rust_side: bool,
    source_initial_claims: list[str],
    source_passed_claims: list[str],
    merged_stdout: bool,
    live_pre: bool = False,
    neutral_passed_claims: list[str] | None = None,
    fixed_claim_index: int | None = None,
    deploy_delta_path_count: int = 1,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    evidence_finalize = normalized.pop("evidence_finalize", None)
    if rust_side:
        if evidence_finalize is not None:
            raise AssertionError("Rust execution output exposed a retired evidence finalizer")
    elif merged_stdout:
        if evidence_finalize_shape(evidence_finalize) != {
            "command": ["string"] * 11,
            "eligible": "boolean",
            "requires_explicit_action": "boolean",
        }:
            raise AssertionError("source execution evidence finalizer shape drifted")
    elif evidence_finalize is not None:
        raise AssertionError("source execution report unexpectedly included trace action")

    plan = normalized.get("plan")
    if not isinstance(plan, dict):
        raise AssertionError("execution report Plan shape drifted")
    normalize_plan_payload(
        plan,
        rust_side=rust_side,
        source_initial_claims=source_initial_claims,
        step_summaries=LIVE_STEP_SUMMARIES if live_pre else STEP_SUMMARIES,
    )

    connected_origin = plan.pop("connected_origin", None)
    if rust_side:
        if connected_origin is not None:
            raise AssertionError("Rust execution Plan exposed connected origin bytes")
    elif connected_origin != SYNTHETIC_ORIGIN:
        raise AssertionError("source execution connected origin observation drifted")

    neutral_preview = "https://example.myshopify.com?preview_theme_id=42"
    neutral_editor = "https://example.myshopify.com/admin/themes/42/editor"
    source_preview = "https://example.myshopify.com.myshopify.com?preview_theme_id=42"
    source_editor = (
        "https://example.myshopify.com.myshopify.com/admin/themes/42/editor"
    )
    for target in (plan.get("target"), normalized.get("readback")):
        if not isinstance(target, dict):
            raise AssertionError("execution target/readback URL shape drifted")
        if rust_side:
            if (
                target.get("preview_url") != neutral_preview
                or target.get("editor_url") != neutral_editor
            ):
                raise AssertionError("Rust full-domain Shopify URL adapter drifted")
        else:
            if (
                target.get("preview_url") != source_preview
                or target.get("editor_url") != source_editor
            ):
                raise AssertionError("source Shopify URL construction drifted")
            target["preview_url"] = neutral_preview
            target["editor_url"] = neutral_editor

    if rust_side:
        if normalized.get("stage") != "Shopify Theme Composer deploy execution":
            raise AssertionError("Rust neutral execution stage drifted")
    else:
        normalized["stage"] = "Shopify Theme Composer deploy execution"

    expected_neutral_claims = neutral_passed_claims or (
        NEUTRAL_LIVE_PASSED_CLAIMS if live_pre else NEUTRAL_PASSED_CLAIMS
    )
    expected_fixed_index = (
        fixed_claim_index
        if fixed_claim_index is not None
        else (1 if live_pre else 2)
    )
    normalized["cannot_claim"] = normalize_claim_vector(
        normalized.get("cannot_claim"),
        rust_side=rust_side,
        source_claims=source_passed_claims,
        neutral_claims=expected_neutral_claims,
        fixed_index=expected_fixed_index,
    )

    steps = normalized.get("steps")
    expected_ids = (
        [
            "deploy-branch-sync",
            "artifact",
            "artifact-lineage-merge",
            "theme-check",
            "push",
            "readback",
        ]
        if live_pre
        else [
            "deploy-branch-sync",
            "artifact",
            "artifact-lineage-merge",
            "push",
            "readback",
        ]
    )
    if not isinstance(steps, list) or [step.get("id") for step in steps] != expected_ids:
        raise AssertionError("execution ordered step shape drifted")
    expected_summaries = LIVE_EXECUTION_SUMMARIES if live_pre else EXECUTION_SUMMARIES
    if rust_side:
        if [step.get("summary") for step in steps] != expected_summaries:
            raise AssertionError("Rust neutral execution summaries drifted")
    else:
        for step, summary in zip(steps, expected_summaries):
            step["summary"] = summary

    sync = steps[0].get("evidence")
    lineage = steps[2].get("evidence")
    push = steps[4 if live_pre else 3].get("evidence")
    if not all(isinstance(item, dict) for item in (sync, lineage, push)):
        raise AssertionError("execution evidence object shape drifted")
    if rust_side:
        if "pull_output" in sync or "source_fetch_output" in sync:
            raise AssertionError("Rust sync evidence exposed child output")
        if (
            sync.get("pull_status") != "succeeded"
            or sync.get("remote_head_status") != "resolved"
            or sync.get("source_fetch_status") != "succeeded"
        ):
            raise AssertionError("Rust sync safe status projection drifted")
        if lineage.get("readback_paths_withheld") is not False:
            raise AssertionError("Rust lineage safe path projection drifted")
        if "output" in push:
            raise AssertionError("Rust push evidence exposed child output")
        if (
            push.get("deploy_delta_path_count") != deploy_delta_path_count
            or push.get("deploy_delta_paths_withheld") is not False
        ):
            raise AssertionError("Rust push safe delta projection drifted")
    else:
        for field in ("pull_output", "source_fetch_output"):
            if field not in sync:
                raise AssertionError("source sync child-output field shape drifted")
            sync.pop(field)
        sync.update(
            {
                "pull_status": "succeeded",
                "remote_head_status": "resolved",
                "source_fetch_status": "succeeded",
            }
        )
        lineage["readback_paths_withheld"] = False
        if "output" not in push:
            raise AssertionError("source push child-output field shape drifted")
        push.pop("output")
        push["deploy_delta_path_count"] = deploy_delta_path_count
        push["deploy_delta_paths_withheld"] = False

    if live_pre:
        theme_check = steps[3].get("evidence")
        if not isinstance(theme_check, dict):
            raise AssertionError("Live Theme Check evidence shape drifted")
        normalize_theme_check_success_evidence(theme_check, rust_side=rust_side)

    return normalize_paths(normalized, sandbox, binary)


def normalize_theme_check_success_evidence(
    evidence: dict[str, object],
    *,
    rust_side: bool,
) -> None:
    digest_fields = ["candidate_text_sha256", "candidate_json_sha256"]
    status_fields = ["candidate_text_status", "candidate_json_status"]
    if evidence.get("policy") == "frozen-deploy-changed-file-ratchet-v1":
        digest_fields.extend(["baseline_text_sha256", "baseline_json_sha256"])
        status_fields.extend(["baseline_text_status", "baseline_json_status"])
    if rust_side:
        if any(field in evidence for field in digest_fields):
            raise AssertionError("Rust Theme Check evidence exposed raw-output digest")
        if any(evidence.get(field) != "parsed" for field in status_fields):
            raise AssertionError("Rust Theme Check safe parser status drifted")
    else:
        if any(field in evidence for field in status_fields):
            raise AssertionError("source Theme Check unexpectedly exposed safe status projection")
        for field in digest_fields:
            digest = evidence.pop(field, None)
            if not isinstance(digest, str) or re.fullmatch(r"[0-9a-f]{64}", digest) is None:
                raise AssertionError("source Theme Check raw-output digest shape drifted")
            evidence[field.replace("_sha256", "_status")] = "parsed"

    identity = evidence.get("shopify_cli_identity")
    if not isinstance(identity, dict):
        raise AssertionError("Theme Check CLI identity evidence shape drifted")
    if rust_side:
        if identity.get("version_identity") != "matched" or "version" in identity:
            raise AssertionError("Rust Theme Check safe CLI identity drifted")
    else:
        version = identity.pop("version", None)
        if not isinstance(version, str) or not version or "version_identity" in identity:
            raise AssertionError("source Theme Check CLI version shape drifted")
        identity["version_identity"] = "matched"


def normalize_plan_payload(
    plan: dict[str, object],
    *,
    rust_side: bool,
    source_initial_claims: list[str],
    step_summaries: list[str] = STEP_SUMMARIES,
) -> None:
    plan["cannot_claim"] = normalize_claim_vector(
        plan.get("cannot_claim"),
        rust_side=rust_side,
        source_claims=source_initial_claims,
        neutral_claims=NEUTRAL_INITIAL_CLAIMS,
        fixed_index=3,
    )

    steps = plan.get("steps")
    if not isinstance(steps, list) or len(steps) != len(step_summaries):
        raise AssertionError("nested Plan ordered step shape drifted")
    if rust_side:
        if [step.get("summary") for step in steps] != step_summaries:
            raise AssertionError("Rust nested Plan summaries drifted")
    else:
        for step, summary in zip(steps, step_summaries):
            step["summary"] = summary

    gate = plan.get("source_branch_gate")
    if not isinstance(gate, dict):
        raise AssertionError("nested Plan source gate shape drifted")
    if rust_side:
        if gate.pop("current_branch_matched", None) is not True:
            raise AssertionError("Rust nested Plan branch projection drifted")
        if gate.pop("head_identity_kind", None) != "canonical-pair":
            raise AssertionError("Rust nested Plan identity projection drifted")
    else:
        if "main_ancestor" not in gate or gate.pop("main_ancestor") is not False:
            raise AssertionError("source nested Plan main ancestor shape drifted")


def evidence_finalize_shape(value: object) -> object:
    if isinstance(value, dict):
        return {key: evidence_finalize_shape(item) for key, item in value.items()}
    if isinstance(value, list):
        return [evidence_finalize_shape(item) for item in value]
    if isinstance(value, str):
        return "string"
    if isinstance(value, bool):
        return "boolean"
    return type(value).__name__


def normalize_dry_manifest(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    report_bytes: bytes,
    rust_side: bool,
    source_runtime_claims: list[str] | None = None,
    neutral_runtime_claims: list[str] | None = None,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    for field in ("created_at", "completed_at"):
        timestamp = normalized.get(field)
        if not isinstance(timestamp, str):
            raise AssertionError("runtime timestamp shape drifted")
        if re.fullmatch(
            r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z",
            timestamp,
        ) is None:
            raise AssertionError("runtime timestamp grammar drifted")
        normalized[field] = "<runtime-timestamp>"

    claims = normalized.get("cannot_claim")
    source_expected = source_runtime_claims or [RUNTIME_REMOTE_CLAIM]
    expected = neutral_runtime_claims or [
        RUNTIME_REMOTE_CLAIM,
        NEUTRAL_INITIAL_CLAIMS[-1],
    ]
    if rust_side:
        if claims != expected:
            raise AssertionError("Rust dry runtime Cannot Claim vector drifted")
    else:
        if claims != source_expected:
            raise AssertionError("source dry runtime Cannot Claim vector drifted")
        normalized["cannot_claim"] = list(expected)

    artifacts = normalized.get("artifacts")
    if not isinstance(artifacts, list) or len(artifacts) != 1:
        raise AssertionError("dry runtime artifact registry shape drifted")
    artifact = artifacts[0]
    if not isinstance(artifact, dict):
        raise AssertionError("dry runtime artifact entry shape drifted")
    if artifact.get("size_bytes") != len(report_bytes):
        raise AssertionError("dry runtime report size registration drifted")
    if artifact.get("sha256") != hashlib.sha256(report_bytes).hexdigest():
        raise AssertionError("dry runtime report hash registration drifted")
    artifact["size_bytes"] = "<approved-normalized-report-size>"
    artifact["sha256"] = "<approved-normalized-report-sha256>"
    return normalize_paths(normalized, sandbox, None)


def normalize_execution_manifest(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    report_bytes: bytes,
    rust_side: bool,
    source_passed_claims: list[str],
    neutral_passed_claims: list[str] = NEUTRAL_PASSED_CLAIMS,
    fixed_claim_index: int = 2,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    normalize_manifest_timestamps(normalized)
    normalized["cannot_claim"] = normalize_claim_vector(
        normalized.get("cannot_claim"),
        rust_side=rust_side,
        source_claims=source_passed_claims,
        neutral_claims=neutral_passed_claims,
        fixed_index=fixed_claim_index,
    )
    normalize_registered_report(normalized, report_bytes)
    return normalize_paths(normalized, sandbox, None)


def normalize_execution_failure_manifest(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    report_bytes: bytes,
    rust_side: bool,
    source_claims: list[str],
    neutral_claims: list[str],
    expected_rust_error: str,
    fixed_claim_index: int = 3,
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    normalize_manifest_timestamps(normalized)
    normalized["cannot_claim"] = normalize_claim_vector(
        normalized.get("cannot_claim"),
        rust_side=rust_side,
        source_claims=source_claims,
        neutral_claims=neutral_claims,
        fixed_index=fixed_claim_index,
    )
    normalize_registered_report(normalized, report_bytes)
    normalize_diagnostic_field(
        normalized,
        "error",
        rust_side=rust_side,
        expected_rust=expected_rust_error,
    )
    return normalize_paths(normalized, sandbox, None)


def normalize_child_runtime_manifest(
    value: dict[str, object],
    *,
    sandbox: DeploySandbox,
    runtime_root: Path,
    rust_side: bool,
    source_claims: list[str],
    neutral_claims: list[str],
) -> dict[str, object]:
    normalized = copy.deepcopy(value)
    normalize_manifest_timestamps(normalized)
    normalize_runtime_claim_vector(
        normalized,
        rust_side=rust_side,
        source_runtime_claims=source_claims,
        neutral_runtime_claims=neutral_claims,
    )
    if normalized.get("status") != "succeeded":
        raise AssertionError("persistent source child runtime status drifted")
    if normalized.get("source_worktree_dirty") is not True:
        raise AssertionError("persistent source child dirty flag drifted")
    if normalized.get("source_detached") is not True:
        raise AssertionError("persistent source child detached flag drifted")

    artifacts = normalized.get("artifacts")
    if not isinstance(artifacts, list) or len(artifacts) != 2:
        raise AssertionError("persistent source child artifact registry drifted")
    for artifact in artifacts:
        if not isinstance(artifact, dict):
            raise AssertionError("persistent source child artifact shape drifted")
        relative = artifact.get("path")
        if not isinstance(relative, str):
            raise AssertionError("persistent source child artifact path drifted")
        relative_path = Path(relative)
        if relative_path.is_absolute() or ".." in relative_path.parts:
            raise AssertionError("persistent source child artifact path is unsafe")
        path = runtime_root / relative_path
        mode = path.lstat().st_mode if path.exists() else 0
        if not stat.S_ISREG(mode) or path.is_symlink():
            raise AssertionError("persistent source child artifact is not regular")
        body = path.read_bytes()
        if artifact.get("size_bytes") != len(body):
            raise AssertionError("persistent source child artifact size drifted")
        if artifact.get("sha256") != hashlib.sha256(body).hexdigest():
            raise AssertionError("persistent source child artifact hash drifted")
        artifact["size_bytes"] = "<approved-normalized-artifact-size>"
        artifact["sha256"] = "<approved-normalized-artifact-sha256>"
    return normalize_paths(normalized, sandbox, None)


def normalize_manifest_timestamps(manifest: dict[str, object]) -> None:
    for field in ("created_at", "completed_at"):
        timestamp = manifest.get(field)
        if not isinstance(timestamp, str):
            raise AssertionError("runtime timestamp shape drifted")
        if re.fullmatch(
            r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z",
            timestamp,
        ) is None:
            raise AssertionError("runtime timestamp grammar drifted")
        manifest[field] = "<runtime-timestamp>"


def normalize_registered_report(manifest: dict[str, object], report_bytes: bytes) -> None:
    artifacts = manifest.get("artifacts")
    if not isinstance(artifacts, list) or len(artifacts) != 1:
        raise AssertionError("runtime artifact registry shape drifted")
    artifact = artifacts[0]
    if not isinstance(artifact, dict):
        raise AssertionError("runtime artifact entry shape drifted")
    if artifact.get("size_bytes") != len(report_bytes):
        raise AssertionError("runtime report size registration drifted")
    if artifact.get("sha256") != hashlib.sha256(report_bytes).hexdigest():
        raise AssertionError("runtime report hash registration drifted")
    artifact["size_bytes"] = "<approved-normalized-report-size>"
    artifact["sha256"] = "<approved-normalized-report-sha256>"


def normalize_full_events(
    value: list[dict[str, object]],
    sandbox: DeploySandbox,
    binary: Path,
    *,
    rust_side: bool,
) -> list[dict[str, object]]:
    normalized = copy.deepcopy(value)
    neutral_info = "n:shopify-theme-composer|v:0.1.0|p:none|m:none"
    neutral_ids = "s:shopify-theme-composer|r:deploy-execution"
    for event in normalized:
        if event.get("tool") != "shopify":
            continue
        environment = event.get("env")
        arguments = event.get("argv")
        if not isinstance(environment, dict) or not isinstance(arguments, list):
            raise AssertionError("Shopify child event shape drifted")
        info = environment.get("SHOPIFY_CLI_AGENT_INFO")
        ids = environment.get("SHOPIFY_CLI_AGENT_IDS")
        if rust_side:
            if info != neutral_info or ids != neutral_ids:
                raise AssertionError("Rust Shopify child metadata drifted")
        elif not isinstance(info, str) or not info or not isinstance(ids, str) or not ids:
            raise AssertionError("source Shopify child metadata shape drifted")
        environment["SHOPIFY_CLI_AGENT_INFO"] = "<product-agent-info>"
        environment["SHOPIFY_CLI_AGENT_IDS"] = "<product-agent-ids>"

        if arguments[:2] == ["theme", "pull"]:
            if arguments.count("--path") != 1:
                raise AssertionError("Shopify pull temp path argument shape drifted")
            index = arguments.index("--path") + 1
            path = arguments[index]
            if not isinstance(path, str) or not Path(path).is_absolute():
                raise AssertionError("Shopify pull temp path is not absolute")
            if Path(path).exists():
                raise AssertionError("Shopify pull temp path was not cleaned up")
            arguments[index] = "<readback-temp>"
        if arguments[:2] == ["theme", "check"]:
            for flag, replacement in (
                ("--path", "<theme-check-snapshot-theme>"),
                ("--config", "<theme-check-snapshot-config>"),
            ):
                if arguments.count(flag) != 1:
                    raise AssertionError(f"Theme Check {flag} argument shape drifted")
                index = arguments.index(flag) + 1
                path = arguments[index]
                if not isinstance(path, str) or not Path(path).is_absolute():
                    raise AssertionError(f"Theme Check {flag} path is not absolute")
                if Path(path).exists():
                    raise AssertionError(f"Theme Check {flag} path was not cleaned up")
                arguments[index] = replacement
    return normalize_paths(normalized, sandbox, binary)


def normalize_paths(value: object, sandbox: DeploySandbox, binary: Path | None) -> object:
    replacements = [
        (str(sandbox.caller_cwd), "<caller-root>"),
        (str(sandbox.connected), "<connected-root>"),
        (str(sandbox.root), "<project-root>"),
        (str(sandbox.common_dir), "<git-common-dir>"),
        (str(sandbox.git_dir), "<git-dir>"),
        (str(sandbox.bin), "<fake-bin>"),
    ]
    if binary is not None:
        replacements.append((str(binary.resolve()), "<composer-binary>"))
    replacements.sort(key=lambda item: len(item[0]), reverse=True)

    if isinstance(value, dict):
        return {
            key: normalize_paths(item, sandbox, binary)
            for key, item in value.items()
        }
    if isinstance(value, list):
        return [normalize_paths(item, sandbox, binary) for item in value]
    if isinstance(value, str):
        for source, replacement in replacements:
            value = value.replace(source, replacement)
    return value


def assert_safe_equal(
    test_case: unittest.TestCase,
    left: object,
    right: object,
    label: str,
) -> None:
    if left != right:
        paths = json_diff_paths(left, right)
        test_case.fail(f"{label} diverged at approved-field paths: {paths}")


def json_diff_paths(left: object, right: object, prefix: str = "$") -> list[str]:
    if type(left) is not type(right):
        return [prefix]
    if isinstance(left, dict):
        paths: list[str] = []
        for key in sorted(left.keys() | right.keys()):
            child = f"{prefix}.{key}"
            if key not in left or key not in right:
                paths.append(child)
            else:
                paths.extend(json_diff_paths(left[key], right[key], child))
        return paths
    if isinstance(left, list):
        if len(left) != len(right):
            return [prefix]
        paths = []
        for index, (left_item, right_item) in enumerate(zip(left, right)):
            paths.extend(
                json_diff_paths(left_item, right_item, f"{prefix}[{index}]")
            )
        return paths
    return [] if left == right else [prefix]


def runtime_files(root: Path) -> list[str]:
    return sorted(
        path.relative_to(root).as_posix()
        for path in root.rglob("*")
        if path.is_file() and not path.is_symlink()
    )


if __name__ == "__main__":
    unittest.main()
