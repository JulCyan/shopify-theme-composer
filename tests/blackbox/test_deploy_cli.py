from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import sys
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from deploy_cli_test_support import (
    CONNECTED_HEAD,
    DEPLOY_BRANCH,
    DeploySandbox,
    SELECTED_ENV_KEYS,
    SYNTHETIC_CLI_CREDENTIAL_SENTINEL,
    SYNTHETIC_CREDENTIAL_SENTINEL,
    SYNTHETIC_RAW_OUTPUT_SENTINEL,
    SYNTHETIC_REMOTE_CREDENTIAL_SENTINEL,
)

RUNTIME_REMOTE_CLAIM = "Shopify remote state was not read back by this local run"
RUNTIME_DIRTY_CLAIM = "source worktree was dirty when the runtime run began"
RUNTIME_DETACHED_CLAIM = "source HEAD was detached when the runtime run began"
RUNTIME_PATH_CLAIM = (
    "runtime path preflight does not bind subsequent directory creation or mutation "
    "to the validated root"
)
RUNTIME_SOURCE_FALLBACK_CLAIMS = [
    RUNTIME_REMOTE_CLAIM,
    "source commit unavailable because the project root is not a Git worktree",
    RUNTIME_DIRTY_CLAIM,
    RUNTIME_DETACHED_CLAIM,
    RUNTIME_PATH_CLAIM,
]
ARTIFACT_RUNTIME_REJECTION_CLAIMS = [
    "deploy branch push has not been executed",
    "Shopify Connector readback has not been executed",
    "Shopify theme push or publish has not been executed",
    "all configured store rollouts have not been completed",
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
]
PUSH_VERIFICATION_INCOMPLETE_CLAIMS = [
    "deploy branch push final verification is incomplete",
    "Shopify Connector readback has not been completed",
    "Shopify theme publish has not been executed",
    "all configured store rollouts have not been completed",
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
]
NO_CONTENT_CLAIM = (
    "this deploy changed no theme-tree content and does not prove a Shopify "
    "Connector content write"
)
NO_CONTENT_PASSED_CLAIMS = [
    "Theme Check was not requested and the deploy merge cannot be claimed as Theme Check passed",
    NO_CONTENT_CLAIM,
    "Shopify theme publish has not been executed",
    "all configured store rollouts have not been completed",
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
    "governed readback Git blob lookup has no internal timeout or cancellation context",
    "readback temporary-directory cleanup outcome is not observable",
]
POST_THEME_CHECK_FAILURE_CLAIMS = [
    "post-deploy Theme Check did not pass",
    "artifact reachability through the deploy merge second parent does not prove Theme Check passed",
    "Shopify theme publish has not been executed",
    "all configured store rollouts have not been completed",
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
    "governed readback Git blob lookup has no internal timeout or cancellation context",
    "readback temporary-directory cleanup outcome is not observable",
    "Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded",
    "Theme Check executable identity samples do not bind intervening child executions",
    "Theme Check temporary snapshot cleanup outcome is not observable",
]
POST_THEME_CHECK_JSON_FAILURE_CLAIMS = [
    *POST_THEME_CHECK_FAILURE_CLAIMS,
    "Theme Check JSON child capture has no internal timeout or output bound",
]
NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS = [
    NO_CONTENT_CLAIM,
    *POST_THEME_CHECK_FAILURE_CLAIMS,
]
PRE_THEME_CHECK_FAILURE_CLAIMS = [
    "deploy branch push has not been executed",
    "Shopify Connector readback has not been executed",
    "Shopify theme push or publish has not been executed",
    "all configured store rollouts have not been completed",
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
    "Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded",
    "Theme Check executable identity samples do not bind intervening child executions",
    "Theme Check temporary snapshot cleanup outcome is not observable",
]
PRE_THEME_CHECK_JSON_FAILURE_CLAIMS = [
    *PRE_THEME_CHECK_FAILURE_CLAIMS,
    "Theme Check JSON child capture has no internal timeout or output bound",
]
FINAL_CAS_FAILURE_CLAIMS = [
    "deploy branch final remote CAS is incomplete",
    "Shopify theme publish has not been executed",
    "all configured store rollouts have not been completed",
    "Shopify connected branch is operator-declared and not independently read from Shopify",
    "OpenSpec-native evidence finalization has not been completed",
    RUNTIME_PATH_CLAIM,
    "connected origin identity samples do not bind subsequent Git network children",
    "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
    "runtime step report final read is not identity-bound to prior artifact validation",
    "governed readback Git blob lookup has no internal timeout or cancellation context",
    "readback temporary-directory cleanup outcome is not observable",
]


def runtime_source_state_claims(*, dirty: bool, detached: bool) -> list[str]:
    claims = [RUNTIME_REMOTE_CLAIM]
    if dirty:
        claims.append(RUNTIME_DIRTY_CLAIM)
    if detached:
        claims.append(RUNTIME_DETACHED_CLAIM)
    claims.append(RUNTIME_PATH_CLAIM)
    return claims


def process_exists(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


class DeployBlackBoxTests(unittest.TestCase):
    def setUp(self) -> None:
        self.sandbox = DeploySandbox()

    def tearDown(self) -> None:
        self.sandbox.close()

    def test_dry_json_is_canonical_and_has_zero_remote_tool_families(self) -> None:
        completed = self.sandbox.run_deploy(
            "python-dry",
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        report = json.loads(completed.stdout)
        self.assertEqual(completed.stdout, self.sandbox.canonical_json(report))
        self.assertEqual(report["capability"], "deploy")
        self.assertEqual(report["run_id"], "python-dry")
        self.assertFalse(report["remote_write"])
        self.assertEqual(
            report["target_resolution"]["summary"],
            "target resolution not executed in dry-run",
        )
        self.assertEqual(self.sandbox.tool_names(), ["git"] * 9)
        self.sandbox.assert_process_basics(self, expected_git_calls=9)
        self.sandbox.assert_initial_invocations(
            self,
            source_class="dev",
            include_shopify=False,
            connected_git_calls=0,
        )
        self.assertFalse((self.sandbox.root / "dist" / "alpha-store").exists())
        self.sandbox.assert_no_remote_mutation_argv(self)

    def test_runtime_source_inspection_failure_dry_body_and_finish_do_not_union(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "1"

        completed = self.sandbox.run_deploy(
            "python-runtime-source-fallback-dry",
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = self.sandbox.report("python-runtime-source-fallback-dry")
        self.assertEqual(
            report["cannot_claim"],
            [
                "deploy branch push has not been executed",
                "Shopify Connector readback has not been executed",
                "Shopify theme push or publish has not been executed",
                "all configured store rollouts have not been completed",
                "Shopify connected branch is operator-declared and not independently read from Shopify",
                "OpenSpec-native evidence finalization has not been completed",
                "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
            ],
        )
        manifest = json.loads(
            (self.sandbox.runtime_root("python-runtime-source-fallback-dry") / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "succeeded")
        self.assertEqual(manifest["cannot_claim"], RUNTIME_SOURCE_FALLBACK_CLAIMS)
        self.assertEqual(len(self.sandbox.events()), 7)
        self.sandbox.assert_no_remote_mutation_argv(self)

    def test_runtime_source_inspection_failure_then_source_gate_failure_stops(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALLS"] = "1,2"

        completed = self.sandbox.run_deploy(
            "python-runtime-source-fallback-early",
            source_class="dev",
            dry_run=True,
            configured=False,
            json_output=True,
        )

        self.assertEqual(completed.returncode, 23)
        self.assertEqual(completed.stdout, "")
        report = self.sandbox.report("python-runtime-source-fallback-early")
        self.assertEqual(report["phase"], "source-branch-gate")
        self.assertEqual(report["cannot_claim"], RUNTIME_SOURCE_FALLBACK_CLAIMS)
        manifest = json.loads(
            (self.sandbox.runtime_root("python-runtime-source-fallback-early") / "run-manifest.json").read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], report["cannot_claim"])
        self.assertEqual(len(self.sandbox.events()), 2)
        self.sandbox.assert_no_remote_mutation_argv(self)

    def test_runtime_source_inspection_failure_executor_report_replaces_fallback(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "1"

        completed = self.sandbox.run_deploy(
            "python-runtime-source-fallback-executor",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = self.sandbox.report("python-runtime-source-fallback-executor")
        manifest = json.loads(
            (self.sandbox.runtime_root("python-runtime-source-fallback-executor") / "run-manifest.json").read_bytes()
        )
        self.assertEqual(report["status"], "passed")
        self.assertEqual(manifest["status"], "succeeded")
        self.assertEqual(manifest["cannot_claim"], report["cannot_claim"])
        self.assertTrue(
            all(
                claim not in report["cannot_claim"]
                for claim in RUNTIME_SOURCE_FALLBACK_CLAIMS[1:4]
            )
        )
        self.assertEqual(len(self.sandbox.events()), 124)

    def test_runtime_source_state_provenance_is_conditional_without_stopping_dry(self) -> None:
        cases = [
            ("clean", False, False),
            ("dirty", True, False),
            ("detached", False, True),
            ("dirty-detached", True, True),
        ]
        for label, dirty, detached in cases:
            with self.subTest(label=label):
                self.sandbox.reset_observations()
                for key, enabled in (
                    ("COMPOSER_DEPLOY_INITIAL_SOURCE_DIRTY", dirty),
                    ("COMPOSER_DEPLOY_INITIAL_SOURCE_DETACHED", detached),
                ):
                    if enabled:
                        self.sandbox.environment[key] = "1"
                    else:
                        self.sandbox.environment.pop(key, None)

                run_id = f"python-runtime-source-state-{label}-dry"
                completed = self.sandbox.run_deploy(
                    run_id,
                    source_class="dev",
                    dry_run=True,
                    configured=False,
                    json_output=True,
                )

                self.assertEqual(completed.returncode, 0, completed.stderr)
                report = self.sandbox.report(run_id)
                self.assertTrue(
                    all(
                        claim not in report["cannot_claim"]
                        for claim in (RUNTIME_DIRTY_CLAIM, RUNTIME_DETACHED_CLAIM)
                    )
                )
                manifest = json.loads(
                    (self.sandbox.runtime_root(run_id) / "run-manifest.json").read_bytes()
                )
                self.assertEqual(manifest["source_worktree_dirty"], dirty)
                self.assertEqual(manifest["source_detached"], detached)
                self.assertEqual(
                    manifest["cannot_claim"],
                    runtime_source_state_claims(dirty=dirty, detached=detached),
                )
                self.assertEqual(len(self.sandbox.events()), 9)
                self.sandbox.assert_no_remote_mutation_argv(self)

    def test_dirty_detached_runtime_early_uses_fallback_but_executor_report_wins(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_INITIAL_SOURCE_DIRTY"] = "1"
        self.sandbox.environment["COMPOSER_DEPLOY_INITIAL_SOURCE_DETACHED"] = "1"
        expected_fallback = runtime_source_state_claims(dirty=True, detached=True)

        early_run_id = "python-runtime-dirty-detached-early"
        early = self.sandbox.run_deploy(
            early_run_id,
            configured=False,
        )

        self.assertEqual(early.returncode, 1)
        self.assertEqual(early.stdout, "")
        early_report = self.sandbox.report(early_run_id)
        self.assertEqual(early_report["phase"], "target-identity-validation")
        self.assertEqual(early_report["cannot_claim"], expected_fallback)
        early_manifest = json.loads(
            (self.sandbox.runtime_root(early_run_id) / "run-manifest.json").read_bytes()
        )
        self.assertEqual(early_manifest["status"], "failed")
        self.assertEqual(early_manifest["cannot_claim"], expected_fallback)
        self.assertEqual(len(self.sandbox.events()), 9)

        self.sandbox.reset_observations()
        executor_run_id = "python-runtime-dirty-detached-executor"
        executor = self.sandbox.run_deploy(executor_run_id, json_output=True)

        self.assertEqual(executor.returncode, 0, executor.stderr)
        executor_report = self.sandbox.report(executor_run_id)
        executor_manifest = json.loads(
            (self.sandbox.runtime_root(executor_run_id) / "run-manifest.json").read_bytes()
        )
        self.assertEqual(executor_report["status"], "passed")
        self.assertEqual(executor_manifest["status"], "succeeded")
        self.assertEqual(
            executor_manifest["cannot_claim"], executor_report["cannot_claim"]
        )
        self.assertTrue(
            all(
                claim not in executor_report["cannot_claim"]
                for claim in (RUNTIME_DIRTY_CLAIM, RUNTIME_DETACHED_CLAIM)
            )
        )
        self.assertTrue(executor_manifest["source_worktree_dirty"])
        self.assertTrue(executor_manifest["source_detached"])
        self.assertEqual(len(self.sandbox.events()), 126)

    def test_persistent_dirty_detached_stops_at_artifact_runtime_consumer(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_PERSISTENT_SOURCE_DIRTY"] = "1"
        self.sandbox.environment["COMPOSER_DEPLOY_PERSISTENT_SOURCE_DETACHED"] = "1"

        completed = self.sandbox.run_deploy(
            "python-runtime-persistent-dirty-detached",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 1)
        report = self.sandbox.report("python-runtime-persistent-dirty-detached")
        self.assertEqual(report["status"], "failed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "failed", "skipped", "skipped", "skipped"],
        )
        self.assertEqual(
            report["stop_reason"],
            "artifact failed: deploy-plan runtime is not terminal clean attached evidence",
        )
        self.assertEqual(report["cannot_claim"], ARTIFACT_RUNTIME_REJECTION_CLAIMS)

        top_manifest = json.loads(
            (
                self.sandbox.runtime_root(
                    "python-runtime-persistent-dirty-detached"
                )
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(top_manifest["status"], "failed")
        self.assertTrue(top_manifest["source_worktree_dirty"])
        self.assertTrue(top_manifest["source_detached"])
        self.assertEqual(
            top_manifest["cannot_claim"], ARTIFACT_RUNTIME_REJECTION_CLAIMS
        )

        child_runtime = (
            self.sandbox.root
            / ".runtime"
            / "deploy-plan"
            / "alpha-store"
            / "python-runtime-persistent-dirty-detached"
        )
        child_manifest = json.loads((child_runtime / "run-manifest.json").read_bytes())
        self.assertEqual(child_manifest["status"], "succeeded")
        self.assertTrue(child_manifest["source_worktree_dirty"])
        self.assertTrue(child_manifest["source_detached"])
        self.assertEqual(
            child_manifest["cannot_claim"],
            runtime_source_state_claims(dirty=True, detached=True),
        )
        self.assertEqual(len(child_manifest["artifacts"]), 2)
        self.assertTrue(
            (child_runtime / "reports" / "deploy-plan.json").is_file()
        )
        self.assertFalse(
            any("push" in event["argv"] for event in self.sandbox.events())
        )
        self.assertEqual(len(self.sandbox.events()), 40)
        self.sandbox.assert_process_basics(
            self,
            expected_git_calls=39,
            expected_shopify_calls=1,
        )
        self.sandbox.assert_no_remote_mutation_argv(self)

    def test_missing_selector_and_connected_branch_stop_at_exact_early_gates(self) -> None:
        cases = [
            ("python-missing-selector", False, "target-identity-validation"),
            (
                "python-missing-connected-branch",
                True,
                "target-connected-branch-validation",
            ),
        ]
        for run_id, add_selector, expected_phase in cases:
            with self.subTest(run_id=run_id):
                self.sandbox.reset_observations()
                completed = self.sandbox.run_deploy(
                    run_id,
                    configured=False,
                    target_theme_id="42" if add_selector else None,
                )

                self.assertEqual(completed.returncode, 1)
                self.assertEqual(completed.stdout, "")
                report = self.sandbox.report(run_id)
                self.assertEqual(report["phase"], expected_phase)
                self.assertEqual(self.sandbox.tool_names(), ["git"] * 9)
                self.sandbox.assert_process_basics(self, expected_git_calls=9)
                self.sandbox.assert_initial_invocations(
                    self,
                    source_class="main",
                    include_shopify=False,
                    connected_git_calls=0,
                )
                self.sandbox.assert_no_remote_mutation_argv(self)

    def test_target_list_exit_23_maps_to_one_and_withholds_all_child_bytes(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL"] = "1"
        completed = self.sandbox.run_deploy("python-target-list-23")

        self.assertEqual(completed.returncode, 1)
        self.assertEqual(completed.stdout, "")
        self.assertEqual(self.sandbox.tool_names(), ["git"] * 9 + ["shopify"])
        self.assertEqual(
            self.sandbox.report("python-target-list-23")["phase"],
            "target-resolution",
        )
        self.sandbox.assert_process_basics(
            self,
            expected_git_calls=9,
            expected_shopify_calls=1,
        )
        self.sandbox.assert_initial_invocations(
            self,
            source_class="main",
            include_shopify=True,
            connected_git_calls=0,
        )
        self.sandbox.assert_sentinel_absent(
            self,
            "python-target-list-23",
            completed,
            SYNTHETIC_CREDENTIAL_SENTINEL,
        )
        self.sandbox.assert_no_remote_mutation_argv(self)

    def test_lineage_child_exit_23_is_preserved_and_stops_at_call_14(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "14"
        completed = self.sandbox.run_deploy("python-lineage-parent-23")

        self.assertEqual(completed.returncode, 23)
        self.assertEqual(completed.stdout, "")
        self.assertEqual(self.sandbox.tool_names(), ["git"] * 9 + ["shopify"] + ["git"] * 5)
        self.assertEqual(
            self.sandbox.report("python-lineage-parent-23")["phase"],
            "deploy-lineage-parent-resolution",
        )
        self.sandbox.assert_process_basics(
            self,
            expected_git_calls=14,
            expected_shopify_calls=1,
        )
        self.sandbox.assert_initial_invocations(
            self,
            source_class="main",
            include_shopify=True,
            connected_git_calls=5,
        )
        self.sandbox.assert_sentinel_absent(
            self,
            "python-lineage-parent-23",
            completed,
            SYNTHETIC_CREDENTIAL_SENTINEL,
        )
        self.sandbox.assert_no_remote_mutation_argv(self)

    def test_full_fake_execution_locks_order_cwd_env_push_and_readback_files(self) -> None:
        completed = self.sandbox.run_deploy("python-full", json_output=True)

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        merged = json.loads(completed.stdout)
        self.assertEqual(completed.stdout, self.sandbox.canonical_json(merged))
        self.assertEqual(merged["status"], "passed")
        self.assertEqual(merged["deployment_status"], "readback_verified")

        runtime = self.sandbox.runtime_root("python-full")
        report_path = runtime / "reports" / "deploy.json"
        report_bytes = report_path.read_bytes()
        report = json.loads(report_bytes)
        self.assertFalse(report["plan"]["publish_invoked"])
        self.assertEqual(
            report_bytes,
            self.sandbox.canonical_json(report).encode(),
        )
        steps = {step["id"]: step for step in report["steps"]}
        self.assertEqual(set(steps), {
            "deploy-branch-sync",
            "artifact",
            "artifact-lineage-merge",
            "push",
            "readback",
        })
        self.assertTrue(all(step["status"] == "passed" for step in steps.values()))
        self.assertEqual(steps["artifact-lineage-merge"]["evidence"]["outcome"], "reused")
        self.assertEqual(steps["push"]["evidence"]["push_result"], "up_to_date")
        self.assertEqual(steps["push"]["evidence"]["remote_sha"], CONNECTED_HEAD)
        self.assertEqual(steps["readback"]["evidence"]["readback_attempts"], 1)
        self.assertEqual(
            steps["readback"]["evidence"]["final_remote_cas_status"],
            "passed",
        )
        plan_steps = {step["id"]: step for step in report["plan"]["steps"]}
        self.assertEqual(
            plan_steps["push"]["command"][-1],
            f"<deploy-merge-sha>:refs/heads/{DEPLOY_BRANCH}",
        )
        self.assertEqual(
            plan_steps["readback"]["command"][7:9],
            ["--only", "<deploy-merge-readback-paths>"],
        )
        self.assertEqual(
            steps["push"]["command"][-1],
            f"{CONNECTED_HEAD}:refs/heads/{DEPLOY_BRANCH}",
        )
        self.assertEqual(
            steps["readback"]["command"][7:9],
            ["--only", "layout/theme.liquid"],
        )

        manifest = json.loads((runtime / "run-manifest.json").read_bytes())
        self.assertEqual(manifest["status"], "succeeded")
        self.assertEqual(manifest["artifacts"], [
            {
                "content_type": "application/json",
                "evidence_eligibility": "feature-evidence",
                "path": "reports/deploy.json",
                "role": "report",
                "sensitivity": "passed",
                "sha256": hashlib.sha256(report_bytes).hexdigest(),
                "size_bytes": len(report_bytes),
            }
        ])
        self.assertEqual(
            sorted(
                path.relative_to(self.sandbox.root / "dist" / "alpha-store").as_posix()
                for path in (self.sandbox.root / "dist" / "alpha-store").rglob("*")
                if path.is_file()
            ),
            [
                "config/settings_schema.json",
                "layout/theme.liquid",
                "snippets/fixture.liquid",
                "templates/product.json",
            ],
        )

        events = self.sandbox.events()
        self.assertEqual(len(events), 126)
        self.assertEqual([event["sequence"] for event in events], list(range(1, 127)))
        self.assertEqual(sum(event["tool"] == "git" for event in events), 123)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 3)
        self.assertTrue(all(set(event["env"]) == set(SELECTED_ENV_KEYS) for event in events))
        data_events = [event for event in events if event["stdin"] == "data"]
        self.assertEqual([event["call"] for event in data_events], [65, 68, 84, 87])
        self.assertTrue(
            all(
                event["tool"] == "git"
                and event["argv"][-2:] == ["interpret-trailers", "--parse"]
                for event in data_events
            )
        )

        git = {event["call"]: event for event in events if event["tool"] == "git"}
        self.assertTrue(all(git[call]["cwd"] == str(self.sandbox.root) for call in range(32, 42)))
        self.assertTrue(all(git[call]["cwd"] == str(self.sandbox.root) for call in range(48, 83)))

        sync_pull = git[21]
        self.assertEqual(
            sync_pull["argv"],
            [
                "-C",
                str(self.sandbox.connected),
                "pull",
                "--no-rebase",
                "--no-edit",
                "origin",
                DEPLOY_BRANCH,
            ],
        )
        self.assertEqual(sync_pull["cwd"], str(self.sandbox.caller_cwd))
        self.assertTrue(sync_pull["combined_output"])
        self.assertEqual(sync_pull["env"]["GIT_TERMINAL_PROMPT"], "0")
        self.assertEqual(sync_pull["env"]["GCM_INTERACTIVE"], "never")
        self.assertEqual(sync_pull["env"]["GIT_MERGE_AUTOEDIT"], "no")
        self.assertEqual(sync_pull["env"]["GIT_EDITOR"], "true")
        self.assertEqual(sync_pull["env"]["GIT_SEQUENCE_EDITOR"], "true")

        push = git[116]
        exact_ref = f"refs/heads/{DEPLOY_BRANCH}"
        self.assertEqual(
            push["argv"],
            [
                "-C",
                str(self.sandbox.connected),
                "push",
                "origin",
                f"{CONNECTED_HEAD}:{exact_ref}",
            ],
        )
        self.assertEqual(push["cwd"], str(self.sandbox.root))
        self.assertTrue(push["combined_output"])
        self.assertEqual(push["env"]["GIT_TERMINAL_PROMPT"], "0")
        self.assertEqual(push["env"]["GCM_INTERACTIVE"], "never")
        self.assertEqual(push["env"]["GIT_SSH_COMMAND"], "ssh -F /synthetic/config -o BatchMode=no")
        exact_remote_argv = [
            "-C",
            str(self.sandbox.connected),
            "ls-remote",
            "--refs",
            "origin",
            exact_ref,
        ]
        exact_remote_events = [event for event in events if event["argv"] == exact_remote_argv]
        self.assertEqual(len(exact_remote_events), 3)
        push_index = events.index(push)
        self.assertLess(events.index(exact_remote_events[0]), push_index)
        self.assertEqual(events[push_index + 1], exact_remote_events[1])
        self.assertGreater(events.index(exact_remote_events[2]), push_index + 1)

        shopify = [event for event in events if event["tool"] == "shopify"]
        self.assertEqual([event["call"] for event in shopify], [1, 2, 3])
        self.assertEqual(shopify[0]["argv"], shopify[1]["argv"])
        pull = shopify[2]
        self.assertEqual(
            pull["argv"][:10],
            [
                "theme",
                "pull",
                "--store",
                "example.myshopify.com",
                "--theme",
                "42",
                "--only",
                "layout/theme.liquid",
                "--path",
                pull["argv"][9],
            ],
        )
        self.assertEqual(pull["argv"][10:], ["--force"])
        self.assertFalse(Path(pull["argv"][9]).exists())
        self.assertEqual(pull["cwd"], str(self.sandbox.caller_cwd))
        self.assertTrue(pull["combined_output"])
        self.assertTrue(all("publish" not in event["argv"] for event in events))

        raw_child_bytes = f"  {SYNTHETIC_RAW_OUTPUT_SENTINEL}  \n".encode()
        for sentinel in (
            SYNTHETIC_REMOTE_CREDENTIAL_SENTINEL,
            SYNTHETIC_CLI_CREDENTIAL_SENTINEL,
            SYNTHETIC_RAW_OUTPUT_SENTINEL,
            hashlib.sha256(raw_child_bytes).hexdigest(),
        ):
            self.sandbox.assert_sentinel_absent(
                self,
                "python-full",
                completed,
                sentinel,
            )

    def test_no_content_delivery_still_pushes_and_reads_back_with_exact_limitation(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_NO_CONTENT"] = "1"

        completed = self.sandbox.run_deploy(
            "python-no-content",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = self.sandbox.report("python-no-content")
        self.assertEqual(report["status"], "passed")
        self.assertEqual(report["deployment_status"], "readback_verified")
        push = next(step for step in report["steps"] if step["id"] == "push")
        self.assertEqual(push["status"], "passed")
        self.assertFalse(push["evidence"]["deploy_content_changed"])
        self.assertEqual(push["evidence"]["deploy_delta_path_count"], 0)
        self.assertEqual(push["evidence"]["deploy_delta_paths"], [])
        self.assertFalse(push["evidence"]["deploy_delta_paths_withheld"])
        self.assertEqual(report["cannot_claim"], NO_CONTENT_PASSED_CLAIMS)

        runtime = self.sandbox.runtime_root("python-no-content")
        manifest = json.loads((runtime / "run-manifest.json").read_bytes())
        self.assertEqual(manifest["status"], "succeeded")
        self.assertEqual(manifest["cannot_claim"], NO_CONTENT_PASSED_CLAIMS)

        events = self.sandbox.events()
        self.assertEqual(len(events), 126)
        self.assertEqual(
            sum(event["tool"] == "git" and "push" in event["argv"] for event in events),
            1,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))

    def test_post_theme_check_failure_stops_after_verified_readback(self) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "5"

        completed = self.sandbox.run_deploy(
            "python-post-theme-check-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual(completed.returncode, 23)
        report = self.sandbox.report("python-post-theme-check-failure")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "passed", "passed", "failed"],
        )
        self.assertEqual(report["readback"]["status"], "passed")
        self.assertEqual(
            next(step for step in report["steps"] if step["id"] == "theme-check")[
                "evidence"
            ],
            {
                "exit_status": 23,
                "failure_phase": "text-process",
                "process_category": "nonzero",
            },
        )
        self.assertEqual(report["cannot_claim"], POST_THEME_CHECK_FAILURE_CLAIMS)

        events = self.sandbox.events()
        self.assertEqual(len(events), 134)
        self.assertEqual(
            [event["sequence"] for event in events],
            list(range(1, 135)),
        )
        self.assertEqual(sum(event["tool"] == "git" for event in events), 129)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 5)
        self.assertEqual(
            sum(event["tool"] == "git" and "push" in event["argv"] for event in events),
            1,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            ),
            1,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "check"]
                for event in events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))
        self.assertEqual(
            sum(event["tool"] == "shopify" and event["argv"] == ["version"] for event in events),
            1,
        )
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "check"]
                and event["argv"][event["argv"].index("--output") + 1] == "json"
                for event in events
            )
        )

        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-post-theme-check-failure")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], report["cannot_claim"])
        self.assertEqual(
            manifest["error"],
            "Theme Check text child failed; inspect Shopify CLI locally and retry",
        )

    def test_post_theme_check_json_child_failure_adds_only_attempted_capture_limit(self) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "6"

        completed = self.sandbox.run_deploy(
            "python-post-theme-check-json-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual(completed.returncode, 23)
        report = self.sandbox.report("python-post-theme-check-json-failure")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "passed", "passed", "failed"],
        )
        self.assertEqual(report["readback"]["status"], "passed")
        self.assertEqual(
            next(step for step in report["steps"] if step["id"] == "theme-check")[
                "evidence"
            ],
            {
                "exit_status": 23,
                "failure_phase": "json-process",
                "process_category": "nonzero",
            },
        )
        self.assertEqual(report["cannot_claim"], POST_THEME_CHECK_JSON_FAILURE_CLAIMS)

        events = self.sandbox.events()
        self.assertEqual(len(events), 135)
        self.assertEqual([event["sequence"] for event in events], list(range(1, 136)))
        self.assertEqual(sum(event["tool"] == "git" for event in events), 129)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 6)
        theme_checks = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        self.assertEqual(
            [
                event["argv"][event["argv"].index("--output") + 1]
                for event in theme_checks
            ],
            ["text", "json"],
        )
        self.assertEqual(
            sum(event["tool"] == "shopify" and event["argv"] == ["version"] for event in events),
            1,
        )
        self.assertEqual(
            sum(event["tool"] == "git" and "push" in event["argv"] for event in events),
            1,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))

        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-post-theme-check-json-failure")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], report["cannot_claim"])
        self.assertEqual(
            manifest["error"],
            "Theme Check JSON child failed; inspect Shopify CLI locally and retry",
        )

    def test_post_theme_check_text_parse_failure_preserves_verified_readback(self) -> None:
        self._assert_post_theme_check_validation_failure(
            scenario="text-parse-failure",
            run_id="python-post-theme-check-text-parse-failure",
            failure_phase="text-parse",
            expected_children=134,
            expected_shopify_children=5,
            expected_outputs=["text"],
            expected_claims=POST_THEME_CHECK_FAILURE_CLAIMS,
            raw_payload=b"synthetic Theme Check text without a summary marker",
            expected_error="Theme Check text output is missing its unique summary marker",
        )

    def test_post_theme_check_json_parse_failure_preserves_verified_readback(self) -> None:
        self._assert_post_theme_check_validation_failure(
            scenario="json-parse-failure",
            run_id="python-post-theme-check-json-parse-failure",
            failure_phase="json-parse",
            expected_children=135,
            expected_shopify_children=6,
            expected_outputs=["text", "json"],
            expected_claims=POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"synthetic invalid Theme Check JSON payload",
            expected_error=(
                "Theme Check JSON could not be decoded as a single file-result array"
            ),
        )

    def test_post_theme_check_consistency_failure_preserves_verified_readback(self) -> None:
        self._assert_post_theme_check_validation_failure(
            scenario="consistency-severity-failure",
            run_id="python-post-theme-check-consistency-failure",
            failure_phase="consistency",
            expected_children=135,
            expected_shopify_children=6,
            expected_outputs=["text", "json"],
            expected_claims=POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"synthetic Theme Check consistency raw sentinel",
            expected_error="Theme Check text and JSON severity totals do not match",
        )

    def test_post_theme_check_cli_identity_drift_preserves_verified_readback(self) -> None:
        self._assert_post_theme_check_validation_failure(
            scenario="identity-mismatch",
            run_id="python-post-theme-check-identity-mismatch",
            failure_phase="cli-identity",
            process_category=None,
            expected_children=136,
            expected_shopify_children=7,
            expected_outputs=["text", "json"],
            expected_claims=POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"3.99.1-synthetic-drift",
            expected_error="Shopify CLI identity changed during Theme Check",
            expected_version_children=2,
        )

    def test_post_theme_check_initial_identity_child_failure_preserves_readback(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "4"
        self._assert_post_theme_check_validation_failure(
            scenario="",
            run_id="python-post-theme-check-initial-identity-child-failure",
            failure_phase="cli-identity",
            process_category="nonzero",
            expected_exit_status=23,
            expected_returncode=23,
            expected_children=133,
            expected_shopify_children=4,
            expected_outputs=[],
            expected_claims=POST_THEME_CHECK_FAILURE_CLAIMS,
            raw_payload=b"synthetic-credential-sentinel",
            expected_error=(
                "Shopify CLI version child failed; inspect Shopify CLI locally and retry"
            ),
        )

    def test_post_theme_check_after_identity_child_failure_uses_source_generic_failure(
        self,
    ) -> None:
        config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "7"

        completed = self.sandbox.run_deploy(
            "python-post-theme-check-after-identity-child-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual(completed.returncode, 1)
        report = self.sandbox.report(
            "python-post-theme-check-after-identity-child-failure"
        )
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(report["readback"]["status"], "passed")
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        self.assertEqual(theme_check["status"], "failed")
        self.assertNotIn("evidence", theme_check)
        self.assertEqual(
            theme_check["summary"],
            "Shopify CLI identity changed during Theme Check",
        )
        self.assertNotIn(SYNTHETIC_CREDENTIAL_SENTINEL, completed.stderr)

        events = self.sandbox.events()
        self.assertEqual(len(events), 136)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 129)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 7)
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            2,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "check"]
                for event in events
            ),
            2,
        )
        manifest = json.loads(
            (
                self.sandbox.runtime_root(
                    "python-post-theme-check-after-identity-child-failure"
                )
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(
            manifest["error"],
            "Shopify CLI identity changed during Theme Check",
        )

    def test_post_theme_check_inherited_ratchet_preserves_source_null_slices(
        self,
    ) -> None:
        config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        config.parent.mkdir(parents=True, exist_ok=True)
        config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = (
            "inherited-error"
        )

        completed = self.sandbox.run_deploy(
            "python-post-theme-check-inherited-ratchet",
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        report = self.sandbox.report("python-post-theme-check-inherited-ratchet")
        self.assertEqual(report["status"], "passed")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "passed")
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        evidence = theme_check["evidence"]
        self.assertEqual(
            evidence["policy"], "frozen-deploy-changed-file-ratchet-v1"
        )
        for field in (
            "changed_files",
            "removed_files",
            "unchanged_mismatch_files",
            "blocking_errors",
        ):
            self.assertIn(field, evidence)
            self.assertIsNone(evidence[field], field)

        events = self.sandbox.events()
        self.assertEqual(len(events), 144)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 135)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 9)
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            2,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "check"]
                for event in events
            ),
            4,
        )

    def test_post_theme_check_config_drift_preserves_verified_readback(self) -> None:
        self._assert_post_theme_check_validation_failure(
            scenario="config-drift",
            run_id="python-post-theme-check-config-drift",
            failure_phase="input-freeze",
            expected_children=140,
            expected_git_children=133,
            expected_shopify_children=7,
            expected_outputs=["text", "json"],
            expected_claims=POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"synthetic Theme Check config drift raw sentinel",
            expected_error="Theme Check config changed during validation",
            expected_version_children=2,
        )

    def test_post_theme_check_missing_config_preserves_verified_readback(self) -> None:
        self._assert_post_theme_check_validation_failure(
            scenario="config-missing",
            run_id="python-post-theme-check-missing-config",
            failure_phase="input-freeze",
            expected_children=140,
            expected_git_children=133,
            expected_shopify_children=7,
            expected_outputs=["text", "json"],
            expected_claims=POST_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"synthetic Theme Check missing config raw sentinel",
            expected_error="read Theme Check config",
            expected_version_children=2,
        )

    def _assert_post_theme_check_validation_failure(
        self,
        *,
        scenario: str,
        run_id: str,
        failure_phase: str,
        expected_children: int,
        expected_shopify_children: int,
        expected_outputs: list[str],
        expected_claims: list[str],
        raw_payload: bytes,
        expected_error: str,
        process_category: str | None = "validation",
        expected_exit_status: int | None = None,
        expected_returncode: int = 1,
        expected_version_children: int = 1,
        expected_git_children: int = 129,
    ) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = scenario

        completed = self.sandbox.run_deploy(
            run_id,
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual(completed.returncode, expected_returncode)
        report = self.sandbox.report(run_id)
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(report["readback"]["status"], "passed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "passed", "passed", "failed"],
        )
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        expected_evidence = {"failure_phase": failure_phase}
        if process_category is not None:
            expected_evidence["process_category"] = process_category
        if expected_exit_status is not None:
            expected_evidence["exit_status"] = expected_exit_status
        self.assertEqual(theme_check["evidence"], expected_evidence)
        self.assertEqual(report["cannot_claim"], expected_claims)
        self.assertNotIn(raw_payload, completed.stdout.encode())
        self.assertNotIn(raw_payload, json.dumps(report).encode())

        events = self.sandbox.events()
        self.assertEqual(len(events), expected_children)
        self.assertEqual(
            sum(event["tool"] == "git" for event in events), expected_git_children
        )
        self.assertEqual(
            sum(event["tool"] == "shopify" for event in events),
            expected_shopify_children,
        )
        theme_checks = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        self.assertEqual(
            [
                event["argv"][event["argv"].index("--output") + 1]
                for event in theme_checks
            ],
            expected_outputs,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            expected_version_children,
        )
        self.assertEqual(
            sum(event["tool"] == "git" and "push" in event["argv"] for event in events),
            1,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))

        manifest_bytes = (
            self.sandbox.runtime_root(run_id) / "run-manifest.json"
        ).read_bytes()
        self.assertNotIn(raw_payload, manifest_bytes)
        manifest = json.loads(manifest_bytes)
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], expected_claims)
        self.assertEqual(manifest["error"], expected_error)

    def test_no_content_post_theme_check_failure_preserves_both_limitations(self) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_NO_CONTENT"] = "1"
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "5"

        completed = self.sandbox.run_deploy(
            "python-no-content-post-theme-check-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "post"],
        )

        self.assertEqual(completed.returncode, 23)
        report = self.sandbox.report("python-no-content-post-theme-check-failure")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "failed")
        push = next(step for step in report["steps"] if step["id"] == "push")
        self.assertFalse(push["evidence"]["deploy_content_changed"])
        self.assertEqual(push["evidence"]["deploy_delta_path_count"], 0)
        self.assertEqual(push["evidence"]["deploy_delta_paths"], [])
        self.assertEqual(
            report["cannot_claim"],
            NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
        )
        self.assertEqual(len(self.sandbox.events()), 134)

        manifest = json.loads(
            (
                self.sandbox.runtime_root(
                    "python-no-content-post-theme-check-failure"
                )
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(
            manifest["cannot_claim"],
            NO_CONTENT_POST_THEME_CHECK_FAILURE_CLAIMS,
        )

    def test_pre_theme_check_failure_stops_before_push_and_readback(self) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "3"

        completed = self.sandbox.run_deploy(
            "python-pre-theme-check-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual(completed.returncode, 23)
        report = self.sandbox.report("python-pre-theme-check-failure")
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["deployment_status"], "not_started")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "failed", "skipped", "skipped"],
        )
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        self.assertEqual(
            theme_check["evidence"],
            {
                "exit_status": 23,
                "failure_phase": "text-process",
                "process_category": "nonzero",
            },
        )
        self.assertEqual(report["cannot_claim"], PRE_THEME_CHECK_FAILURE_CLAIMS)

        events = self.sandbox.events()
        self.assertEqual(len(events), 112)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 109)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 3)
        self.assertFalse(any("push" in event["argv"] for event in events))
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            )
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "check"]
                for event in events
            ),
            1,
        )

        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-pre-theme-check-failure")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], PRE_THEME_CHECK_FAILURE_CLAIMS)
        self.assertEqual(
            manifest["error"],
            "Theme Check text child failed; inspect Shopify CLI locally and retry",
        )

    def test_pre_theme_check_json_failure_stops_before_remote_write(self) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "4"

        completed = self.sandbox.run_deploy(
            "python-pre-theme-check-json-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual(completed.returncode, 23)
        report = self.sandbox.report("python-pre-theme-check-json-failure")
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["deployment_status"], "not_started")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "failed", "skipped", "skipped"],
        )
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        self.assertEqual(
            theme_check["evidence"],
            {
                "exit_status": 23,
                "failure_phase": "json-process",
                "process_category": "nonzero",
            },
        )
        self.assertEqual(
            report["cannot_claim"], PRE_THEME_CHECK_JSON_FAILURE_CLAIMS
        )

        events = self.sandbox.events()
        self.assertEqual(len(events), 113)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 109)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 4)
        self.assertFalse(any("push" in event["argv"] for event in events))
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            )
        )
        theme_checks = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        self.assertEqual(
            [
                event["argv"][event["argv"].index("--output") + 1]
                for event in theme_checks
            ],
            ["text", "json"],
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            1,
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))

        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-pre-theme-check-json-failure")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(
            manifest["cannot_claim"], PRE_THEME_CHECK_JSON_FAILURE_CLAIMS
        )
        self.assertEqual(
            manifest["error"],
            "Theme Check JSON child failed; inspect Shopify CLI locally and retry",
        )

    def test_pre_theme_check_text_parse_failure_withholds_raw_output(self) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = (
            "text-parse-failure"
        )

        completed = self.sandbox.run_deploy(
            "python-pre-theme-check-text-parse-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual(completed.returncode, 1)
        report = self.sandbox.report("python-pre-theme-check-text-parse-failure")
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["deployment_status"], "not_started")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "failed", "skipped", "skipped"],
        )
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        self.assertEqual(
            theme_check["evidence"],
            {
                "failure_phase": "text-parse",
                "process_category": "validation",
            },
        )
        self.assertEqual(report["cannot_claim"], PRE_THEME_CHECK_FAILURE_CLAIMS)

        raw_text = b"synthetic Theme Check text without a summary marker"
        self.assertNotIn(raw_text, completed.stdout.encode())
        self.assertNotIn(raw_text, json.dumps(report).encode())

        events = self.sandbox.events()
        self.assertEqual(len(events), 112)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 109)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 3)
        theme_checks = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        self.assertEqual(len(theme_checks), 1)
        self.assertEqual(
            theme_checks[0]["argv"][theme_checks[0]["argv"].index("--output") + 1],
            "text",
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            1,
        )
        self.assertFalse(any("push" in event["argv"] for event in events))
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            )
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))

        manifest_bytes = (
            self.sandbox.runtime_root("python-pre-theme-check-text-parse-failure")
            / "run-manifest.json"
        ).read_bytes()
        self.assertNotIn(raw_text, manifest_bytes)
        manifest = json.loads(manifest_bytes)
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], PRE_THEME_CHECK_FAILURE_CLAIMS)
        self.assertEqual(
            manifest["error"],
            "Theme Check text output is missing its unique summary marker",
        )

    def test_pre_theme_check_json_parse_failure_withholds_raw_payload(self) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = (
            "json-parse-failure"
        )

        completed = self.sandbox.run_deploy(
            "python-pre-theme-check-json-parse-failure",
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual(completed.returncode, 1)
        report = self.sandbox.report("python-pre-theme-check-json-parse-failure")
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["deployment_status"], "not_started")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "failed", "skipped", "skipped"],
        )
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        self.assertEqual(
            theme_check["evidence"],
            {
                "failure_phase": "json-parse",
                "process_category": "validation",
            },
        )
        self.assertEqual(
            report["cannot_claim"], PRE_THEME_CHECK_JSON_FAILURE_CLAIMS
        )

        raw_json = b"synthetic invalid Theme Check JSON payload"
        self.assertNotIn(raw_json, completed.stdout.encode())
        self.assertNotIn(raw_json, json.dumps(report).encode())

        events = self.sandbox.events()
        self.assertEqual(len(events), 113)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 109)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 4)
        theme_checks = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        self.assertEqual(
            [
                event["argv"][event["argv"].index("--output") + 1]
                for event in theme_checks
            ],
            ["text", "json"],
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            1,
        )
        self.assertFalse(any("push" in event["argv"] for event in events))
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            )
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))

        manifest_bytes = (
            self.sandbox.runtime_root("python-pre-theme-check-json-parse-failure")
            / "run-manifest.json"
        ).read_bytes()
        self.assertNotIn(raw_json, manifest_bytes)
        manifest = json.loads(manifest_bytes)
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(
            manifest["cannot_claim"], PRE_THEME_CHECK_JSON_FAILURE_CLAIMS
        )
        self.assertEqual(
            manifest["error"],
            "Theme Check JSON could not be decoded as a single file-result array",
        )

    def test_pre_theme_check_consistency_failure_stops_before_remote_write(self) -> None:
        self._assert_pre_theme_check_validation_failure(
            scenario="consistency-severity-failure",
            run_id="python-pre-theme-check-consistency-failure",
            failure_phase="consistency",
            expected_children=113,
            expected_shopify_children=4,
            expected_outputs=["text", "json"],
            expected_claims=PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"synthetic Theme Check consistency raw sentinel",
            expected_error="Theme Check text and JSON severity totals do not match",
        )

    def test_pre_theme_check_cli_identity_drift_stops_before_remote_write(self) -> None:
        self._assert_pre_theme_check_validation_failure(
            scenario="identity-mismatch",
            run_id="python-pre-theme-check-identity-mismatch",
            failure_phase="cli-identity",
            process_category=None,
            expected_children=114,
            expected_shopify_children=5,
            expected_outputs=["text", "json"],
            expected_claims=PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"3.99.1-synthetic-drift",
            expected_error="Shopify CLI identity changed during Theme Check",
            expected_version_children=2,
        )

    def test_pre_theme_check_initial_identity_child_failure_stops_remote_write(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_SHOPIFY_FAIL_CALLS"] = "2"
        self._assert_pre_theme_check_validation_failure(
            scenario="",
            run_id="python-pre-theme-check-initial-identity-child-failure",
            failure_phase="cli-identity",
            process_category="nonzero",
            expected_exit_status=23,
            expected_returncode=23,
            expected_children=111,
            expected_shopify_children=2,
            expected_outputs=[],
            expected_claims=PRE_THEME_CHECK_FAILURE_CLAIMS,
            raw_payload=b"synthetic-credential-sentinel",
            expected_error=(
                "Shopify CLI version child failed; inspect Shopify CLI locally and retry"
            ),
        )

    def test_pre_theme_check_config_drift_stops_before_remote_write(self) -> None:
        self._assert_pre_theme_check_validation_failure(
            scenario="config-drift",
            run_id="python-pre-theme-check-config-drift",
            failure_phase="input-freeze",
            expected_children=118,
            expected_git_children=113,
            expected_shopify_children=5,
            expected_outputs=["text", "json"],
            expected_claims=PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"synthetic Theme Check config drift raw sentinel",
            expected_error="Theme Check config changed during validation",
            expected_version_children=2,
        )

    def test_pre_theme_check_missing_config_stops_before_remote_write(self) -> None:
        self._assert_pre_theme_check_validation_failure(
            scenario="config-missing",
            run_id="python-pre-theme-check-missing-config",
            failure_phase="input-freeze",
            expected_children=118,
            expected_git_children=113,
            expected_shopify_children=5,
            expected_outputs=["text", "json"],
            expected_claims=PRE_THEME_CHECK_JSON_FAILURE_CLAIMS,
            raw_payload=b"synthetic Theme Check missing config raw sentinel",
            expected_error="read Theme Check config",
            expected_version_children=2,
        )

    def _assert_pre_theme_check_validation_failure(
        self,
        *,
        scenario: str,
        run_id: str,
        failure_phase: str,
        expected_children: int,
        expected_shopify_children: int,
        expected_outputs: list[str],
        expected_claims: list[str],
        raw_payload: bytes,
        expected_error: str,
        process_category: str | None = "validation",
        expected_exit_status: int | None = None,
        expected_returncode: int = 1,
        expected_version_children: int = 1,
        expected_git_children: int = 109,
    ) -> None:
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_CHECK_SCENARIO"] = scenario

        completed = self.sandbox.run_deploy(
            run_id,
            json_output=True,
            extra_arguments=["--theme-check-mode", "pre"],
        )

        self.assertEqual(completed.returncode, expected_returncode)
        report = self.sandbox.report(run_id)
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["deployment_status"], "not_started")
        self.assertEqual(report["theme_check_status"], "failed")
        self.assertNotIn("readback", report)
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "failed", "skipped", "skipped"],
        )
        theme_check = next(
            step for step in report["steps"] if step["id"] == "theme-check"
        )
        expected_evidence = {"failure_phase": failure_phase}
        if process_category is not None:
            expected_evidence["process_category"] = process_category
        if expected_exit_status is not None:
            expected_evidence["exit_status"] = expected_exit_status
        self.assertEqual(theme_check["evidence"], expected_evidence)
        self.assertEqual(report["cannot_claim"], expected_claims)
        self.assertNotIn(raw_payload, completed.stdout.encode())
        self.assertNotIn(raw_payload, completed.stderr.encode())
        self.assertNotIn(raw_payload, json.dumps(report).encode())

        events = self.sandbox.events()
        self.assertEqual(len(events), expected_children)
        self.assertEqual(
            sum(event["tool"] == "git" for event in events), expected_git_children
        )
        self.assertEqual(
            sum(event["tool"] == "shopify" for event in events),
            expected_shopify_children,
        )
        theme_checks = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        self.assertEqual(
            [
                event["argv"][event["argv"].index("--output") + 1]
                for event in theme_checks
            ],
            expected_outputs,
        )
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            expected_version_children,
        )
        self.assertFalse(any("push" in event["argv"] for event in events))
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            )
        )
        self.assertTrue(all("publish" not in event["argv"] for event in events))

        manifest_bytes = (
            self.sandbox.runtime_root(run_id) / "run-manifest.json"
        ).read_bytes()
        self.assertNotIn(raw_payload, manifest_bytes)
        manifest = json.loads(manifest_bytes)
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], expected_claims)
        self.assertEqual(manifest["error"], expected_error)

    def test_eventual_readback_retries_mismatch_then_completes_without_stopping(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_PULL_SCENARIO"] = "eventual"
        completed = self.sandbox.run_deploy("python-eventual", json_output=True)

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        report = self.sandbox.report("python-eventual")
        self.assertEqual(report["status"], "passed")
        readback = next(step for step in report["steps"] if step["id"] == "readback")
        self.assertEqual(readback["status"], "passed")
        self.assertEqual(readback["evidence"]["readback_attempts"], 2)
        self.assertEqual(readback["evidence"]["readback_poll_interval"], "5s")
        self.assertEqual(readback["evidence"]["final_remote_cas_status"], "passed")

        events = self.sandbox.events()
        pulls = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "pull"]
        ]
        self.assertEqual(len(events), 127)
        self.assertEqual(len(pulls), 2)
        roots = [Path(event["argv"][event["argv"].index("--path") + 1]) for event in pulls]
        self.assertNotEqual(roots[0], roots[1])
        self.assertTrue(all(not root.exists() for root in roots))
        self.assertLess(events.index(pulls[0]), events.index(pulls[1]))
        self.sandbox.assert_sentinel_absent(
            self,
            "python-eventual",
            completed,
            SYNTHETIC_CLI_CREDENTIAL_SENTINEL,
        )

    def test_final_remote_cas_mismatch_preserves_verified_readback_and_stops_success(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
            "final-cas-mismatch"
        )
        completed = self.sandbox.run_deploy(
            "python-final-cas-mismatch",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 1)
        report = self.sandbox.report("python-final-cas-mismatch")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "not_requested")
        self.assertEqual(
            report["stop_reason"],
            "readback failed: deploy branch moved during Shopify Connector readback",
        )
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "passed", "failed"],
        )
        self.assertEqual(report["readback"]["status"], "passed")
        readback = report["steps"][4]
        self.assertEqual(readback["summary"], "step readback failed during final-remote-cas")
        self.assertEqual(readback["evidence"]["readback_attempts"], 1)
        self.assertEqual(readback["evidence"]["final_remote_sha"], "f" * 40)
        self.assertEqual(readback["evidence"]["final_remote_cas_status"], "failed")
        self.assertNotIn("artifact_commit", readback["evidence"])
        self.assertEqual(report["cannot_claim"], FINAL_CAS_FAILURE_CLAIMS)

        events = self.sandbox.events()
        self.assertEqual(len(events), 126)
        self.assertEqual(
            sum(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            ),
            1,
        )
        self.assertEqual(
            sum(event["tool"] == "git" and "push" in event["argv"] for event in events),
            1,
        )
        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-final-cas-mismatch")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], FINAL_CAS_FAILURE_CLAIMS)
        self.assertEqual(
            manifest["error"],
            "deploy branch moved during Shopify Connector readback",
        )

    def test_no_content_final_cas_failure_uses_source_final_cas_vector(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_NO_CONTENT"] = "1"
        self.sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
            "final-cas-mismatch"
        )
        completed = self.sandbox.run_deploy(
            "python-no-content-final-cas-mismatch",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 1)
        report = self.sandbox.report("python-no-content-final-cas-mismatch")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        push = report["steps"][3]
        self.assertFalse(push["evidence"]["deploy_content_changed"])
        self.assertEqual(push["evidence"]["deploy_delta_path_count"], 0)
        self.assertEqual(push["evidence"]["deploy_delta_paths"], [])
        self.assertEqual(report["cannot_claim"], FINAL_CAS_FAILURE_CLAIMS)
        self.assertNotIn(NO_CONTENT_CLAIM, report["cannot_claim"])
        self.assertEqual(len(self.sandbox.events()), 126)

        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-no-content-final-cas-mismatch")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(manifest["cannot_claim"], FINAL_CAS_FAILURE_CLAIMS)
        self.assertNotIn(NO_CONTENT_CLAIM, manifest["cannot_claim"])

    def test_final_remote_cas_child_failure_preserves_readback_and_exit_code(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
            "final-cas-unavailable"
        )
        completed = self.sandbox.run_deploy(
            "python-final-cas-unavailable",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 29)
        report = self.sandbox.report("python-final-cas-unavailable")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["readback"]["status"], "passed")
        readback = report["steps"][4]
        self.assertEqual(readback["status"], "failed")
        self.assertEqual(readback["summary"], "step readback failed during final-remote-cas")
        self.assertEqual(readback["evidence"]["readback_attempts"], 1)
        self.assertEqual(readback["evidence"]["final_remote_sha"], "")
        self.assertEqual(readback["evidence"]["final_remote_cas_status"], "failed")
        self.assertEqual(readback["evidence"]["exit_status"], 29)
        self.assertEqual(readback["evidence"]["process_category"], "nonzero")
        self.assertNotIn("final_remote_cas_error", readback["evidence"])
        self.assertNotIn("artifact_commit", readback["evidence"])
        self.assertEqual(report["cannot_claim"], FINAL_CAS_FAILURE_CLAIMS)
        self.assertEqual(len(self.sandbox.events()), 126)
        self.sandbox.assert_sentinel_absent(
            self,
            "python-final-cas-unavailable",
            completed,
            SYNTHETIC_CREDENTIAL_SENTINEL,
        )

    def test_live_confirmation_and_pre_theme_check_gates_stop_before_connected_git(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_ROLE"] = "main"
        cases = [
            ("python-live-missing", [], "live-confirmation-gate"),
            (
                "python-live-wrong",
                ["--confirm-live", "41"],
                "live-confirmation-gate",
            ),
            (
                "python-live-post",
                ["--confirm-live", "42", "--theme-check-mode", "post"],
                "live-theme-check-gate",
            ),
        ]
        for run_id, arguments, expected_phase in cases:
            with self.subTest(run_id=run_id):
                self.sandbox.reset_observations()
                completed = self.sandbox.run_deploy(
                    run_id,
                    extra_arguments=arguments,
                )

                self.assertEqual(completed.returncode, 1)
                self.assertEqual(completed.stdout, "")
                self.assertEqual(self.sandbox.report(run_id)["phase"], expected_phase)
                self.assertEqual(self.sandbox.tool_names(), ["git"] * 9 + ["shopify"])
                self.sandbox.assert_initial_invocations(
                    self,
                    source_class="main",
                    include_shopify=True,
                    connected_git_calls=0,
                )
                self.sandbox.assert_no_remote_mutation_argv(self)

    def test_live_full_fake_delivery_stays_unpublished_and_cannot_claim_live(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_ROLE"] = "main"
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")

        completed = self.sandbox.run_deploy(
            "python-live-full",
            json_output=True,
            extra_arguments=["--confirm-live", "42"],
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        report = self.sandbox.report("python-live-full")
        self.assertEqual(report["status"], "passed")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "passed")
        self.assertTrue(report["plan"]["live_write"])
        self.assertFalse(report["plan"]["publish_invoked"])
        self.assertEqual(
            report["cannot_claim"],
            [
                "Shopify theme publish has not been executed",
                "all configured store rollouts have not been completed",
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
            ],
        )
        events = self.sandbox.events()
        theme_check_events = [
            event
            for event in events
            if event["tool"] == "shopify"
            and event["argv"][:2] == ["theme", "check"]
        ]
        self.assertEqual(len(theme_check_events), 2)
        by_output = {
            event["argv"][event["argv"].index("--output") + 1]: event
            for event in theme_check_events
        }
        self.assertEqual(by_output["text"]["stdin"], "pty-not-read")
        self.assertEqual(by_output["json"]["stdin"], "eof")
        self.assertTrue(all(event["combined_output"] for event in theme_check_events))
        self.assertEqual(
            sum(
                event["tool"] == "shopify" and event["argv"] == ["version"]
                for event in events
            ),
            2,
        )
        self.assertTrue(
            all("publish" not in event["argv"] for event in events),
            "Live target execution must not introduce a publish command",
        )
        self.sandbox.assert_live_delivery_temp_cleanup(self)

    def test_live_full_fake_delivery_reaps_each_direct_child_before_spawning_next(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_THEME_ROLE"] = "main"
        theme_check_config = self.sandbox.root / "config" / "theme-check.deploy.yml"
        theme_check_config.parent.mkdir(parents=True, exist_ok=True)
        theme_check_config.write_text("root: .\n", encoding="utf-8")

        process = self.sandbox.start_deploy(
            "python-live-reap",
            json_output=True,
            extra_arguments=["--confirm-live", "42"],
            reap_barrier=True,
        )
        released = 0
        previous_pid: int | None = None
        deadline = time.monotonic() + 30
        stdout: str | None = None
        stderr: str | None = None
        try:
            while process.poll() is None:
                try:
                    events = self.sandbox.events()
                except json.JSONDecodeError:
                    time.sleep(0.002)
                    continue
                if len(events) == released:
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.002)
                    continue

                self.assertEqual(
                    len(events),
                    released + 1,
                    "more than one fake direct child was present behind the serial barrier",
                )
                event = events[released]
                self.assertEqual(event["sequence"], released + 1)
                if previous_pid is not None:
                    self.assertFalse(
                        process_exists(previous_pid),
                        "previous fake direct child remained present when the next child started",
                    )
                previous_pid = event["pid"]
                self.assertTrue(
                    process_exists(previous_pid),
                    "fake direct child exited before its test-only barrier was released",
                )
                self.sandbox.release_reap_barrier(event["sequence"])
                released += 1

            stdout, stderr = process.communicate(timeout=5)
        finally:
            self.sandbox.release_all_reap_barriers()
            if stdout is None or stderr is None:
                stdout, stderr = process.communicate(timeout=30)

        self.assertEqual(process.returncode, 0, stderr)
        self.assertEqual(stderr, "")
        self.assertEqual(released, 140)
        self.assertIsNotNone(previous_pid)
        self.assertFalse(
            process_exists(previous_pid),
            "final fake direct child remained present after top-level return",
        )
        report = json.loads(stdout)
        self.assertEqual(report["status"], "passed")
        self.assertEqual(report["deployment_status"], "readback_verified")
        self.assertEqual(report["theme_check_status"], "passed")
        self.assertTrue(
            all("publish" not in event["argv"] for event in self.sandbox.events())
        )
        self.sandbox.assert_live_delivery_temp_cleanup(self)

    def test_sync_pull_exit_23_is_preserved_after_remote_and_conflict_prefix(self) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "21"
        started = time.monotonic()
        completed = self.sandbox.run_deploy("python-sync-23", json_output=True)

        self.assertLess(time.monotonic() - started, 10)
        self.assertEqual(completed.returncode, 23)
        merged = json.loads(completed.stdout)
        self.assertEqual(completed.stdout, self.sandbox.canonical_json(merged))
        report = self.sandbox.report("python-sync-23")
        sync = report["steps"][0]
        self.assertEqual(sync["id"], "deploy-branch-sync")
        self.assertEqual(sync["status"], "failed")
        self.assertEqual(sync["evidence"]["exit_status"], 23)
        self.assertEqual(sync["evidence"]["failure_phase"], "pull")
        self.assertEqual(sync["evidence"]["conflict_paths"], [])
        self.assertEqual(sync["evidence"]["remote_head_after_pull"], CONNECTED_HEAD)

        events = self.sandbox.events()
        self.assertEqual(len(events), 25)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 24)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 1)
        git = {event["call"]: event for event in events if event["tool"] == "git"}
        prefix = ["-C", str(self.sandbox.connected)]
        self.assertEqual(
            git[21]["argv"],
            [
                *prefix,
                "pull",
                "--no-rebase",
                "--no-edit",
                "origin",
                DEPLOY_BRANCH,
            ],
        )
        self.assertEqual(
            git[22]["argv"],
            [*prefix, "rev-parse", f"origin/{DEPLOY_BRANCH}"],
        )
        self.assertEqual(
            git[23]["argv"],
            [*prefix, "diff", "--name-only", "--diff-filter=U", "-z"],
        )
        self.assertTrue(all(git[call]["cwd"] == str(self.sandbox.caller_cwd) for call in (21, 22, 23)))
        self.assertFalse(any("push" in event["argv"] for event in events))
        self.sandbox.assert_sentinel_absent(
            self,
            "python-sync-23",
            completed,
            SYNTHETIC_CREDENTIAL_SENTINEL,
        )

    def test_push_exit_23_keeps_ambiguous_fact_after_immediate_remote_readback(self) -> None:
        for scenario, expected_binding, expected_remote, expected_deployment in [
            (
                "post-push-confirmed",
                "deploy_merge_confirmed",
                CONNECTED_HEAD,
                "pushed",
            ),
            (
                "post-push-mismatch",
                "deploy_merge_not_confirmed",
                "f" * 40,
                "failed",
            ),
            ("post-push-unavailable", "readback_failed", None, "failed"),
        ]:
            with self.subTest(scenario=scenario):
                sandbox = DeploySandbox()
                try:
                    sandbox.environment["COMPOSER_DEPLOY_GIT_FAIL_CALL"] = "116"
                    sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = scenario
                    started = time.monotonic()
                    completed = sandbox.run_deploy(
                        f"python-{scenario}",
                        json_output=True,
                    )

                    self.assertLess(time.monotonic() - started, 20)
                    self.assertEqual(completed.returncode, 23)
                    report = sandbox.report(f"python-{scenario}")
                    push = next(step for step in report["steps"] if step["id"] == "push")
                    self.assertEqual(report["status"], "incomplete")
                    self.assertEqual(
                        report["deployment_status"], expected_deployment
                    )
                    if expected_deployment == "pushed":
                        self.assertEqual(
                            report["pushed_ref"], f"origin/{DEPLOY_BRANCH}"
                        )
                    else:
                        self.assertNotIn("pushed_ref", report)
                    self.assertEqual(
                        report["cannot_claim"],
                        PUSH_VERIFICATION_INCOMPLETE_CLAIMS,
                    )
                    self.assertEqual(push["status"], "failed")
                    evidence = push["evidence"]
                    self.assertEqual(evidence["exit_status"], 23)
                    self.assertEqual(evidence["failure_phase"], "push-command")
                    self.assertEqual(evidence["push_command_status"], "ambiguous")
                    self.assertFalse(evidence["push_command_succeeded"])
                    self.assertTrue(evidence["remote_binding_readback_attempted"])
                    self.assertEqual(evidence["remote_binding_status"], expected_binding)
                    if expected_remote is None:
                        self.assertNotIn("remote_sha", evidence)
                    else:
                        self.assertEqual(evidence["remote_sha"], expected_remote)
                    readback = next(
                        step for step in report["steps"] if step["id"] == "readback"
                    )
                    self.assertEqual(
                        readback["command"][7:9],
                        ["--only", "<deploy-merge-readback-paths>"],
                    )

                    events = sandbox.events()
                    self.assertEqual(len(events), 120)
                    self.assertEqual(sum(event["tool"] == "git" for event in events), 118)
                    self.assertEqual(sum(event["tool"] == "shopify" for event in events), 2)
                    git = {event["call"]: event for event in events if event["tool"] == "git"}
                    self.assertEqual(
                        git[116]["argv"],
                        [
                            "-C",
                            str(sandbox.connected),
                            "push",
                            "origin",
                            f"{CONNECTED_HEAD}:refs/heads/{DEPLOY_BRANCH}",
                        ],
                    )
                    self.assertEqual(git[116]["cwd"], str(sandbox.root))
                    self.assertEqual(
                        git[117]["argv"],
                        [
                            "-C",
                            str(sandbox.connected),
                            "ls-remote",
                            "--refs",
                            "origin",
                            f"refs/heads/{DEPLOY_BRANCH}",
                        ],
                    )
                    self.assertFalse(
                        any(
                            event["tool"] == "shopify"
                            and event["argv"][:2] == ["theme", "pull"]
                            for event in events
                        )
                    )
                    manifest = json.loads(
                        (
                            sandbox.runtime_root(f"python-{scenario}")
                            / "run-manifest.json"
                        ).read_bytes()
                    )
                    self.assertEqual(manifest["status"], "failed")
                    self.assertEqual(
                        manifest["cannot_claim"],
                        PUSH_VERIFICATION_INCOMPLETE_CLAIMS,
                    )
                    sandbox.assert_sentinel_absent(
                        self,
                        f"python-{scenario}",
                        completed,
                        SYNTHETIC_CREDENTIAL_SENTINEL,
                    )
                finally:
                    sandbox.close()

    def test_successful_push_with_unavailable_post_ref_keeps_exit_and_stops_readback(
        self,
    ) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
            "post-push-unavailable"
        )
        completed = self.sandbox.run_deploy(
            "python-post-push-binding-unavailable",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 29)
        report = self.sandbox.report("python-post-push-binding-unavailable")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "failed")
        self.assertNotIn("pushed_ref", report)
        self.assertEqual(
            [step["status"] for step in report["steps"]],
            ["passed", "passed", "passed", "failed", "skipped"],
        )
        push = report["steps"][3]
        self.assertEqual(
            push["summary"], "step push failed during post-push-remote-binding"
        )
        self.assertEqual(
            push["evidence"],
            {
                "deploy_commit": CONNECTED_HEAD,
                "deploy_content_changed": True,
                "deploy_delta_path_count": 1,
                "deploy_delta_paths": ["layout/theme.liquid"],
                "deploy_delta_paths_withheld": False,
                "exit_status": 29,
                "failure_phase": "post-push-remote-binding",
                "post_push_verification_stage": "remote-binding",
                "post_push_verification_status": "failed",
                "process_category": "nonzero",
                "push_command_attempted": True,
                "push_command_status": "succeeded",
                "push_command_succeeded": True,
                "push_result": "up_to_date",
            },
        )
        self.assertEqual(
            report["cannot_claim"], PUSH_VERIFICATION_INCOMPLETE_CLAIMS
        )

        events = self.sandbox.events()
        self.assertEqual(len(events), 120)
        self.assertEqual(sum(event["tool"] == "git" for event in events), 118)
        self.assertEqual(sum(event["tool"] == "shopify" for event in events), 2)
        self.assertEqual(
            sum(event["tool"] == "git" and "push" in event["argv"] for event in events),
            1,
        )
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            )
        )
        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-post-push-binding-unavailable")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(
            manifest["cannot_claim"], PUSH_VERIFICATION_INCOMPLETE_CLAIMS
        )
        self.sandbox.assert_sentinel_absent(
            self,
            "python-post-push-binding-unavailable",
            completed,
            SYNTHETIC_CREDENTIAL_SENTINEL,
        )

    def test_successful_push_with_mismatched_post_ref_omits_remote_sha_and_stops_readback(
        self,
    ) -> None:
        self.sandbox.environment["COMPOSER_DEPLOY_REMOTE_SCENARIO"] = (
            "post-push-mismatch"
        )
        completed = self.sandbox.run_deploy(
            "python-post-push-binding-mismatch",
            json_output=True,
        )

        self.assertEqual(completed.returncode, 1)
        report = self.sandbox.report("python-post-push-binding-mismatch")
        self.assertEqual(report["status"], "incomplete")
        self.assertEqual(report["deployment_status"], "failed")
        self.assertNotIn("pushed_ref", report)
        push = next(step for step in report["steps"] if step["id"] == "push")
        self.assertEqual(push["status"], "failed")
        self.assertEqual(
            push["evidence"]["failure_phase"], "post-push-remote-binding"
        )
        self.assertEqual(push["evidence"]["process_category"], "validation")
        self.assertNotIn("remote_sha", push["evidence"])

        events = self.sandbox.events()
        self.assertEqual(len(events), 120)
        self.assertFalse(
            any(
                event["tool"] == "shopify"
                and event["argv"][:2] == ["theme", "pull"]
                for event in events
            )
        )
        manifest = json.loads(
            (
                self.sandbox.runtime_root("python-post-push-binding-mismatch")
                / "run-manifest.json"
            ).read_bytes()
        )
        self.assertEqual(manifest["status"], "failed")
        self.assertEqual(
            manifest["cannot_claim"], PUSH_VERIFICATION_INCOMPLETE_CLAIMS
        )

if __name__ == "__main__":
    unittest.main()
