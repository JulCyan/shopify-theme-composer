use std::collections::VecDeque;
use std::path::PathBuf;

use shopify_theme_composer::deploy::artifact::DeployArtifactReport;
use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitFamily, ConnectedGitRunner, ConnectedProcessError,
};
use shopify_theme_composer::deploy::encoding::encode_struct;
use shopify_theme_composer::deploy::execution::{
    DeploymentStatus, ExecutionAdapter, ExecutionError, ExecutionProcessContext, ExecutionStatus,
    ExecutionStepResult, SystemExecutionAdapter, SystemExecutionProcessRunner, ThemeCheckStatus,
    execute_with_adapter, new_execution_report,
};
use shopify_theme_composer::deploy::lineage::{LineageOutcome, LineageReport};
use shopify_theme_composer::deploy::plan::{
    HeadIdentityKind, INITIAL_CANNOT_CLAIM, Plan, SourceBranchGate, SourceBranchGateStatus, Step,
    StepId, StepStatus, ThemeCheckMode,
};
use shopify_theme_composer::deploy::push::{
    PushGitCall, PushGitOutput, PushGitRunner, PushResultKind, PushSuccessReport,
};
use shopify_theme_composer::deploy::readback::{
    GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM, TEMP_CLEANUP_CANNOT_CLAIM,
};
use shopify_theme_composer::deploy::sync::{
    SyncGitCall, SyncGitOutput, SyncGitRunner, SyncProcessError,
};
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target,
};
use shopify_theme_composer::deploy::theme_check::{
    THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM, THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
    THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM, THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const RUNTIME_ROOT_LIMITATION: &str = "runtime path preflight does not bind subsequent directory creation or mutation to the validated root";
const CONNECTOR_READBACK_LIMITATION: &str = "Shopify Connector readback has not been completed";
const PUBLISH_LIMITATION: &str = "Shopify theme publish has not been executed";
const ROLLOUT_LIMITATION: &str = "all configured store rollouts have not been completed";
const BINDING_LIMITATION: &str =
    "Shopify connected branch is operator-declared and not independently read from Shopify";
const FINALIZATION_LIMITATION: &str =
    "OpenSpec-native evidence finalization has not been completed";
const THEME_CHECK_NONE_LIMITATION: &str =
    "Theme Check was not requested and the deploy merge cannot be claimed as Theme Check passed";
const NO_CONTENT_LIMITATION: &str = "this deploy changed no theme-tree content and does not prove a Shopify Connector content write";
const POST_THEME_CHECK_LIMITATION: &str = "post-deploy Theme Check did not pass";
const ARTIFACT_REACHABILITY_THEME_CHECK_LIMITATION: &str = "artifact reachability through the deploy merge second parent does not prove Theme Check passed";
const PUSH_VERIFICATION_LIMITATION: &str = "deploy branch push final verification is incomplete";
const CONNECTED_ORIGIN_LIMITATION: &str =
    "connected origin identity samples do not bind subsequent Git network children";
const SOURCE_OBJECT_LIMITATION: &str =
    "source object database may retain objects from local commit-availability fetch after failure";
const RUNTIME_READER_PREFLIGHT_LIMITATION: &str = "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads";
const RUNTIME_READER_FINAL_READ_LIMITATION: &str =
    "runtime step report final read is not identity-bound to prior artifact validation";
const LINEAGE_TEMP_CLEANUP_LIMITATION: &str =
    "lineage temporary-index cleanup outcome is not observable";
const LINEAGE_ROLLBACK_LIMITATION: &str =
    "lineage failure does not prove local Git state was rolled back";

struct FakeAdapter {
    events: Vec<String>,
    source_commits: VecDeque<Result<String, ExecutionError>>,
    validation: Option<Result<(), ExecutionError>>,
    source_revalidations: VecDeque<Result<(), ExecutionError>>,
    artifact_validations: VecDeque<Result<(), ExecutionError>>,
    steps: VecDeque<(ExecutionStepResult, Option<ExecutionError>)>,
}

impl ExecutionAdapter for FakeAdapter {
    fn source_commit(&mut self) -> Result<String, ExecutionError> {
        self.events.push("source-commit".to_owned());
        self.source_commits
            .pop_front()
            .expect("one source commit result")
    }

    fn validate_execution(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        self.events.push("validate-execution".to_owned());
        self.validation
            .take()
            .expect("one execution validation result")
    }

    fn run_step(
        &mut self,
        step: &Step,
        _plan: &Plan,
    ) -> (ExecutionStepResult, Option<ExecutionError>) {
        if step.id == StepId::Push {
            self.events
                .push(format!("step:push:{}", step.command.join("|")));
        } else {
            self.events.push(format!("step:{}", step.id));
        }
        self.steps.pop_front().expect("one step result")
    }

    fn revalidate_source_branch_gate(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        self.events.push("revalidate-source-branch".to_owned());
        self.source_revalidations
            .pop_front()
            .expect("one source revalidation result")
    }

    fn revalidate_target(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        self.events.push("revalidate-target".to_owned());
        Ok(())
    }

    fn validate_artifact_report(
        &mut self,
        _plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError> {
        self.events.push("validate-artifact-report".to_owned());
        self.artifact_validations
            .pop_front()
            .expect("one artifact validation result")
    }
}

fn artifact_report() -> DeployArtifactReport {
    let mut report: DeployArtifactReport =
        serde_json::from_str("{}").expect("empty artifact report projection");
    report.store = "alpha-store".to_owned();
    report.output_root = "/synthetic/project/dist/alpha-store".to_owned();
    report.artifact_published = true;
    report.artifact_root_sha256 = "c".repeat(64);
    report.overlay_governance.deliverable = true;
    report.overlay_governance.evaluation_ref = format!(
        ".runtime/deploy-plan/alpha-store/execution-contract/evaluations/{}.json",
        "d".repeat(64)
    );
    report.overlay_governance.evaluation_sha256 = "d".repeat(64);
    report
}

fn artifact_evidence(report: &DeployArtifactReport) -> serde_json::Value {
    serde_json::json!({
        "artifact_published": report.artifact_published,
        "artifact_root_sha256": report.artifact_root_sha256,
        "deliverable": report.overlay_governance.deliverable,
        "evaluation_ref": report.overlay_governance.evaluation_ref,
        "evaluation_sha256": report.overlay_governance.evaluation_sha256,
    })
}

fn lineage_report() -> LineageReport {
    let mut report: LineageReport =
        serde_json::from_str("{}").expect("empty lineage report projection");
    report.store = "alpha-store".to_owned();
    report.dist_root = "/synthetic/project/dist/alpha-store".to_owned();
    report.current_branch = "deploy/main/store/default".to_owned();
    report.parent_commit = SHA_A.to_owned();
    report.readback_base = SHA_A.to_owned();
    report.artifact_commit = Some("c".repeat(40));
    report.artifact_root_sha256 = "c".repeat(64);
    report.source_commit = SHA_A.to_owned();
    report.outcome = Some(LineageOutcome::Merged);
    report.lineage_commit = Some("d".repeat(40));
    report.deploy_commit = Some("d".repeat(40));
    report.readback_paths = Some(vec!["layout/theme.liquid".to_owned()]);
    report.readback_paths_withheld = Some(false);
    report.remote_write = false;
    report
}

fn readback_success_evidence() -> serde_json::Value {
    serde_json::json!({
        "artifact_commit": "c".repeat(40),
        "artifact_root_sha256": "c".repeat(64),
        "expected_missing_paths": [],
        "final_remote_cas_status": "passed",
        "final_remote_sha": "d".repeat(40),
        "readback_attempts": 1,
        "readback_expected_deploy_commit": "d".repeat(40),
        "readback_expected_source": "governed_deploy_commit",
        "readback_poll_interval": "5s",
        "readback_poll_timeout": "2m0s",
        "theme_id": "42",
        "theme_name": "Target Theme",
        "verified_paths": ["layout/theme.liquid"],
    })
}

fn readback_success_fact() -> serde_json::Value {
    serde_json::json!({
        "status": "passed",
        "theme_id": "42",
        "theme_name": "Target Theme",
        "role": "unpublished",
        "connected_branch": "deploy/main/store/default",
        "preview_url": "https://example.myshopify.com?preview_theme_id=42",
        "editor_url": "https://example.myshopify.com/admin/themes/42/editor",
        "verified_paths": ["layout/theme.liquid"],
    })
}

fn theme_check_absolute_zero_evidence() -> serde_json::Value {
    serde_json::json!({
        "policy": "absolute-zero-errors",
        "candidate_inspected_files": 1,
        "candidate_root_sha256": "c".repeat(64),
        "candidate_source": "governed_deploy_commit",
        "candidate_commit": "d".repeat(40),
        "config_sha256": "e".repeat(64),
        "config_source": "source-commit",
        "config_source_commit": SHA_A,
        "shopify_cli_identity": {
            "executable_path": "/synthetic/bin/shopify",
            "executable_sha256": "f".repeat(64),
            "version_identity": "matched",
        },
        "candidate_text_status": "parsed",
        "candidate_json_status": "parsed",
    })
}

fn theme_check_ratchet_evidence() -> serde_json::Value {
    let mut evidence = theme_check_absolute_zero_evidence();
    evidence["policy"] = serde_json::json!("frozen-deploy-changed-file-ratchet-v1");
    evidence["baseline_commit"] = serde_json::json!(SHA_A);
    evidence["baseline_inspected_files"] = serde_json::json!(1);
    evidence["baseline_root_sha256"] = serde_json::json!("b".repeat(64));
    evidence["candidate_errors"] = serde_json::json!(1);
    evidence["baseline_errors"] = serde_json::json!(0);
    evidence["candidate_warnings"] = serde_json::json!(0);
    evidence["baseline_warnings"] = serde_json::json!(0);
    evidence["candidate_infos"] = serde_json::json!(0);
    evidence["baseline_infos"] = serde_json::json!(0);
    evidence["warning_delta"] = serde_json::json!(0);
    evidence["changed_files"] = serde_json::json!(["layout/theme.liquid"]);
    evidence["removed_files"] = serde_json::json!([]);
    evidence["unchanged_mismatch_files"] = serde_json::json!([]);
    evidence["blocking_errors"] = serde_json::json!([{
        "path": "layout/theme.liquid",
        "severity": "error",
        "start_row": 1,
        "start_column": 2,
        "end_row": 1,
        "end_column": 3,
    }]);
    evidence["baseline_text_status"] = serde_json::json!("parsed");
    evidence["baseline_json_status"] = serde_json::json!("parsed");
    evidence
}

fn plan(steps: Vec<Step>) -> Plan {
    let requested = RequestedTarget {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: "main".to_owned(),
        expected_name: String::new(),
        target_theme_id: "42".to_owned(),
        target_theme_name: String::new(),
        expected_role: String::new(),
        expected_connected_branch: "deploy/main/store/default".to_owned(),
    };
    Plan {
        project_root: PathBuf::from("/synthetic/project"),
        store: "alpha-store".to_owned(),
        source_class: "main".to_owned(),
        feature_slug: "default".to_owned(),
        feature_slug_source: "default-feature-slug".to_owned(),
        source_branch_gate: Some(SourceBranchGate {
            expected_branch: "main".to_owned(),
            current_branch: Some("main".to_owned()),
            current_branch_matched: true,
            origin_ref: "origin/main".to_owned(),
            head: Some(SHA_A.to_owned()),
            origin_head: Some(SHA_A.to_owned()),
            head_identity_kind: HeadIdentityKind::CanonicalPair,
            head_matches_origin: true,
            worktree_clean: true,
            ahead_count: 0,
            behind_count: 0,
            main_origin_ref: None,
            main_head: None,
            main_head_canonical: None,
            main_ancestor: None,
            status: SourceBranchGateStatus::Passed,
        }),
        deploy_branch: "deploy/main/store/default".to_owned(),
        dist_root: "/synthetic/project/dist/alpha-store".to_owned(),
        connected_root: "/synthetic/connected".to_owned(),
        connected_origin: b"ssh://synthetic@example.invalid/theme.git".to_vec(),
        connected_push_urls: vec![b"ssh://synthetic@example.invalid/theme.git".to_vec()],
        theme_check_mode: ThemeCheckMode::None,
        theme_check_config_path: "/synthetic/project/config/theme-check.deploy.yml".to_owned(),
        requested_target: requested.clone(),
        target_resolution: Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: false,
            summary:
                "target resolved from Shopify theme list; connected branch declared from request"
                    .to_owned(),
            error: None,
        },
        target: Some(Target {
            store: requested.store.clone(),
            store_label: requested.store_label.clone(),
            shopify_store: requested.shopify_store.clone(),
            theme_id: "42".to_owned(),
            theme_name: "Target Theme".to_owned(),
            expected_name: String::new(),
            role: "unpublished".to_owned(),
            connected_branch: requested.expected_connected_branch.clone(),
            binding_matched: false,
            preview_url: "https://example.myshopify.com?preview_theme_id=42".to_owned(),
            editor_url: "https://example.myshopify.com/admin/themes/42/editor".to_owned(),
        }),
        binding_matched: false,
        readback_paths: Vec::new(),
        steps,
        remote_write: true,
        requires_confirm: true,
        live_write: false,
        publish_invoked: false,
        cannot_claim: vec!["remote evidence is incomplete".to_owned()],
        deploy_ref: SHA_A.to_owned(),
        remote_deploy_ref: SHA_A.to_owned(),
        connected_head_before: String::new(),
        run_id: "execution-contract".to_owned(),
    }
}

fn exact_claim_plan(steps: Vec<Step>) -> Plan {
    let mut configured = plan(steps);
    configured.cannot_claim = INITIAL_CANNOT_CLAIM
        .into_iter()
        .map(str::to_owned)
        .collect();
    configured
}

fn claims(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn pushed_readback_incomplete_claims() -> Vec<String> {
    claims(&[
        CONNECTOR_READBACK_LIMITATION,
        PUBLISH_LIMITATION,
        ROLLOUT_LIMITATION,
        BINDING_LIMITATION,
        FINALIZATION_LIMITATION,
        RUNTIME_ROOT_LIMITATION,
    ])
}

fn push_verification_incomplete_claims() -> Vec<String> {
    let mut expected = vec![PUSH_VERIFICATION_LIMITATION.to_owned()];
    expected.extend(pushed_readback_incomplete_claims());
    expected
}

fn passed_claims(content_changed: bool) -> Vec<String> {
    let mut expected = vec![THEME_CHECK_NONE_LIMITATION.to_owned()];
    if !content_changed {
        expected.push(NO_CONTENT_LIMITATION.to_owned());
    }
    expected.extend(claims(&[
        PUBLISH_LIMITATION,
        ROLLOUT_LIMITATION,
        BINDING_LIMITATION,
        FINALIZATION_LIMITATION,
        RUNTIME_ROOT_LIMITATION,
    ]));
    expected
}

fn post_theme_check_failure_claims(content_changed: bool) -> Vec<String> {
    let mut expected = Vec::new();
    if !content_changed {
        expected.push(NO_CONTENT_LIMITATION.to_owned());
    }
    expected.extend(claims(&[
        POST_THEME_CHECK_LIMITATION,
        ARTIFACT_REACHABILITY_THEME_CHECK_LIMITATION,
        PUBLISH_LIMITATION,
        ROLLOUT_LIMITATION,
        BINDING_LIMITATION,
        FINALIZATION_LIMITATION,
        RUNTIME_ROOT_LIMITATION,
    ]));
    expected
}

fn step(id: StepId, remote_write: bool) -> Step {
    Step {
        id,
        command: vec!["synthetic-command".to_owned(), id.to_string()],
        remote_write,
        required: true,
        summary: "planned summary".to_owned(),
        status: None,
        evidence: None,
    }
}

#[test]
fn theme_check_limitations_are_retained_on_failure_before_the_executor_returns() {
    let mut configured = exact_claim_plan(vec![step(StepId::ThemeCheck, false)]);
    configured.theme_check_mode = ThemeCheckMode::Post;
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_A.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "Theme Check failed during parser validation".to_owned(),
                evidence: Some(serde_json::json!({
                    "failure_phase": "text-parse",
                    "process_category": "validation",
                })),
                cannot_claim: vec![
                    "untrusted open-ended limitation".to_owned(),
                    THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned(),
                ],
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::new("synthetic Theme Check failure")),
        )]),
    };

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert!(outcome.error.is_some());
    assert_eq!(outcome.report.theme_check_status, ThemeCheckStatus::Failed);
    let mut expected = INITIAL_CANNOT_CLAIM
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    expected.push(THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned());
    assert_eq!(outcome.report.cannot_claim, expected);
    assert_eq!(
        outcome.report.steps[0].summary,
        "step theme-check failed during text-parse"
    );
}

#[test]
fn new_report_has_exact_struct_order_initial_status_and_pending_step_projection() {
    let report = new_execution_report(
        plan(vec![
            step(StepId::DeployBranchSync, false),
            step(StepId::Push, true),
        ]),
        SHA_A,
    );
    assert_eq!(report.status, ExecutionStatus::Incomplete);
    assert_eq!(report.deployment_status, DeploymentStatus::NotStarted);
    assert_eq!(report.theme_check_status, ThemeCheckStatus::NotRequested);
    assert!(
        report
            .steps
            .iter()
            .all(|step| step.status == Some(StepStatus::Pending))
    );
    let encoded = encode_struct(&report).expect("encode execution report");
    let keys = [
        "\n  \"schema_version\"",
        "\n  \"stage\"",
        "\n  \"status\"",
        "\n  \"deployment_status\"",
        "\n  \"theme_check_status\"",
        "\n  \"plan\"",
        "\n  \"source_commit_before\"",
        "\n  \"source_commit_after\"",
        "\n  \"steps\"",
        "\n  \"cannot_claim\"",
    ];
    let offsets = keys
        .iter()
        .map(|key| encoded.find(key).expect("report field"))
        .collect::<Vec<_>>();
    assert!(offsets.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(!encoded.contains("connected_origin"));
    assert!(!encoded.contains("synthetic@example.invalid"));
}

#[test]
fn validation_failure_uses_safe_source_projection_skips_every_step_and_reads_source_after() {
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([
            Err(ExecutionError::new("source observation unavailable")),
            Ok(SHA_B.to_owned()),
        ]),
        validation: Some(Err(ExecutionError::with_exit_code(
            "connected validation failed",
            Some(23),
        ))),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::new(),
    };
    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::DeployBranchSync, false),
            step(StepId::Artifact, false),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.error.expect("validation error").exit_code(), 23);
    assert_eq!(
        adapter.events,
        ["source-commit", "validate-execution", "source-commit"]
    );
    assert_eq!(
        outcome.report.source_commit_before,
        "<unavailable-or-noncanonical>"
    );
    assert_eq!(outcome.report.source_commit_after, SHA_B);
    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::NotStarted
    );
    assert!(
        outcome
            .report
            .steps
            .iter()
            .all(|step| step.status == Some(StepStatus::Skipped))
    );
}

#[test]
fn source_after_error_or_empty_falls_back_to_the_unprojected_before_identity() {
    for after in [
        Err(ExecutionError::new("after source observation failed")),
        Ok(String::new()),
    ] {
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), after]),
            validation: Some(Err(ExecutionError::new("synthetic validation stop"))),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::new(),
        };

        let outcome = execute_with_adapter(plan(Vec::new()), &mut adapter);

        assert_eq!(
            adapter.events,
            ["source-commit", "validate-execution", "source-commit"]
        );
        assert_eq!(outcome.report.source_commit_before, SHA_A);
        assert_eq!(outcome.report.source_commit_after, SHA_A);
    }
}

#[test]
fn unresolved_target_stops_after_validation_without_the_source_after_call() {
    let mut unresolved = plan(vec![step(StepId::DeployBranchSync, false)]);
    unresolved.target = None;
    unresolved.target_resolution.status = ResolutionStatus::TargetMissing;
    unresolved.target_resolution.summary = "target theme was not found".to_owned();
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::new(),
    };
    let outcome = execute_with_adapter(unresolved, &mut adapter);

    assert_eq!(adapter.events, ["source-commit", "validate-execution"]);
    assert_eq!(outcome.report.source_commit_before, SHA_A);
    assert_eq!(outcome.report.source_commit_after, SHA_A);
    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert!(
        outcome
            .report
            .stop_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("target resolution failed"))
    );
}

#[test]
fn push_without_governed_commit_stops_before_prechecks_step_child_and_source_after() {
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::new(),
    };

    let outcome = execute_with_adapter(plan(vec![step(StepId::Push, true)]), &mut adapter);

    assert_eq!(adapter.events, ["source-commit", "validate-execution"]);
    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::NotStarted
    );
    assert_eq!(outcome.report.source_commit_before, SHA_A);
    assert_eq!(outcome.report.source_commit_after, SHA_A);
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::NotStarted
    );
    assert_eq!(
        outcome.report.steps[0].summary,
        "step push failed during command-binding"
    );
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "command-binding",
            "process_category": "validation",
        }))
    );
}

#[test]
fn ordinary_step_failure_preserves_result_evidence_summary_exit_and_serial_stop_order() {
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "step deploy-branch-sync failed during pull".to_owned(),
                evidence: Some(serde_json::json!({
                    "local_head_before": SHA_A,
                    "remote_head_after_pull": SHA_A,
                    "pull_command": ["synthetic-untrusted-command"],
                    "non_interactive": true,
                    "pull_status": "failed",
                    "remote_head_status": "resolved",
                    "conflict_paths": [],
                    "conflict_paths_withheld": false,
                    "failure_phase": "pull",
                    "process_category": "nonzero",
                    "exit_status": 17
                })),
                connected_head_before: Some(SHA_A.to_owned()),
                remote_deploy_ref: Some(SHA_A.to_owned()),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::with_exit_code(
                "native sync failed",
                Some(17),
            )),
        )]),
    };
    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::DeployBranchSync, false),
            step(StepId::Artifact, false),
        ]),
        &mut adapter,
    );

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:deploy-branch-sync",
            "source-commit",
        ]
    );
    assert_eq!(outcome.error.expect("step error").exit_code(), 17);
    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Failed);
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Failed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Skipped));
    assert_eq!(
        outcome.report.steps[0].summary,
        "step deploy-branch-sync failed during pull"
    );
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "local_head_before": SHA_A,
            "remote_head_after_pull": SHA_A,
            "pull_command": [
                "git",
                "-C",
                "/synthetic/connected",
                "pull",
                "--no-rebase",
                "--no-edit",
                "origin",
                "deploy/main/store/default"
            ],
            "non_interactive": true,
            "pull_status": "failed",
            "remote_head_status": "resolved",
            "conflict_paths": [],
            "conflict_paths_withheld": false,
            "failure_phase": "pull",
            "process_category": "nonzero",
            "exit_status": 17
        }))
    );
    assert_eq!(outcome.report.source_commit_after, SHA_B);
}

#[test]
fn attempted_connected_network_child_appends_the_origin_sample_limitation_once() {
    const LIMITATION: &str =
        "connected origin identity samples do not bind subsequent Git network children";
    for initially_present in [false, true] {
        let mut configured = plan(vec![step(StepId::DeployBranchSync, false)]);
        if initially_present {
            configured.cannot_claim.push(LIMITATION.to_owned());
        }
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::from([(
                ExecutionStepResult {
                    summary: "step deploy-branch-sync failed during pull".to_owned(),
                    evidence: Some(serde_json::json!({
                        "failure_phase": "pull",
                        "process_category": "nonzero"
                    })),
                    connected_network_attempted: true,
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::new("native sync failed")),
            )]),
        };

        let outcome = execute_with_adapter(configured, &mut adapter);

        assert_eq!(
            outcome
                .report
                .cannot_claim
                .iter()
                .filter(|claim| claim.as_str() == LIMITATION)
                .count(),
            1,
            "initially_present={initially_present}"
        );
    }
}

#[test]
fn attempted_commit_availability_fetch_appends_the_residue_limitation_once_after_origin_sample() {
    const ORIGIN_LIMITATION: &str =
        "connected origin identity samples do not bind subsequent Git network children";
    const RESIDUE_LIMITATION: &str = "source object database may retain objects from local commit-availability fetch after failure";
    for initially_present in [false, true] {
        let mut configured = plan(vec![step(StepId::DeployBranchSync, false)]);
        if initially_present {
            configured.cannot_claim.push(RESIDUE_LIMITATION.to_owned());
        }
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::from([(
                ExecutionStepResult {
                    summary: "step deploy-branch-sync failed during commit-availability".to_owned(),
                    evidence: Some(serde_json::json!({
                        "failure_phase": "commit-availability",
                        "process_category": "nonzero"
                    })),
                    connected_network_attempted: true,
                    commit_availability_fetch_attempted: true,
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::new("local object transfer failed")),
            )]),
        };

        let outcome = execute_with_adapter(configured, &mut adapter);

        assert_eq!(
            outcome
                .report
                .cannot_claim
                .iter()
                .filter(|claim| claim.as_str() == RESIDUE_LIMITATION)
                .count(),
            1,
            "initially_present={initially_present}"
        );
        if !initially_present {
            let origin = outcome
                .report
                .cannot_claim
                .iter()
                .position(|claim| claim == ORIGIN_LIMITATION)
                .expect("origin sampling limitation");
            let residue = outcome
                .report
                .cannot_claim
                .iter()
                .position(|claim| claim == RESIDUE_LIMITATION)
                .expect("object residue limitation");
            assert!(origin < residue);
        }
    }
}

#[test]
fn successful_steps_without_commit_push_readback_evidence_remain_incomplete() {
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_A.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "local sync completed".to_owned(),
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };
    let outcome = execute_with_adapter(
        plan(vec![step(StepId::DeployBranchSync, false)]),
        &mut adapter,
    );

    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert_eq!(
        outcome.report.stop_reason.as_deref(),
        Some("deploy execution completed without full commit/push/readback evidence")
    );
    assert!(outcome.error.is_some());
}

#[test]
fn empty_m0_ignores_untrusted_l0_d0_and_continues_to_the_next_step() {
    let configured = plan(vec![
        step(StepId::DeployBranchSync, false),
        step(StepId::Artifact, false),
    ]);
    let frozen_l0 = configured.connected_head_before.clone();
    let frozen_d0 = configured.remote_deploy_ref.clone();
    let frozen_m0 = configured.deploy_ref.clone();
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    summary: "Connected deploy branch synchronization completed (local-ahead)"
                        .to_owned(),
                    connected_head_before: Some("untrusted-l0".to_owned()),
                    remote_deploy_ref: Some("untrusted-d0".to_owned()),
                    deploy_ref: None,
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    summary: "step artifact failed during command".to_owned(),
                    evidence: Some(serde_json::json!({
                        "failure_phase": "command",
                        "process_category": "start",
                    })),
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::new("synthetic artifact stop")),
            ),
        ]),
    };

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:deploy-branch-sync",
            "step:artifact",
            "source-commit",
        ]
    );
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Failed));
    assert_eq!(outcome.report.plan.connected_head_before, frozen_l0);
    assert_eq!(outcome.report.plan.remote_deploy_ref, frozen_d0);
    assert_eq!(outcome.report.plan.deploy_ref, frozen_m0);
    assert_eq!(outcome.report.source_commit_after, SHA_B);
}

#[test]
fn sync_result_requires_complete_canonical_l0_d0_m0_before_next_step() {
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "partial sync result".to_owned(),
                connected_head_before: Some(SHA_A.to_owned()),
                remote_deploy_ref: None,
                deploy_ref: Some(SHA_B.to_owned()),
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::DeployBranchSync, false),
            step(StepId::Artifact, false),
        ]),
        &mut adapter,
    );

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:deploy-branch-sync",
        ]
    );
    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Failed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Skipped));
    assert_eq!(
        outcome.report.stop_reason.as_deref(),
        Some("deploy branch sync returned incomplete L0/D0/M0 identities")
    );
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "result-identity",
            "process_category": "validation"
        }))
    );
}

#[test]
fn malformed_nonempty_m0_discards_sync_success_evidence_and_stops_before_artifact_or_source_after()
{
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "untrusted sync success summary".to_owned(),
                evidence: Some(serde_json::json!({
                    "sync_mode": "merge",
                    "post_pull_validation": "passed"
                })),
                connected_head_before: Some(SHA_A.to_owned()),
                remote_deploy_ref: Some(SHA_B.to_owned()),
                deploy_ref: Some("malformed-nonempty-m0".to_owned()),
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::DeployBranchSync, false),
            step(StepId::Artifact, false),
        ]),
        &mut adapter,
    );

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:deploy-branch-sync"
        ]
    );
    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Failed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Skipped));
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "result-identity",
            "process_category": "validation"
        }))
    );
    assert_eq!(outcome.report.source_commit_after, SHA_A);
    let encoded = encode_struct(&outcome.report).expect("encode result-identity report");
    assert!(!encoded.contains("sync_mode"));
    assert!(!encoded.contains("post_pull_validation"));
    assert!(!encoded.contains("untrusted sync success summary"));
}

#[test]
fn successful_sync_rewrites_lineage_parent_and_readback_base_in_plan_and_report() {
    let mut lineage = step(StepId::ArtifactLineageMerge, false);
    lineage.command = vec![
        "shopify-theme-composer".to_owned(),
        "deploy-lineage".to_owned(),
        "--expected-parent".to_owned(),
        "stale-parent".to_owned(),
        "--readback-base".to_owned(),
        "stale-base".to_owned(),
    ];
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_A.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(())]),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    summary: "Connected deploy branch synchronization completed (merge)".to_owned(),
                    evidence: Some(serde_json::json!({
                        "local_head_before": SHA_A,
                        "remote_head_after_pull": SHA_A,
                        "pull_command": [
                            "git", "-C", "/synthetic/connected", "pull", "--no-rebase",
                            "--no-edit", "origin", "deploy/main/store/default"
                        ],
                        "non_interactive": true,
                        "pull_status": "succeeded",
                        "remote_head_status": "resolved",
                        "connected_head_after_pull": SHA_B,
                        "post_pull_validation": "passed",
                        "sync_mode": "merge",
                        "source_fetch_status": "succeeded",
                        "source_remote_head": SHA_A,
                        "remote_cas_head": SHA_A,
                    })),
                    connected_head_before: Some(SHA_A.to_owned()),
                    remote_deploy_ref: Some(SHA_A.to_owned()),
                    deploy_ref: Some(SHA_B.to_owned()),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    summary: "step artifact-lineage-merge failed during command".to_owned(),
                    evidence: Some(serde_json::json!({
                        "failure_phase": "command",
                        "process_category": "validation"
                    })),
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::new("synthetic lineage stop")),
            ),
        ]),
    };

    let outcome = execute_with_adapter(
        plan(vec![step(StepId::DeployBranchSync, false), lineage]),
        &mut adapter,
    );

    let expected = [
        "shopify-theme-composer",
        "deploy-lineage",
        "--expected-parent",
        SHA_B,
        "--readback-base",
        SHA_A,
    ];
    assert_eq!(outcome.report.plan.steps[1].command, expected);
    assert_eq!(outcome.report.steps[1].command, expected);
    assert_eq!(outcome.report.plan.deploy_ref, SHA_B);
    assert_eq!(outcome.report.plan.remote_deploy_ref, SHA_A);
}

#[test]
fn lineage_failure_projects_only_typed_residue_limitations_into_the_final_report() {
    let artifact = artifact_report();
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(())]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    summary: "untrusted artifact summary".to_owned(),
                    artifact_report: Some(artifact.clone()),
                    evidence: Some(artifact_evidence(&artifact)),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    summary: "untrusted lineage failure summary".to_owned(),
                    evidence: Some(serde_json::json!({
                        "failure_phase": "command",
                        "process_category": "validation"
                    })),
                    cannot_claim: vec![
                        LINEAGE_ROLLBACK_LIMITATION.to_owned(),
                        "untrusted lineage limitation".to_owned(),
                        LINEAGE_TEMP_CLEANUP_LIMITATION.to_owned(),
                        LINEAGE_ROLLBACK_LIMITATION.to_owned(),
                    ],
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::new("synthetic lineage stop")),
            ),
        ]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
        ]),
        &mut adapter,
    );

    let mut expected_claims = INITIAL_CANNOT_CLAIM
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    expected_claims.extend([
        LINEAGE_ROLLBACK_LIMITATION.to_owned(),
        LINEAGE_TEMP_CLEANUP_LIMITATION.to_owned(),
    ]);
    assert_eq!(outcome.report.cannot_claim, expected_claims);
    assert_eq!(
        outcome.report.steps[1].summary,
        "step artifact-lineage-merge failed during command"
    );
}

#[test]
fn artifact_missing_structured_result_preserves_only_allowlisted_result_evidence() {
    let report = artifact_report();
    let mut returned_evidence = artifact_evidence(&report);
    returned_evidence
        .as_object_mut()
        .expect("artifact evidence object")
        .insert(
            "untrusted_output".to_owned(),
            serde_json::Value::String("synthetic-secret-sentinel".to_owned()),
        );
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "untrusted child summary".to_owned(),
                evidence: Some(returned_evidence),
                artifact_report: None,
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
        ]),
        &mut adapter,
    );

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:artifact",
            "source-commit",
        ]
    );
    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Failed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Skipped));
    assert_eq!(
        outcome.report.steps[0].summary,
        "step artifact failed during structured-result"
    );
    let mut expected = artifact_evidence(&report);
    let expected = expected.as_object_mut().expect("artifact evidence object");
    expected.insert(
        "failure_phase".to_owned(),
        serde_json::Value::String("structured-result".to_owned()),
    );
    expected.insert(
        "process_category".to_owned(),
        serde_json::Value::String("validation".to_owned()),
    );
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::Value::Object(expected.clone()))
    );
    assert_eq!(outcome.report.source_commit_after, SHA_B);
    let encoded = encode_struct(&outcome.report).expect("encode report");
    assert!(!encoded.contains("synthetic-secret-sentinel"));
    assert!(!encoded.contains("untrusted child summary"));
}

#[test]
fn artifact_post_result_failure_rejects_partial_or_wrong_typed_domain_evidence() {
    for mutation in [
        "missing-artifact-published",
        "missing-artifact-root",
        "missing-deliverable",
        "missing-evaluation-ref",
        "missing-evaluation-sha",
        "wrong-artifact-published",
        "credential-evaluation-ref",
    ] {
        let report = artifact_report();
        let mut evidence = artifact_evidence(&report);
        let evidence_object = evidence.as_object_mut().expect("artifact evidence object");
        match mutation {
            "missing-artifact-published" => {
                evidence_object.remove("artifact_published");
            }
            "missing-artifact-root" => {
                evidence_object.remove("artifact_root_sha256");
            }
            "missing-deliverable" => {
                evidence_object.remove("deliverable");
            }
            "missing-evaluation-ref" => {
                evidence_object.remove("evaluation_ref");
            }
            "missing-evaluation-sha" => {
                evidence_object.remove("evaluation_sha256");
            }
            "wrong-artifact-published" => {
                evidence_object.insert(
                    "artifact_published".to_owned(),
                    serde_json::json!("wrong-type"),
                );
            }
            "credential-evaluation-ref" => {
                evidence_object.insert(
                    "evaluation_ref".to_owned(),
                    serde_json::json!("synthetic-credential-sentinel"),
                );
            }
            _ => unreachable!("closed artifact evidence matrix"),
        }
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::from([(
                ExecutionStepResult {
                    evidence: Some(evidence),
                    ..ExecutionStepResult::default()
                },
                None,
            )]),
        };

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![step(StepId::Artifact, false)]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.steps[0].evidence,
            Some(serde_json::json!({
                "failure_phase": "structured-result",
                "process_category": "validation",
            })),
            "{mutation}"
        );
        assert!(
            !encode_struct(&outcome.report)
                .expect("encode artifact projection failure")
                .contains("synthetic-credential-sentinel"),
            "{mutation}"
        );
    }

    let report = artifact_report();
    let mut evidence = artifact_evidence(&report);
    evidence
        .as_object_mut()
        .expect("artifact evidence object")
        .remove("evaluation_sha256");
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::from([Err(ExecutionError::with_exit_code(
            "artifact governance changed after child completion",
            Some(23),
        ))]),
        steps: VecDeque::from([(
            ExecutionStepResult {
                evidence: Some(evidence),
                artifact_report: Some(report),
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![step(StepId::Artifact, false)]),
        &mut adapter,
    );

    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "exit_status": 23,
            "failure_phase": "structured-result",
            "process_category": "validation",
        }))
    );
    let error = outcome.error.expect("artifact projection failure");
    assert_eq!(error.observed_exit_code(), Some(23));
    assert_eq!(error.exit_code(), 23);
}

#[test]
fn artifact_second_governance_failure_keeps_typed_prefix_and_stops_serially() {
    let report = artifact_report();
    let mut returned_evidence = artifact_evidence(&report);
    returned_evidence
        .as_object_mut()
        .expect("artifact evidence object")
        .insert(
            "arbitrary_child_field".to_owned(),
            serde_json::Value::String("synthetic-secret-sentinel".to_owned()),
        );
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::from([Err(ExecutionError::new(
            "artifact governance changed after child completion",
        ))]),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "Deploy artifact governance validated".to_owned(),
                evidence: Some(returned_evidence),
                artifact_report: Some(report.clone()),
                runtime_report_reader_attempted: true,
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
        ]),
        &mut adapter,
    );

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:artifact",
            "validate-artifact-report",
            "source-commit",
        ]
    );
    assert_eq!(
        outcome.report.steps[0].summary,
        "step artifact failed during governance-validation"
    );
    let evidence = outcome.report.steps[0]
        .evidence
        .as_ref()
        .and_then(serde_json::Value::as_object)
        .expect("artifact failure evidence");
    assert_eq!(evidence.len(), 7);
    for (key, value) in artifact_evidence(&report)
        .as_object()
        .expect("expected artifact evidence")
    {
        assert_eq!(evidence.get(key), Some(value), "key={key}");
    }
    assert_eq!(
        evidence
            .get("failure_phase")
            .and_then(|value| value.as_str()),
        Some("governance-validation")
    );
    assert_eq!(
        evidence
            .get("process_category")
            .and_then(|value| value.as_str()),
        Some("validation")
    );
    assert_eq!(outcome.report.source_commit_after, SHA_B);
    assert_eq!(
        &outcome.report.cannot_claim[outcome.report.cannot_claim.len() - 2..],
        [
            "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
            "runtime step report final read is not identity-bound to prior artifact validation",
        ]
    );
    assert!(
        !encode_struct(&outcome.report)
            .expect("encode governance failure report")
            .contains("synthetic-secret-sentinel")
    );
}

#[test]
fn artifact_success_derives_exact_evidence_from_typed_report() {
    let report = artifact_report();
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::from([Ok(())]),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "untrusted success summary".to_owned(),
                evidence: Some(serde_json::json!({
                    "artifact_published": false,
                    "output": "synthetic-secret-sentinel",
                })),
                artifact_report: Some(report.clone()),
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(plan(vec![step(StepId::Artifact, false)]), &mut adapter);

    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Passed));
    assert_eq!(
        outcome.report.steps[0].summary,
        "Deploy artifact governance validated"
    );
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(artifact_evidence(&report))
    );
    assert_eq!(outcome.report.source_commit_after, SHA_B);
    let encoded = encode_struct(&outcome.report).expect("encode report");
    assert!(!encoded.contains("synthetic-secret-sentinel"));
    assert!(!encoded.contains("untrusted success summary"));
}

#[test]
fn lineage_prechecks_stop_in_source_then_artifact_authority_order() {
    let mut source_failure = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Err(ExecutionError::with_exit_code(
            "fresh source gate unavailable",
            Some(23),
        ))]),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::new(),
    };
    let source_outcome = execute_with_adapter(
        plan(vec![step(StepId::ArtifactLineageMerge, false)]),
        &mut source_failure,
    );
    assert_eq!(
        source_failure.events,
        [
            "source-commit",
            "validate-execution",
            "revalidate-source-branch",
            "source-commit",
        ]
    );
    assert_eq!(
        source_outcome.report.steps[0].summary,
        "step artifact-lineage-merge failed during source-revalidation"
    );
    assert_eq!(
        source_outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "exit_status": 23,
            "failure_phase": "source-revalidation",
            "process_category": "validation",
        }))
    );
    assert_eq!(source_outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(
        source_outcome.report.deployment_status,
        DeploymentStatus::NotStarted
    );

    let mut artifact_missing = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(())]),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::new(),
    };
    let artifact_outcome = execute_with_adapter(
        plan(vec![step(StepId::ArtifactLineageMerge, false)]),
        &mut artifact_missing,
    );
    assert_eq!(
        artifact_missing.events,
        [
            "source-commit",
            "validate-execution",
            "revalidate-source-branch",
            "source-commit",
        ]
    );
    assert_eq!(
        artifact_outcome.report.steps[0].summary,
        "step artifact-lineage-merge failed during artifact-authority"
    );
    assert_eq!(
        artifact_outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "artifact-authority",
            "process_category": "validation",
        }))
    );
    assert_eq!(artifact_outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(
        artifact_outcome.report.deployment_status,
        DeploymentStatus::NotStarted
    );
}

#[test]
fn validation_failure_omits_nonpositive_exit_status_but_keeps_global_fallback() {
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Err(ExecutionError::with_exit_code(
            "source revalidation ended without a positive status",
            Some(-1),
        ))]),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::new(),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![step(StepId::ArtifactLineageMerge, false)]),
        &mut adapter,
    );

    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "source-revalidation",
            "process_category": "validation",
        }))
    );
    let error = outcome.error.expect("source precheck failure");
    assert_eq!(error.observed_exit_code(), Some(-1));
    assert_eq!(error.exit_code(), 1);
}

#[test]
fn lineage_success_projects_typed_commits_and_updates_readback_authority() {
    let artifact = artifact_report();
    let lineage = lineage_report();
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(())]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    summary: "child artifact summary".to_owned(),
                    evidence: Some(artifact_evidence(&artifact)),
                    artifact_report: Some(artifact),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    summary: "untrusted lineage summary".to_owned(),
                    evidence: Some(serde_json::json!({
                        "output": "synthetic-secret-sentinel",
                    })),
                    lineage_report: Some(lineage.clone()),
                    deploy_commit: lineage.deploy_commit.clone(),
                    artifact_commit: lineage.artifact_commit.clone(),
                    lineage_commit: lineage.lineage_commit.clone(),
                    lineage_outcome: lineage.outcome,
                    readback_paths: lineage.readback_paths.clone().unwrap_or_default(),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
        ]),
    };

    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
        ]),
        &mut adapter,
    );

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:artifact",
            "validate-artifact-report",
            "revalidate-source-branch",
            "validate-artifact-report",
            "step:artifact-lineage-merge",
            "source-commit",
        ]
    );
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Passed));
    assert_eq!(
        outcome.report.steps[1].summary,
        "Governed artifact lineage validated"
    );
    assert_eq!(
        outcome.report.deploy_commit.as_deref(),
        lineage.deploy_commit.as_deref()
    );
    assert_eq!(outcome.report.plan.readback_paths, ["layout/theme.liquid"]);
    assert_eq!(
        outcome.report.steps[1].evidence,
        Some(serde_json::json!({
            "artifact_commit": "cccccccccccccccccccccccccccccccccccccccc",
            "artifact_root_sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "deploy_commit": "dddddddddddddddddddddddddddddddddddddddd",
            "lineage_commit": "dddddddddddddddddddddddddddddddddddddddd",
            "outcome": "merged",
            "parent_commit": SHA_A,
            "readback_base": SHA_A,
            "readback_paths": ["layout/theme.liquid"],
            "readback_paths_withheld": false,
            "source_commit": SHA_A,
        }))
    );
    let encoded = encode_struct(&outcome.report).expect("encode report");
    assert!(!encoded.contains("synthetic-secret-sentinel"));
    assert!(!encoded.contains("untrusted lineage summary"));
}

#[test]
fn push_runs_source_target_artifact_prechecks_and_accepts_only_typed_success() {
    let artifact = artifact_report();
    let lineage = lineage_report();
    let deploy_commit = lineage
        .deploy_commit
        .clone()
        .expect("synthetic lineage deploy commit");
    let branch = "deploy/main/store/default";
    let pushed_ref = format!("origin/{branch}");
    let push_report = PushSuccessReport {
        deploy_commit: deploy_commit.clone(),
        deploy_content_changed: true,
        deploy_delta_path_count: 1,
        deploy_delta_paths: vec!["layout/theme.liquid".to_owned()],
        deploy_delta_paths_withheld: false,
        push_result: PushResultKind::Updated,
        remote_sha: deploy_commit.clone(),
        pushed_ref: pushed_ref.clone(),
    };
    let expected_command =
        format!("git|-C|/synthetic/connected|push|origin|{deploy_commit}:refs/heads/{branch}");
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(()), Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(()), Ok(())]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    artifact_report: Some(artifact.clone()),
                    evidence: Some(artifact_evidence(&artifact)),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    lineage_report: Some(lineage.clone()),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    summary: "untrusted push summary".to_owned(),
                    evidence: Some(serde_json::json!({
                        "output": "synthetic-push-secret",
                    })),
                    push_report: Some(push_report.clone()),
                    pushed_ref: Some(pushed_ref.clone()),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
        ]),
    };

    let outcome = execute_with_adapter(
        plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
        ]),
        &mut adapter,
    );

    assert_eq!(
        adapter.events,
        [
            "source-commit",
            "validate-execution",
            "step:artifact",
            "validate-artifact-report",
            "revalidate-source-branch",
            "validate-artifact-report",
            "step:artifact-lineage-merge",
            "revalidate-source-branch",
            "revalidate-target",
            "validate-artifact-report",
            &format!("step:push:{expected_command}"),
            "source-commit",
        ]
    );
    assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Passed));
    assert_eq!(
        outcome.report.steps[2].summary,
        "Deploy branch push and post-push remote-ref verification passed"
    );
    assert_eq!(
        outcome.report.steps[2].evidence,
        Some(push_report.evidence())
    );
    assert_eq!(
        outcome.report.pushed_ref.as_deref(),
        Some(pushed_ref.as_str())
    );
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Pushed);
    let encoded = encode_struct(&outcome.report).expect("encode push report");
    assert!(!encoded.contains("synthetic-push-secret"));
    assert!(!encoded.contains("untrusted push summary"));
}

#[test]
fn push_artifact_precheck_failure_keeps_remote_delivery_not_started() {
    let artifact = artifact_report();
    let lineage = lineage_report();
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(()), Ok(())]),
        artifact_validations: VecDeque::from([
            Ok(()),
            Ok(()),
            Err(ExecutionError::new("artifact authority drifted")),
        ]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    artifact_report: Some(artifact.clone()),
                    evidence: Some(artifact_evidence(&artifact)),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    lineage_report: Some(lineage),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
        ]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::NotStarted
    );
    assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[2].summary,
        "step push failed during artifact-authority"
    );
    assert!(
        !adapter
            .events
            .iter()
            .any(|event| event.starts_with("step:push"))
    );
}

#[test]
fn push_success_without_a_typed_binding_is_incomplete_and_remote_failed() {
    let artifact = artifact_report();
    let lineage = lineage_report();
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(()), Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(()), Ok(())]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    artifact_report: Some(artifact.clone()),
                    evidence: Some(artifact_evidence(&artifact)),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    lineage_report: Some(lineage),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (ExecutionStepResult::default(), None),
        ]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Failed);
    assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[2].summary,
        "step push failed during post-push-remote-binding"
    );
    assert!(outcome.report.pushed_ref.is_none());
}

fn complete_delivery_adapter(
    content_changed: bool,
    final_step: Option<(ExecutionStepResult, Option<ExecutionError>)>,
) -> FakeAdapter {
    let artifact = artifact_report();
    let lineage = lineage_report();
    let deploy_commit = lineage
        .deploy_commit
        .clone()
        .expect("synthetic lineage deploy commit");
    let pushed_ref = "origin/deploy/main/store/default".to_owned();
    let push_report = PushSuccessReport {
        deploy_commit,
        deploy_content_changed: content_changed,
        deploy_delta_path_count: usize::from(content_changed),
        deploy_delta_paths: if content_changed {
            vec!["layout/theme.liquid".to_owned()]
        } else {
            Vec::new()
        },
        deploy_delta_paths_withheld: false,
        push_result: PushResultKind::Updated,
        remote_sha: "d".repeat(40),
        pushed_ref: pushed_ref.clone(),
    };
    let mut steps = VecDeque::from([
        (
            ExecutionStepResult {
                artifact_report: Some(artifact.clone()),
                evidence: Some(artifact_evidence(&artifact)),
                ..ExecutionStepResult::default()
            },
            None,
        ),
        (
            ExecutionStepResult {
                lineage_report: Some(lineage),
                ..ExecutionStepResult::default()
            },
            None,
        ),
        (
            ExecutionStepResult {
                push_report: Some(push_report),
                pushed_ref: Some(pushed_ref),
                ..ExecutionStepResult::default()
            },
            None,
        ),
        (
            ExecutionStepResult {
                summary: "Shopify theme readback passed and final remote CAS matched".to_owned(),
                evidence: Some(readback_success_evidence()),
                readback: Some(readback_success_fact()),
                ..ExecutionStepResult::default()
            },
            None,
        ),
    ]);
    if let Some(final_step) = final_step {
        steps.push_back(final_step);
    }
    FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(()), Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(()), Ok(()), Ok(())]),
        steps,
    }
}

#[test]
fn full_delivery_status_matrix_requires_commit_push_and_passed_readback() {
    let mut adapter = complete_delivery_adapter(true, None);
    let configured = plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
    ]);

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.report.status, ExecutionStatus::Passed);
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::ReadbackVerified
    );
    assert_eq!(
        outcome.report.theme_check_status,
        ThemeCheckStatus::NotRequested
    );
    assert_eq!(
        outcome.report.readback.as_ref().unwrap()["status"],
        "passed"
    );
    assert!(!outcome.report.plan.publish_invoked);
    assert!(
        outcome
            .report
            .steps
            .iter()
            .all(|step| step.status == Some(StepStatus::Passed))
    );
}

#[test]
fn requested_theme_check_must_pass_before_the_execution_can_pass() {
    for mode in [ThemeCheckMode::Pre, ThemeCheckMode::Post] {
        let mut adapter = complete_delivery_adapter(true, None);
        let mut configured = exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
        ]);
        configured.theme_check_mode = mode;

        let outcome = execute_with_adapter(configured, &mut adapter);

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{mode:?}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::ReadbackVerified,
            "{mode:?}"
        );
        assert_eq!(
            outcome.report.theme_check_status,
            ThemeCheckStatus::Pending,
            "{mode:?}"
        );
        assert!(outcome.error.is_some(), "{mode:?}");
    }
}

#[test]
fn cannot_claim_base_reduces_from_initial_to_pushed_then_exact_passed_vectors() {
    let mut pushed_adapter = complete_delivery_adapter(true, None);
    let pushed = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
        ]),
        &mut pushed_adapter,
    );
    assert_eq!(pushed.report.status, ExecutionStatus::Incomplete);
    assert_eq!(pushed.report.deployment_status, DeploymentStatus::Pushed);
    assert_eq!(
        pushed.report.cannot_claim,
        pushed_readback_incomplete_claims()
    );

    for content_changed in [true, false] {
        let mut adapter = complete_delivery_adapter(content_changed, None);
        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
                step(StepId::Readback, true),
            ]),
            &mut adapter,
        );

        assert_eq!(outcome.error, None, "content_changed={content_changed}");
        assert_eq!(outcome.report.status, ExecutionStatus::Passed);
        assert_eq!(
            outcome.report.cannot_claim,
            passed_claims(content_changed),
            "content_changed={content_changed}"
        );
    }
}

#[test]
fn live_pre_delivery_passes_only_with_readback_and_retains_unpublished_limits() {
    let mut adapter = complete_delivery_adapter(true, None);
    adapter.steps.insert(
        2,
        (
            ExecutionStepResult {
                summary: "untrusted dynamic Theme Check summary".to_owned(),
                evidence: Some(theme_check_absolute_zero_evidence()),
                cannot_claim: vec![
                    THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM.to_owned(),
                    THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM.to_owned(),
                    THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned(),
                    THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM.to_owned(),
                ],
                ..ExecutionStepResult::default()
            },
            None,
        ),
    );
    adapter.artifact_validations.push_back(Ok(()));
    adapter.steps[4]
        .0
        .readback
        .as_mut()
        .expect("synthetic readback fact")["role"] = serde_json::json!("main");
    let mut configured = exact_claim_plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::ThemeCheck, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Pre;
    configured.live_write = true;
    configured.publish_invoked = false;
    configured.target.as_mut().expect("synthetic target").role = "main".to_owned();

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.report.status, ExecutionStatus::Passed);
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::ReadbackVerified
    );
    assert_eq!(outcome.report.theme_check_status, ThemeCheckStatus::Passed);
    assert!(outcome.report.plan.live_write);
    assert!(!outcome.report.plan.publish_invoked);
    assert_eq!(
        outcome.report.cannot_claim,
        claims(&[
            PUBLISH_LIMITATION,
            ROLLOUT_LIMITATION,
            BINDING_LIMITATION,
            FINALIZATION_LIMITATION,
            RUNTIME_ROOT_LIMITATION,
            THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM,
            THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
            THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
            THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM,
        ])
    );
    assert!(
        outcome
            .report
            .plan
            .steps
            .iter()
            .flat_map(|step| &step.command)
            .all(|argument| argument != "publish")
    );
}

#[test]
fn passed_report_projects_only_closed_limitations_in_actual_first_occurrence_order() {
    let mut adapter = complete_delivery_adapter(
        true,
        Some((
            ExecutionStepResult {
                summary: "untrusted dynamic Theme Check summary".to_owned(),
                evidence: Some(theme_check_absolute_zero_evidence()),
                cannot_claim: vec![
                    THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM.to_owned(),
                    "untrusted Theme Check limitation".to_owned(),
                    THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM.to_owned(),
                    THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM.to_owned(),
                    THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned(),
                    THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM.to_owned(),
                ],
                ..ExecutionStepResult::default()
            },
            None,
        )),
    );
    adapter.steps.push_front((
        ExecutionStepResult {
            connected_network_attempted: true,
            commit_availability_fetch_attempted: true,
            ..ExecutionStepResult::default()
        },
        None,
    ));
    adapter.steps[1].0.runtime_report_reader_attempted = true;
    adapter.steps[2].0.runtime_report_reader_attempted = true;
    adapter.steps[4].0.cannot_claim = vec![
        GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM.to_owned(),
        "untrusted readback limitation".to_owned(),
        TEMP_CLEANUP_CANNOT_CLAIM.to_owned(),
        GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM.to_owned(),
    ];

    let mut configured = exact_claim_plan(vec![
        step(StepId::DeployBranchSync, false),
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
        step(StepId::ThemeCheck, false),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Post;

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(outcome.error, None);
    assert_eq!(outcome.report.status, ExecutionStatus::Passed);
    assert_eq!(outcome.report.theme_check_status, ThemeCheckStatus::Passed);
    assert_eq!(
        outcome.report.cannot_claim,
        claims(&[
            PUBLISH_LIMITATION,
            ROLLOUT_LIMITATION,
            BINDING_LIMITATION,
            FINALIZATION_LIMITATION,
            RUNTIME_ROOT_LIMITATION,
            CONNECTED_ORIGIN_LIMITATION,
            SOURCE_OBJECT_LIMITATION,
            RUNTIME_READER_PREFLIGHT_LIMITATION,
            RUNTIME_READER_FINAL_READ_LIMITATION,
            GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM,
            TEMP_CLEANUP_CANNOT_CLAIM,
            THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM,
            THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
            THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
            THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM,
        ])
    );
}

#[test]
fn post_theme_check_failure_selects_exact_base_then_closed_step_limitations() {
    for content_changed in [true, false] {
        let mut adapter = complete_delivery_adapter(
            content_changed,
            Some((
                ExecutionStepResult {
                    summary: "Theme Check failed during ratchet".to_owned(),
                    cannot_claim: vec![
                        "untrusted open-ended limitation".to_owned(),
                        THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned(),
                        THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned(),
                    ],
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::with_exit_code(
                    "synthetic post Theme Check failure",
                    Some(23),
                )),
            )),
        );
        let mut configured = exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
            step(StepId::ThemeCheck, false),
        ]);
        configured.theme_check_mode = ThemeCheckMode::Post;

        let outcome = execute_with_adapter(configured, &mut adapter);
        let mut expected = post_theme_check_failure_claims(content_changed);
        expected.push(THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned());

        assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::ReadbackVerified
        );
        assert_eq!(outcome.report.cannot_claim, expected);
        assert!(
            !encode_struct(&outcome.report)
                .expect("encode post Theme Check report")
                .contains("untrusted open-ended limitation")
        );
    }
}

#[test]
fn post_theme_check_failure_keeps_readback_fact_but_marks_delivery_incomplete() {
    let mut adapter = complete_delivery_adapter(
        true,
        Some((
            ExecutionStepResult {
                summary: "Theme Check failed during ratchet".to_owned(),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::with_exit_code(
                "synthetic post Theme Check failure",
                Some(23),
            )),
        )),
    );
    let mut configured = plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
        step(StepId::ThemeCheck, false),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Post;

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(
        outcome.error.as_ref().map(ExecutionError::exit_code),
        Some(23)
    );
    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::ReadbackVerified
    );
    assert_eq!(outcome.report.theme_check_status, ThemeCheckStatus::Failed);
    assert_eq!(
        outcome.report.readback.as_ref().unwrap()["status"],
        "passed"
    );
    assert_eq!(
        outcome.report.steps.last().unwrap().status,
        Some(StepStatus::Failed)
    );
}

#[test]
fn pull_polling_failure_drops_attempt_memory_from_the_closed_report_projection() {
    let mut adapter = complete_delivery_adapter(true, None);
    adapter.steps[3] = (
        ExecutionStepResult {
            summary: "step readback failed during pull-polling".to_owned(),
            evidence: Some(serde_json::json!({
                "readback_attempts": 7,
                "failure_phase": "pull-polling",
                "process_category": "timeout",
                "unknown_observation": "untrusted polling memory",
            })),
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::new("synthetic readback polling failure")),
    );

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Pushed);
    assert_eq!(
        outcome.report.steps[3].evidence,
        Some(serde_json::json!({
            "failure_phase": "pull-polling",
            "process_category": "timeout",
        }))
    );
    assert_eq!(
        outcome.report.cannot_claim,
        pushed_readback_incomplete_claims()
    );
}

fn push_failure_adapter(
    evidence: serde_json::Value,
    pushed_ref: Option<String>,
    observed_exit_code: Option<i32>,
) -> FakeAdapter {
    let artifact = artifact_report();
    let lineage = lineage_report();
    FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(()), Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(()), Ok(())]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    artifact_report: Some(artifact.clone()),
                    evidence: Some(artifact_evidence(&artifact)),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    lineage_report: Some(lineage),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    summary: "step push failed during push-command".to_owned(),
                    evidence: Some(evidence),
                    pushed_ref,
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::with_exit_code(
                    "governed exact-ref push failed",
                    observed_exit_code,
                )),
            ),
        ]),
    }
}

fn ambiguous_push_evidence(
    binding_status: &str,
    remote_sha: Option<&str>,
    exit_status: Option<i32>,
) -> serde_json::Value {
    let mut evidence = serde_json::json!({
        "deploy_commit": "dddddddddddddddddddddddddddddddddddddddd",
        "deploy_content_changed": true,
        "deploy_delta_path_count": 1,
        "deploy_delta_paths": ["layout/theme.liquid"],
        "deploy_delta_paths_withheld": false,
        "post_push_verification_stage": "push-command-outcome",
        "post_push_verification_status": "incomplete",
        "push_command_attempted": true,
        "push_command_status": "ambiguous",
        "push_command_succeeded": false,
        "push_result": "updated",
        "remote_binding_readback_attempted": true,
        "remote_binding_status": binding_status,
        "failure_phase": "push-command",
        "process_category": "nonzero",
    });
    if let Some(remote_sha) = remote_sha {
        evidence["remote_sha"] = serde_json::json!(remote_sha);
    }
    if let Some(exit_status) = exit_status.filter(|status| *status > 0) {
        evidence["exit_status"] = serde_json::json!(exit_status);
    }
    evidence
}

#[test]
fn successful_push_with_failed_final_binding_selects_push_verification_base() {
    let expected = serde_json::json!({
        "deploy_commit": "dddddddddddddddddddddddddddddddddddddddd",
        "deploy_content_changed": true,
        "deploy_delta_path_count": 1,
        "deploy_delta_paths": ["layout/theme.liquid"],
        "deploy_delta_paths_withheld": false,
        "post_push_verification_stage": "remote-binding",
        "post_push_verification_status": "failed",
        "push_command_attempted": true,
        "push_command_status": "succeeded",
        "push_command_succeeded": true,
        "push_result": "updated",
        "remote_sha": SHA_A,
        "failure_phase": "post-push-remote-binding",
        "process_category": "validation",
    });
    let mut returned = expected.clone();
    returned["remote_binding_status"] = serde_json::json!("untrusted status");
    returned["unknown_observation"] = serde_json::json!("untrusted push observation");
    let mut adapter = push_failure_adapter(returned, None, None);

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Failed);
    assert_eq!(outcome.report.steps[2].evidence, Some(expected));
    assert_eq!(
        outcome.report.cannot_claim,
        push_verification_incomplete_claims()
    );
}

#[test]
fn direct_exit_push_matrix_preserves_exit_and_closed_report_shape_after_every_readback_outcome() {
    let pushed_ref = "origin/deploy/main/store/default";
    for (
        label,
        binding_status,
        remote_sha,
        observed_exit_code,
        expected_cli_exit,
        expected_pushed_ref,
        expected_deployment,
    ) in [
        (
            "ordinary-confirmed",
            "deploy_merge_confirmed",
            Some("dddddddddddddddddddddddddddddddddddddddd"),
            23,
            23,
            Some(pushed_ref),
            DeploymentStatus::Pushed,
        ),
        (
            "ordinary-mismatch",
            "deploy_merge_not_confirmed",
            Some(SHA_A),
            23,
            23,
            None,
            DeploymentStatus::Failed,
        ),
        (
            "ordinary-readback-failed",
            "readback_failed",
            None,
            23,
            23,
            None,
            DeploymentStatus::Failed,
        ),
        (
            "post-spawn-cancel-confirmed",
            "deploy_merge_confirmed",
            Some("dddddddddddddddddddddddddddddddddddddddd"),
            -1,
            1,
            Some(pushed_ref),
            DeploymentStatus::Pushed,
        ),
    ] {
        let expected =
            ambiguous_push_evidence(binding_status, remote_sha, Some(observed_exit_code));
        let mut returned = expected.clone();
        returned["output"] = serde_json::json!("synthetic-ambiguous-output-secret");
        returned["unknown"] = serde_json::json!("synthetic-unknown-secret");
        let mut adapter = push_failure_adapter(
            returned,
            expected_pushed_ref.map(str::to_owned),
            Some(observed_exit_code),
        );

        let outcome = execute_with_adapter(
            plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.deployment_status, expected_deployment,
            "{label}"
        );
        assert_eq!(
            outcome.report.pushed_ref.as_deref(),
            expected_pushed_ref,
            "{label}"
        );
        assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Failed));
        assert_eq!(outcome.report.steps[2].evidence, Some(expected), "{label}");
        assert_eq!(
            outcome.report.cannot_claim,
            push_verification_incomplete_claims(),
            "{label}"
        );
        let encoded = encode_struct(&outcome.report).expect("encode ambiguous report");
        assert_eq!(
            encoded.matches("synthetic-ambiguous-output-secret").count(),
            0
        );
        assert_eq!(encoded.matches("synthetic-unknown-secret").count(), 0);
        let error = outcome.error.expect("ambiguous push error");
        assert_eq!(error.observed_exit_code(), Some(observed_exit_code));
        assert_eq!(error.exit_code(), expected_cli_exit, "{label}");
    }
}

#[test]
fn incomplete_ambiguous_push_evidence_cannot_confirm_a_remote_write() {
    for missing in [
        "deploy_commit",
        "deploy_content_changed",
        "deploy_delta_path_count",
        "deploy_delta_paths",
        "deploy_delta_paths_withheld",
        "post_push_verification_stage",
        "post_push_verification_status",
        "push_command_attempted",
        "push_command_status",
        "push_command_succeeded",
        "push_result",
        "remote_binding_readback_attempted",
        "remote_binding_status",
        "remote_sha",
    ] {
        let mut returned = ambiguous_push_evidence(
            "deploy_merge_confirmed",
            Some("dddddddddddddddddddddddddddddddddddddddd"),
            Some(23),
        );
        returned
            .as_object_mut()
            .expect("ambiguous push evidence")
            .remove(missing);
        let mut adapter = push_failure_adapter(
            returned,
            Some("origin/deploy/main/store/default".to_owned()),
            Some(23),
        );

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{missing}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Failed,
            "{missing}"
        );
        assert!(outcome.report.pushed_ref.is_none(), "{missing}");
        assert_eq!(
            outcome.report.steps[2].evidence,
            Some(serde_json::json!({
                "exit_status": 23,
                "failure_phase": "push-command",
                "process_category": "nonzero",
            })),
            "{missing}"
        );
        assert_eq!(
            outcome.report.cannot_claim,
            INITIAL_CANNOT_CLAIM
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
            "{missing}"
        );
        let error = outcome.error.expect("ambiguous push failure");
        assert_eq!(error.observed_exit_code(), Some(23), "{missing}");
        assert_eq!(error.exit_code(), 23, "{missing}");
    }
}

#[test]
fn push_failure_evidence_must_match_the_governed_deploy_commit() {
    for (label, mut returned) in [
        (
            "ambiguous-alternate-deploy",
            ambiguous_push_evidence("deploy_merge_not_confirmed", Some(SHA_A), Some(23)),
        ),
        (
            "ambiguous-false-mismatch",
            ambiguous_push_evidence(
                "deploy_merge_not_confirmed",
                Some("dddddddddddddddddddddddddddddddddddddddd"),
                Some(23),
            ),
        ),
        (
            "post-binding-alternate-deploy",
            serde_json::json!({
                "deploy_commit": "dddddddddddddddddddddddddddddddddddddddd",
                "deploy_content_changed": true,
                "deploy_delta_path_count": 1,
                "deploy_delta_paths": ["layout/theme.liquid"],
                "deploy_delta_paths_withheld": false,
                "post_push_verification_stage": "remote-binding",
                "post_push_verification_status": "failed",
                "push_command_attempted": true,
                "push_command_status": "succeeded",
                "push_command_succeeded": true,
                "push_result": "updated",
                "remote_sha": SHA_A,
                "failure_phase": "post-push-remote-binding",
                "process_category": "validation",
                "exit_status": 23,
            }),
        ),
    ] {
        if matches!(
            label,
            "ambiguous-alternate-deploy" | "post-binding-alternate-deploy"
        ) {
            returned["deploy_commit"] = serde_json::json!("e".repeat(40));
        }
        let mut adapter = push_failure_adapter(returned, None, Some(23));

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Failed,
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[2].evidence,
            Some(if label == "ambiguous-false-mismatch" {
                serde_json::json!({
                    "exit_status": 23,
                    "failure_phase": "push-command",
                    "process_category": "nonzero",
                })
            } else {
                serde_json::json!({
                    "failure_phase": "post-push-remote-binding",
                    "process_category": "validation",
                })
            }),
            "{label}"
        );
        let error = outcome.error.expect("push authority projection failure");
        assert_eq!(error.observed_exit_code(), Some(23), "{label}");
        assert_eq!(error.exit_code(), 23, "{label}");
    }
}

#[test]
fn confirmed_ambiguous_push_requires_the_exact_typed_pushed_ref() {
    for (label, pushed_ref) in [
        ("missing", None),
        ("wrong", Some("origin/deploy/main/store/other".to_owned())),
    ] {
        let evidence = ambiguous_push_evidence(
            "deploy_merge_confirmed",
            Some("dddddddddddddddddddddddddddddddddddddddd"),
            Some(23),
        );
        let mut adapter = push_failure_adapter(evidence, pushed_ref, Some(23));

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Failed,
            "{label}"
        );
        assert!(outcome.report.pushed_ref.is_none(), "{label}");
        assert_eq!(
            outcome.report.steps[2].evidence,
            Some(serde_json::json!({
                "failure_phase": "post-push-remote-binding",
                "process_category": "validation",
            })),
            "{label}"
        );
        let error = outcome.error.expect("push typed-ref projection failure");
        assert_eq!(error.observed_exit_code(), Some(23), "{label}");
        assert_eq!(error.exit_code(), 23, "{label}");
    }
}

#[test]
fn ordinary_push_error_matrix_keeps_empty_domain_shape_and_global_exit_fallback() {
    for (label, category, observed_exit_code, expected_cli_exit) in [
        ("missing-start", "start", None, 1),
        ("pre-spawn-cancel", "cancelled", None, 1),
        ("wait-delay", "io", None, 1),
        ("wrapped-exit", "nonzero", Some(23), 23),
    ] {
        let mut returned = serde_json::json!({
            "failure_phase": "push-command",
            "process_category": category,
            "output": "ordinary-child-output-must-remain-memory-only",
            "push_command_status": "ordinary",
            "remote_binding_readback_attempted": true,
            "remote_binding_status": "deploy_merge_confirmed",
        });
        let mut expected = serde_json::json!({
            "failure_phase": "push-command",
            "process_category": category,
        });
        if let Some(exit_status) = observed_exit_code.filter(|status| *status > 0) {
            returned["exit_status"] = serde_json::json!(exit_status);
            expected["exit_status"] = serde_json::json!(exit_status);
        }
        let mut adapter = push_failure_adapter(returned, None, observed_exit_code);

        let outcome = execute_with_adapter(
            plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Failed,
            "{label}"
        );
        assert!(outcome.report.pushed_ref.is_none(), "{label}");
        assert_eq!(outcome.report.steps[2].evidence, Some(expected), "{label}");
        assert_eq!(
            outcome.report.cannot_claim,
            ["remote evidence is incomplete"],
            "{label}"
        );
        let encoded = encode_struct(&outcome.report).expect("encode ordinary push failure");
        assert_eq!(
            encoded
                .matches("ordinary-child-output-must-remain-memory-only")
                .count(),
            0,
            "{label}"
        );
        assert!(
            !encoded.contains("remote_binding_readback_attempted"),
            "{label}"
        );
        let error = outcome.error.expect("ordinary push error");
        assert_eq!(error.observed_exit_code(), observed_exit_code, "{label}");
        assert_eq!(error.exit_code(), expected_cli_exit, "{label}");
    }
}

#[test]
fn missing_failure_phase_is_replaced_by_a_closed_family_projection() {
    let missing_phase = serde_json::json!({
        "process_category": "nonzero",
        "exit_status": 23,
    });
    let mut artifact_adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                evidence: Some(missing_phase.clone()),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::with_exit_code(
                "safe artifact child failure",
                Some(23),
            )),
        )]),
    };
    let artifact = execute_with_adapter(
        exact_claim_plan(vec![step(StepId::Artifact, false)]),
        &mut artifact_adapter,
    );
    assert_eq!(
        artifact.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "command",
            "process_category": "validation",
        }))
    );
    assert_eq!(artifact.error.expect("artifact failure").exit_code(), 23);

    let mut push_adapter = push_failure_adapter(missing_phase.clone(), None, Some(23));
    let push = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
        ]),
        &mut push_adapter,
    );
    assert_eq!(
        push.report.steps[2].evidence,
        Some(serde_json::json!({
            "failure_phase": "command-binding",
            "process_category": "validation",
        }))
    );
    assert_eq!(push.error.expect("push failure").exit_code(), 23);

    let mut readback_adapter = complete_delivery_adapter(true, None);
    readback_adapter.steps[3] = (
        ExecutionStepResult {
            evidence: Some(missing_phase),
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::with_exit_code(
            "safe readback child failure",
            Some(23),
        )),
    );
    let readback = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
        ]),
        &mut readback_adapter,
    );
    assert_eq!(
        readback.report.steps[3].evidence,
        Some(serde_json::json!({
            "failure_phase": "path-authority",
            "process_category": "validation",
        }))
    );
    assert_eq!(readback.error.expect("readback failure").exit_code(), 23);
}

struct GitRunner {
    calls: Vec<ConnectedGitCall>,
    outputs: VecDeque<Result<Vec<u8>, ConnectedProcessError>>,
    sync_calls: Vec<SyncGitCall>,
    sync_outputs: VecDeque<SyncGitOutput>,
}

impl ConnectedGitRunner for GitRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        self.calls.push(call);
        self.outputs.pop_front().expect("one fake Git output")
    }
}

impl SyncGitRunner for GitRunner {
    fn run(&mut self, call: SyncGitCall) -> SyncGitOutput {
        self.sync_calls.push(call);
        self.sync_outputs
            .pop_front()
            .expect("one fake sync Git output")
    }
}

impl PushGitRunner for GitRunner {
    fn run(&mut self, _call: PushGitCall) -> PushGitOutput {
        panic!("this execution fixture must stop before push Git")
    }
}

#[test]
fn system_execution_adapter_preserves_background_validation_then_cancels_artifact_before_spawn() {
    let temporary = tempfile::tempdir().expect("create system execution fixture");
    let project = temporary.path().join("project");
    let connected = temporary.path().join("connected");
    std::fs::create_dir(&project).expect("create project root");
    std::fs::create_dir(&connected).expect("create connected root");
    let mut configured = plan(vec![
        step(StepId::DeployBranchSync, false),
        step(StepId::Artifact, false),
    ]);
    configured.project_root = project.clone();
    configured.connected_root = connected.to_string_lossy().into_owned();
    let url = configured.connected_origin.clone();
    let runner = GitRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            Ok(format!("\u{205f}{SHA_A}\u{3000}").into_bytes()),
            Ok(configured.deploy_branch.as_bytes().to_vec()),
            Ok(Vec::new()),
            Ok(url.clone()),
            Ok(url),
            Ok(SHA_B.as_bytes().to_vec()),
        ]),
        sync_calls: Vec::new(),
        sync_outputs: VecDeque::from([
            SyncGitOutput::success(SHA_A.as_bytes()),
            SyncGitOutput::success(b"Already up to date.\n".as_slice()),
            SyncGitOutput::success(SHA_A.as_bytes()),
            SyncGitOutput::success(SHA_A.as_bytes()),
            SyncGitOutput::success(Vec::new()),
            SyncGitOutput::success(Vec::new()),
            SyncGitOutput::success(configured.deploy_branch.as_bytes()),
            SyncGitOutput::success(Vec::new()),
            SyncGitOutput::success(Vec::new()),
            SyncGitOutput::success(SHA_A.as_bytes()),
            SyncGitOutput::failed(SyncProcessError::Exit(Some(1)), Vec::new()),
            SyncGitOutput::success(Vec::new()),
            SyncGitOutput::success(Vec::new()),
            SyncGitOutput::success(
                format!("{SHA_A}\trefs/heads/{}\n", configured.deploy_branch).into_bytes(),
            ),
        ]),
    };
    let context = ExecutionProcessContext::background();
    context.cancel();
    let mut adapter = SystemExecutionAdapter::with_runners_and_context(
        project.clone(),
        runner,
        SystemExecutionProcessRunner,
        context,
    );

    let outcome = execute_with_adapter(configured, &mut adapter);
    let calls = &adapter.runner().calls;
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[0].root, project);
    assert_eq!(calls[0].family, ConnectedGitFamily::StdoutOutput);
    assert!(calls[0].context.is_cancelled());
    assert!(calls[1..5].iter().all(|call| !call.context.is_cancelled()));
    assert!(calls[5].context.is_cancelled());
    assert_eq!(
        calls[0]
            .arguments
            .iter()
            .map(|value| value.to_string_lossy())
            .collect::<Vec<_>>(),
        ["rev-parse", "HEAD"]
    );
    assert_eq!(
        calls.iter().map(|call| call.family).collect::<Vec<_>>(),
        [
            ConnectedGitFamily::StdoutOutput,
            ConnectedGitFamily::CombinedOutput,
            ConnectedGitFamily::CombinedOutput,
            ConnectedGitFamily::CombinedOutput,
            ConnectedGitFamily::CombinedOutput,
            ConnectedGitFamily::StdoutOutput,
        ]
    );
    assert_eq!(outcome.report.source_commit_before, SHA_A);
    assert_eq!(outcome.report.source_commit_after, SHA_B);
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[1].summary,
        "step artifact failed during command"
    );
    assert_eq!(adapter.runner().sync_calls.len(), 14);
    assert!(
        adapter
            .runner()
            .sync_calls
            .iter()
            .all(|call| call.context.is_cancelled())
    );
    assert_eq!(outcome.report.plan.connected_head_before, SHA_A);
    assert_eq!(outcome.report.plan.remote_deploy_ref, SHA_A);
    assert_eq!(outcome.report.plan.deploy_ref, SHA_A);
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Failed);
    assert!(outcome.report.cannot_claim.iter().any(|claim| {
        claim == "connected origin identity samples do not bind subsequent Git network children"
    }));
    assert!(outcome.report.cannot_claim.iter().any(|claim| {
        claim
            == "source object database may retain objects from local commit-availability fetch after failure"
    }));
    assert_eq!(
        outcome.report.steps[1].evidence,
        Some(serde_json::json!({
            "failure_phase": "command",
            "process_category": "cancelled",
        }))
    );
    assert_eq!(
        outcome
            .error
            .expect("artifact cancellation failure")
            .to_string(),
        "artifact child process failed"
    );
    let encoded = encode_struct(&outcome.report).expect("encode safe execution report");
    assert!(!encoded.contains("Already up to date"));
}

#[test]
fn system_validation_stops_target_and_declared_branch_mismatches_before_connected_git() {
    let temporary = tempfile::tempdir().expect("create system execution fixture");
    let runner = GitRunner {
        calls: Vec::new(),
        outputs: VecDeque::new(),
        sync_calls: Vec::new(),
        sync_outputs: VecDeque::new(),
    };
    let mut adapter = SystemExecutionAdapter::with_runner(temporary.path().to_owned(), runner);

    let mut unresolved = plan(Vec::new());
    unresolved.target = None;
    assert!(
        adapter
            .validate_execution(&unresolved)
            .expect_err("resolved target gate")
            .to_string()
            .contains("resolved Shopify target")
    );
    let mut request_mismatch = plan(Vec::new());
    request_mismatch.requested_target.expected_connected_branch =
        "deploy/main/store/other".to_owned();
    assert!(
        adapter
            .validate_execution(&request_mismatch)
            .expect_err("requested branch gate")
            .to_string()
            .contains("declared Shopify connector branch")
    );
    let mut target_mismatch = plan(Vec::new());
    target_mismatch
        .target
        .as_mut()
        .expect("target")
        .connected_branch = "deploy/main/store/other".to_owned();
    assert!(
        adapter
            .validate_execution(&target_mismatch)
            .expect_err("target branch gate")
            .to_string()
            .contains("resolved Shopify target connector branch")
    );
    let mut sentinel = plan(Vec::new());
    sentinel.connected_root = "<connected-root>".to_owned();
    assert!(
        adapter
            .validate_execution(&sentinel)
            .expect_err("connected root sentinel gate")
            .to_string()
            .contains("connected-root-required")
    );
    assert!(adapter.runner().calls.is_empty());
}

#[test]
fn system_validation_connected_children_ignore_the_cancelled_executor_context() {
    let temporary = tempfile::tempdir().expect("create validation context fixture");
    let project = temporary.path().join("project");
    let connected = temporary.path().join("connected");
    std::fs::create_dir(&project).expect("create project root");
    std::fs::create_dir(&connected).expect("create connected root");
    let mut configured = plan(Vec::new());
    configured.project_root = project.clone();
    configured.connected_root = connected.to_string_lossy().into_owned();
    let url = configured.connected_origin.clone();
    let runner = GitRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            Ok(configured.deploy_branch.as_bytes().to_vec()),
            Ok(Vec::new()),
            Ok(url.clone()),
            Ok(url),
        ]),
        sync_calls: Vec::new(),
        sync_outputs: VecDeque::new(),
    };
    let context = ExecutionProcessContext::background();
    context.cancel();
    let mut adapter = SystemExecutionAdapter::with_runners_and_context(
        project,
        runner,
        SystemExecutionProcessRunner,
        context,
    );

    adapter
        .validate_execution(&configured)
        .expect("ValidateExecution keeps its source Background context exception");
    assert_eq!(adapter.runner().calls.len(), 4);
    assert!(
        adapter
            .runner()
            .calls
            .iter()
            .all(|call| call.family == ConnectedGitFamily::CombinedOutput)
    );
}

#[test]
fn system_execution_adapter_exposes_only_positive_readback_poll_overrides() {
    let temporary = tempfile::tempdir().expect("create adapter polling fixture");
    let runner = GitRunner {
        calls: Vec::new(),
        outputs: VecDeque::new(),
        sync_calls: Vec::new(),
        sync_outputs: VecDeque::new(),
    };
    let adapter = SystemExecutionAdapter::with_runner(temporary.path().to_owned(), runner);
    assert_eq!(adapter.readback_poll_interval_nanos(), 5_000_000_000);
    assert_eq!(adapter.readback_poll_timeout_nanos(), 120_000_000_000);
    let adapter = adapter.with_readback_poll_configuration(17, 29);
    assert_eq!(adapter.readback_poll_interval_nanos(), 17);
    assert_eq!(adapter.readback_poll_timeout_nanos(), 29);
    let adapter = adapter.with_readback_poll_configuration(-1, 0);
    assert_eq!(adapter.readback_poll_interval_nanos(), 5_000_000_000);
    assert_eq!(adapter.readback_poll_timeout_nanos(), 120_000_000_000);
}

#[test]
fn late_readback_failures_preserve_passed_result_and_select_exact_cannot_claim_vector() {
    let late_cases = [
        (
            "final-remote-cas",
            "failed",
            "",
            vec![
                "deploy branch final remote CAS is incomplete",
                "Shopify theme publish has not been executed",
                "all configured store rollouts have not been completed",
                "Shopify connected branch is operator-declared and not independently read from Shopify",
                "OpenSpec-native evidence finalization has not been completed",
                "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
                "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
                "runtime step report final read is not identity-bound to prior artifact validation",
            ],
        ),
        (
            "final-remote-cas",
            "failed",
            SHA_B,
            vec![
                "deploy branch final remote CAS is incomplete",
                "Shopify theme publish has not been executed",
                "all configured store rollouts have not been completed",
                "Shopify connected branch is operator-declared and not independently read from Shopify",
                "OpenSpec-native evidence finalization has not been completed",
                "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
                "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
                "runtime step report final read is not identity-bound to prior artifact validation",
            ],
        ),
        (
            "artifact-reachability",
            "passed",
            SHA_A,
            vec![
                "Shopify Connector readback has not been completed",
                "Shopify theme publish has not been executed",
                "all configured store rollouts have not been completed",
                "Shopify connected branch is operator-declared and not independently read from Shopify",
                "OpenSpec-native evidence finalization has not been completed",
                "runtime path preflight does not bind subsequent directory creation or mutation to the validated root",
                "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads",
                "runtime step report final read is not identity-bound to prior artifact validation",
            ],
        ),
    ];

    for (phase, cas_status, final_sha, expected_cannot_claim) in late_cases {
        let artifact = artifact_report();
        let readback = serde_json::json!({
            "status": "passed",
            "theme_id": "42",
            "theme_name": "Target Theme",
            "role": "unpublished",
            "connected_branch": "deploy/main/store/default",
            "preview_url": "https://example.myshopify.com?preview_theme_id=42",
            "editor_url": "https://example.myshopify.com/admin/themes/42/editor",
            "verified_paths": ["layout/theme.liquid"],
        });
        let evidence = serde_json::json!({
            "artifact_root_sha256": "c".repeat(64),
            "expected_missing_paths": [],
            "final_remote_cas_status": cas_status,
            "final_remote_sha": final_sha,
            "readback_attempts": 1,
            "readback_expected_deploy_commit": SHA_A,
            "readback_expected_source": "governed_deploy_commit",
            "readback_poll_interval": "5s",
            "readback_poll_timeout": "2m0s",
            "theme_id": "42",
            "theme_name": "Target Theme",
            "verified_paths": ["layout/theme.liquid"],
            "failure_phase": phase,
            "process_category": "validation",
            "unknown_observation": "must be projected out",
        });
        let mut configured = plan(vec![
            step(StepId::Artifact, false),
            step(StepId::Readback, false),
        ]);
        configured.readback_paths = vec!["layout/theme.liquid".to_owned()];
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::from([Ok(()), Ok(())]),
            steps: VecDeque::from([
                (
                    ExecutionStepResult {
                        summary: "artifact child passed".to_owned(),
                        evidence: Some(artifact_evidence(&artifact)),
                        artifact_report: Some(artifact),
                        runtime_report_reader_attempted: true,
                        ..ExecutionStepResult::default()
                    },
                    None,
                ),
                (
                    ExecutionStepResult {
                        summary: format!("step readback failed during {phase}"),
                        evidence: Some(evidence),
                        readback: Some(readback.clone()),
                        deploy_commit: Some(SHA_A.to_owned()),
                        artifact_commit: Some("c".repeat(40)),
                        lineage_commit: Some(SHA_A.to_owned()),
                        lineage_outcome: Some(LineageOutcome::Merged),
                        readback_paths: vec!["layout/theme.liquid".to_owned()],
                        ..ExecutionStepResult::default()
                    },
                    Some(ExecutionError::new("safe late readback failure")),
                ),
            ]),
        };

        let outcome = execute_with_adapter(configured, &mut adapter);
        assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::ReadbackVerified
        );
        assert_eq!(outcome.report.readback, Some(readback));
        assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Failed));
        assert_eq!(
            outcome.report.steps[1].summary,
            format!("step readback failed during {phase}")
        );
        let projected = outcome.report.steps[1]
            .evidence
            .as_ref()
            .expect("late readback evidence");
        assert!(projected.get("unknown_observation").is_none());
        assert_eq!(projected["final_remote_sha"], final_sha);
        assert_eq!(projected["final_remote_cas_status"], cas_status);
        assert_eq!(outcome.report.cannot_claim, expected_cannot_claim);
    }
}

#[test]
fn report_writer_projects_sync_failures_by_phase_and_rebuilds_closed_summary() {
    let pull_command = serde_json::json!([
        "git",
        "-C",
        "/synthetic/connected",
        "pull",
        "--no-rebase",
        "--no-edit",
        "origin",
        "deploy/main/store/default"
    ]);
    let progressive = serde_json::json!({
        "local_head_before": SHA_A,
        "remote_head_after_pull": SHA_A,
        "pull_command": ["synthetic-command-secret"],
        "non_interactive": true,
        "pull_status": "succeeded",
        "remote_head_status": "resolved",
        "connected_head_after_pull": SHA_A,
        "post_pull_validation": "passed",
        "sync_mode": "up-to-date",
        "source_fetch_status": "failed",
        "source_remote_head": SHA_B,
        "remote_cas_head": SHA_B,
        "runner_memory": "must not leave the report writer",
    });

    let cases = [
        (
            "local-head",
            serde_json::json!({
                "failure_phase": "local-head",
                "process_category": "nonzero",
                "exit_status": 17,
                "local_head_before": SHA_A,
                "remote_head_after_pull": SHA_A,
                "source_fetch_status": "succeeded",
                "runner_memory": "must not leave the report writer",
            }),
            serde_json::json!({
                "failure_phase": "local-head",
                "process_category": "nonzero",
                "exit_status": 17,
            }),
        ),
        (
            "source-fetch",
            {
                let mut evidence = progressive.clone();
                evidence["failure_phase"] = serde_json::json!("source-fetch");
                evidence["process_category"] = serde_json::json!("nonzero");
                evidence["exit_status"] = serde_json::json!(17);
                evidence
            },
            serde_json::json!({
                "local_head_before": SHA_A,
                "remote_head_after_pull": SHA_A,
                "pull_command": pull_command,
                "non_interactive": true,
                "pull_status": "succeeded",
                "remote_head_status": "resolved",
                "connected_head_after_pull": SHA_A,
                "post_pull_validation": "passed",
                "sync_mode": "up-to-date",
                "source_fetch_status": "failed",
                "failure_phase": "source-fetch",
                "process_category": "nonzero",
                "exit_status": 17,
            }),
        ),
    ];

    for (phase, returned, expected) in cases {
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::from([(
                ExecutionStepResult {
                    summary: "untrusted runner summary".to_owned(),
                    evidence: Some(returned),
                    connected_head_before: (phase != "local-head").then(|| SHA_A.to_owned()),
                    remote_deploy_ref: (phase != "local-head").then(|| SHA_A.to_owned()),
                    deploy_ref: (phase == "source-fetch").then(|| SHA_A.to_owned()),
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::with_exit_code(
                    "safe sync failure",
                    Some(17),
                )),
            )]),
        };

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
            &mut adapter,
        );

        assert_eq!(outcome.report.steps[0].evidence, Some(expected), "{phase}");
        assert_eq!(
            outcome.report.steps[0].summary,
            format!("step deploy-branch-sync failed during {phase}"),
            "{phase}"
        );
    }
}

#[test]
fn report_writer_rebuilds_sync_recovery_command_from_the_frozen_plan() {
    let returned = serde_json::json!({
        "local_head_before": SHA_A,
        "remote_head_after_pull": SHA_A,
        "pull_command": ["synthetic-pull-secret"],
        "non_interactive": true,
        "pull_status": "failed",
        "remote_head_status": "resolved",
        "conflict_paths": ["layout/theme.liquid"],
        "conflict_paths_withheld": false,
        "recovery_abort_command": ["synthetic-recovery-secret"],
        "failure_phase": "pull",
        "process_category": "nonzero",
        "exit_status": 17,
    });
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                evidence: Some(returned),
                connected_head_before: Some(SHA_A.to_owned()),
                remote_deploy_ref: Some(SHA_A.to_owned()),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::with_exit_code(
                "safe sync failure",
                Some(17),
            )),
        )]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
        &mut adapter,
    );

    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "local_head_before": SHA_A,
            "remote_head_after_pull": SHA_A,
            "pull_command": [
                "git", "-C", "/synthetic/connected", "pull", "--no-rebase", "--no-edit",
                "origin", "deploy/main/store/default"
            ],
            "non_interactive": true,
            "pull_status": "failed",
            "remote_head_status": "resolved",
            "conflict_paths": ["layout/theme.liquid"],
            "conflict_paths_withheld": false,
            "recovery_abort_command": [
                "git", "-C", "/synthetic/connected", "merge", "--abort"
            ],
            "failure_phase": "pull",
            "process_category": "nonzero",
            "exit_status": 17,
        }))
    );
    let encoded = encode_struct(&outcome.report).expect("encode rebuilt sync commands");
    assert!(!encoded.contains("synthetic-pull-secret"));
    assert!(!encoded.contains("synthetic-recovery-secret"));
}

#[test]
fn incomplete_sync_prefixes_are_rejected_as_projection_failures() {
    for missing in [
        "local_head_before",
        "remote_head_after_pull",
        "pull_command",
        "non_interactive",
        "pull_status",
        "remote_head_status",
    ] {
        let mut returned = serde_json::json!({
            "local_head_before": SHA_A,
            "remote_head_after_pull": SHA_A,
            "pull_command": [
                "git", "-C", "/synthetic/connected", "pull", "--no-rebase", "--no-edit",
                "origin", "deploy/main/store/default"
            ],
            "non_interactive": true,
            "pull_status": "failed",
            "remote_head_status": "resolved",
            "conflict_paths": [],
            "conflict_paths_withheld": false,
            "failure_phase": "pull",
            "process_category": "nonzero",
            "exit_status": 17,
        });
        returned
            .as_object_mut()
            .expect("sync failure evidence")
            .remove(missing);
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::from([(
                ExecutionStepResult {
                    evidence: Some(returned),
                    connected_head_before: Some(SHA_A.to_owned()),
                    remote_deploy_ref: Some(SHA_A.to_owned()),
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::with_exit_code(
                    "safe sync failure",
                    Some(17),
                )),
            )]),
        };

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.steps[0].evidence,
            Some(serde_json::json!({
                "failure_phase": "result-identity",
                "process_category": "validation",
            })),
            "{missing}"
        );
        let error = outcome.error.expect("sync projection failure");
        assert_eq!(error.observed_exit_code(), Some(17), "{missing}");
        assert_eq!(error.exit_code(), 17, "{missing}");
    }
}

#[test]
fn sync_success_evidence_must_match_the_returned_l0_d0_m0_authority() {
    let returned = serde_json::json!({
        "local_head_before": SHA_A,
        "remote_head_after_pull": SHA_A,
        "pull_command": ["synthetic-pull-secret"],
        "non_interactive": true,
        "pull_status": "succeeded",
        "remote_head_status": "resolved",
        "connected_head_after_pull": SHA_A,
        "post_pull_validation": "passed",
        "sync_mode": "merge",
        "source_fetch_status": "succeeded",
        "source_remote_head": SHA_A,
        "remote_cas_head": SHA_A,
    });
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                evidence: Some(returned),
                connected_head_before: Some(SHA_A.to_owned()),
                remote_deploy_ref: Some(SHA_A.to_owned()),
                deploy_ref: Some(SHA_B.to_owned()),
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
        &mut adapter,
    );

    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "result-identity",
            "process_category": "validation",
        }))
    );
    assert!(
        !encode_struct(&outcome.report)
            .expect("encode sync authority failure")
            .contains("synthetic-pull-secret")
    );
}

#[test]
fn sync_failure_semantics_must_match_frozen_heads_and_sorted_conflicts() {
    for label in [
        "commit-availability-wrong-source-remote",
        "source-remote-false-failure",
        "final-cas-false-failure",
        "reverse-conflict-paths",
    ] {
        let (evidence, deploy_ref, remote_ref) = match label {
            "reverse-conflict-paths" => (
                serde_json::json!({
                    "local_head_before": SHA_A,
                    "remote_head_after_pull": SHA_A,
                    "pull_command": ["synthetic-pull-secret"],
                    "non_interactive": true,
                    "pull_status": "failed",
                    "remote_head_status": "resolved",
                    "conflict_paths": ["sections/header.liquid", "layout/theme.liquid"],
                    "conflict_paths_withheld": false,
                    "recovery_abort_command": ["synthetic-recovery-secret"],
                    "failure_phase": "pull",
                    "process_category": "nonzero",
                    "exit_status": 17,
                }),
                None,
                Some(SHA_A.to_owned()),
            ),
            _ => {
                let phase = match label {
                    "commit-availability-wrong-source-remote" => "commit-availability",
                    "source-remote-false-failure" => "source-remote-head",
                    "final-cas-false-failure" => "final-remote-cas",
                    _ => unreachable!("closed sync semantic matrix"),
                };
                let mut evidence = serde_json::json!({
                    "local_head_before": SHA_A,
                    "remote_head_after_pull": SHA_A,
                    "pull_command": ["synthetic-pull-secret"],
                    "non_interactive": true,
                    "pull_status": "succeeded",
                    "remote_head_status": "resolved",
                    "connected_head_after_pull": SHA_B,
                    "post_pull_validation": "passed",
                    "sync_mode": "merge",
                    "source_fetch_status": "succeeded",
                    "source_remote_head": SHA_A,
                    "failure_phase": phase,
                    "process_category": "validation",
                    "exit_status": 17,
                });
                if label == "commit-availability-wrong-source-remote" {
                    evidence["source_remote_head"] = serde_json::json!(SHA_B);
                }
                if label == "final-cas-false-failure" {
                    evidence["remote_cas_head"] = serde_json::json!(SHA_A);
                }
                (evidence, Some(SHA_B.to_owned()), Some(SHA_A.to_owned()))
            }
        };
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::from([(
                ExecutionStepResult {
                    evidence: Some(evidence),
                    connected_head_before: Some(SHA_A.to_owned()),
                    remote_deploy_ref: remote_ref,
                    deploy_ref,
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::with_exit_code(
                    "safe sync failure",
                    Some(17),
                )),
            )]),
        };

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.steps[0].evidence,
            Some(serde_json::json!({
                "failure_phase": "result-identity",
                "process_category": "validation",
            })),
            "{label}"
        );
        let error = outcome.error.expect("sync semantic projection failure");
        assert_eq!(error.observed_exit_code(), Some(17), "{label}");
        assert_eq!(error.exit_code(), 17, "{label}");
    }
}

#[test]
fn sync_optional_noncanonical_failure_identities_are_omitted_from_the_report() {
    for phase in ["source-remote-head", "final-remote-cas"] {
        let mut evidence = serde_json::json!({
            "local_head_before": SHA_A,
            "remote_head_after_pull": SHA_A,
            "pull_command": ["synthetic-pull-secret"],
            "non_interactive": true,
            "pull_status": "succeeded",
            "remote_head_status": "resolved",
            "connected_head_after_pull": SHA_B,
            "post_pull_validation": "passed",
            "sync_mode": "merge",
            "source_fetch_status": "succeeded",
            "failure_phase": phase,
            "process_category": "validation",
        });
        let optional_key = if phase == "source-remote-head" {
            evidence["source_remote_head"] = serde_json::json!("<unavailable-or-noncanonical>");
            "source_remote_head"
        } else {
            evidence["source_remote_head"] = serde_json::json!(SHA_A);
            evidence["remote_cas_head"] = serde_json::json!("<unavailable-or-noncanonical>");
            "remote_cas_head"
        };
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::new(),
            artifact_validations: VecDeque::new(),
            steps: VecDeque::from([(
                ExecutionStepResult {
                    evidence: Some(evidence),
                    connected_head_before: Some(SHA_A.to_owned()),
                    remote_deploy_ref: Some(SHA_A.to_owned()),
                    deploy_ref: Some(SHA_B.to_owned()),
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::new("safe sync identity failure")),
            )]),
        };

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
            &mut adapter,
        );
        let projected = outcome.report.steps[0]
            .evidence
            .as_ref()
            .expect("closed sync failure evidence");

        assert_eq!(projected["failure_phase"], phase, "{phase}");
        assert_eq!(projected["source_fetch_status"], "succeeded", "{phase}");
        assert!(projected.get(optional_key).is_none(), "{phase}");
        assert!(
            !encode_struct(&outcome.report)
                .expect("encode closed sync failure")
                .contains("<unavailable-or-noncanonical>"),
            "{phase}"
        );
    }
}

#[test]
fn sync_mode_is_derived_from_the_frozen_l0_d0_m0_relationship() {
    let evidence = serde_json::json!({
        "local_head_before": SHA_A,
        "remote_head_after_pull": SHA_A,
        "pull_command": ["synthetic-pull-secret"],
        "non_interactive": true,
        "pull_status": "succeeded",
        "remote_head_status": "resolved",
        "connected_head_after_pull": SHA_A,
        "post_pull_validation": "passed",
        "sync_mode": "merge",
        "source_fetch_status": "succeeded",
        "source_remote_head": SHA_A,
        "remote_cas_head": SHA_A,
    });
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                evidence: Some(evidence),
                connected_head_before: Some(SHA_A.to_owned()),
                remote_deploy_ref: Some(SHA_A.to_owned()),
                deploy_ref: Some(SHA_A.to_owned()),
                ..ExecutionStepResult::default()
            },
            None,
        )]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
        &mut adapter,
    );

    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::NotStarted
    );
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "result-identity",
            "process_category": "validation",
        }))
    );
}

#[test]
fn report_writer_projects_theme_check_pre_ratchet_and_ratchet_failures() {
    let mut pre_ratchet = theme_check_ratchet_evidence();
    pre_ratchet["failure_phase"] = serde_json::json!("text-parse");
    pre_ratchet["process_category"] = serde_json::json!("validation");
    pre_ratchet["raw_output"] = serde_json::json!("must remain memory only");

    let mut ratchet = theme_check_ratchet_evidence();
    ratchet["failure_phase"] = serde_json::json!("ratchet");
    ratchet["process_category"] = serde_json::json!("validation");
    ratchet["raw_output"] = serde_json::json!("must remain memory only");
    ratchet["shopify_cli_identity"]["raw_version"] = serde_json::json!("must remain memory only");
    ratchet["blocking_errors"][0]["check"] = serde_json::json!("must remain memory only");
    ratchet["blocking_errors"][0]["message"] = serde_json::json!("must remain memory only");

    let expected_ratchet = {
        let mut evidence = theme_check_ratchet_evidence();
        evidence["failure_phase"] = serde_json::json!("ratchet");
        evidence["process_category"] = serde_json::json!("validation");
        evidence
    };
    let mut pre_ratchet_plan = exact_claim_plan(vec![step(StepId::ThemeCheck, false)]);
    pre_ratchet_plan.theme_check_mode = ThemeCheckMode::Post;
    let mut pre_ratchet_adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "untrusted Theme Check runner summary".to_owned(),
                evidence: Some(pre_ratchet),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::new("safe Theme Check failure")),
        )]),
    };
    let pre_ratchet_outcome = execute_with_adapter(pre_ratchet_plan, &mut pre_ratchet_adapter);
    assert_eq!(
        pre_ratchet_outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "failure_phase": "text-parse",
            "process_category": "validation",
        }))
    );
    assert_eq!(
        pre_ratchet_outcome.report.steps[0].summary,
        "step theme-check failed during text-parse"
    );

    let mut configured = exact_claim_plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
        step(StepId::ThemeCheck, false),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Post;
    let mut adapter = complete_delivery_adapter(
        true,
        Some((
            ExecutionStepResult {
                summary: "untrusted Theme Check runner summary".to_owned(),
                evidence: Some(ratchet),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::new("safe Theme Check failure")),
        )),
    );
    let outcome = execute_with_adapter(configured, &mut adapter);
    assert_eq!(outcome.report.steps[4].evidence, Some(expected_ratchet));
    assert_eq!(
        outcome.report.steps[4].summary,
        "step theme-check failed during ratchet"
    );
}

#[test]
fn report_writer_uses_fixed_theme_check_success_summary_and_closed_evidence() {
    let mut returned = theme_check_absolute_zero_evidence();
    returned["raw_output"] = serde_json::json!("must remain memory only");
    returned["shopify_cli_identity"]["raw_version"] = serde_json::json!("must remain memory only");
    let expected = theme_check_absolute_zero_evidence();
    let mut configured = exact_claim_plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
        step(StepId::ThemeCheck, false),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Post;
    let mut adapter = complete_delivery_adapter(
        true,
        Some((
            ExecutionStepResult {
                summary: "untrusted dynamic Theme Check summary".to_owned(),
                evidence: Some(returned),
                ..ExecutionStepResult::default()
            },
            None,
        )),
    );

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(outcome.report.steps[4].status, Some(StepStatus::Passed));
    assert_eq!(
        outcome.report.steps[4].summary,
        "Post-readback Theme Check passed"
    );
    assert_eq!(outcome.report.steps[4].evidence, Some(expected));
}

#[test]
fn report_writer_uses_fixed_pre_push_theme_check_success_summary() {
    let artifact = artifact_report();
    let lineage = lineage_report();
    let pre_evidence = theme_check_absolute_zero_evidence();
    let mut configured = exact_claim_plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::ThemeCheck, false),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Pre;
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(()), Ok(())]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    summary: "untrusted artifact summary".to_owned(),
                    artifact_report: Some(artifact.clone()),
                    evidence: Some(artifact_evidence(&artifact)),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    lineage_report: Some(lineage),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    summary: "untrusted dynamic Theme Check summary".to_owned(),
                    evidence: Some(pre_evidence.clone()),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
        ]),
    };

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Passed));
    assert_eq!(
        outcome.report.steps[2].summary,
        "Pre-push Theme Check passed"
    );
    assert_eq!(outcome.report.steps[2].evidence, Some(pre_evidence));
}

#[test]
fn pre_theme_check_failure_keeps_the_unexecuted_push_placeholder_command() {
    let artifact = artifact_report();
    let lineage = lineage_report();
    let placeholder_refspec = "<deploy-merge-sha>:refs/heads/deploy/main/store/default".to_owned();
    let mut push = step(StepId::Push, true);
    push.command = vec![
        "git".to_owned(),
        "-C".to_owned(),
        "/synthetic/connected".to_owned(),
        "push".to_owned(),
        "origin".to_owned(),
        placeholder_refspec.clone(),
    ];
    let mut configured = exact_claim_plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::ThemeCheck, false),
        push,
        step(StepId::Readback, true),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Pre;
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::from([Ok(())]),
        artifact_validations: VecDeque::from([Ok(()), Ok(()), Ok(())]),
        steps: VecDeque::from([
            (
                ExecutionStepResult {
                    artifact_report: Some(artifact.clone()),
                    evidence: Some(artifact_evidence(&artifact)),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    lineage_report: Some(lineage),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            (
                ExecutionStepResult {
                    evidence: Some(serde_json::json!({
                        "failure_phase": "text-parse",
                    })),
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::with_exit_code(
                    "synthetic pre Theme Check failure",
                    Some(23),
                )),
            ),
        ]),
    };

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Failed));
    assert_eq!(outcome.report.steps[3].status, Some(StepStatus::Skipped));
    assert_eq!(outcome.report.steps[3].command[5], placeholder_refspec);
}

#[test]
fn report_writer_rejects_pre_theme_check_success_outside_governed_authority() {
    for label in [
        "candidate-source",
        "candidate-commit",
        "candidate-root",
        "config-source",
        "config-source-commit",
    ] {
        let artifact = artifact_report();
        let lineage = lineage_report();
        let mut evidence = theme_check_absolute_zero_evidence();
        match label {
            "candidate-source" => {
                evidence["candidate_source"] = serde_json::json!("deploy_artifact")
            }
            "candidate-commit" => evidence["candidate_commit"] = serde_json::json!(""),
            "candidate-root" => {
                evidence["candidate_root_sha256"] = serde_json::json!("b".repeat(64))
            }
            "config-source" => {
                evidence["config_source"] = serde_json::json!("explicit-tooling-path")
            }
            "config-source-commit" => evidence["config_source_commit"] = serde_json::json!(SHA_B),
            _ => unreachable!("closed pre Theme Check authority matrix"),
        }
        let mut configured = exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::ThemeCheck, false),
        ]);
        configured.theme_check_mode = ThemeCheckMode::Pre;
        let mut adapter = FakeAdapter {
            events: Vec::new(),
            source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
            validation: Some(Ok(())),
            source_revalidations: VecDeque::from([Ok(())]),
            artifact_validations: VecDeque::from([Ok(()), Ok(()), Ok(())]),
            steps: VecDeque::from([
                (
                    ExecutionStepResult {
                        artifact_report: Some(artifact.clone()),
                        evidence: Some(artifact_evidence(&artifact)),
                        ..ExecutionStepResult::default()
                    },
                    None,
                ),
                (
                    ExecutionStepResult {
                        lineage_report: Some(lineage),
                        ..ExecutionStepResult::default()
                    },
                    None,
                ),
                (
                    ExecutionStepResult {
                        evidence: Some(evidence),
                        ..ExecutionStepResult::default()
                    },
                    None,
                ),
            ]),
        };

        let outcome = execute_with_adapter(configured, &mut adapter);

        assert_eq!(outcome.report.status, ExecutionStatus::Failed, "{label}");
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::NotStarted,
            "{label}"
        );
        assert_eq!(
            outcome.report.theme_check_status,
            ThemeCheckStatus::Failed,
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[2].summary, "step theme-check failed during consistency",
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[2].evidence,
            Some(serde_json::json!({
                "failure_phase": "consistency",
                "process_category": "validation",
            })),
            "{label}"
        );
    }
}

#[test]
fn report_writer_rejects_post_theme_check_success_outside_governed_authority() {
    for label in [
        "candidate-source",
        "candidate-commit",
        "candidate-root",
        "config-source",
        "config-source-commit",
    ] {
        let mut evidence = theme_check_absolute_zero_evidence();
        match label {
            "candidate-source" => {
                evidence["candidate_source"] = serde_json::json!("deploy_artifact")
            }
            "candidate-commit" => evidence["candidate_commit"] = serde_json::json!(SHA_B),
            "candidate-root" => {
                evidence["candidate_root_sha256"] = serde_json::json!("b".repeat(64))
            }
            "config-source" => {
                evidence["config_source"] = serde_json::json!("explicit-tooling-path")
            }
            "config-source-commit" => evidence["config_source_commit"] = serde_json::json!(SHA_B),
            _ => unreachable!("closed post Theme Check authority matrix"),
        }
        let mut adapter = complete_delivery_adapter(
            true,
            Some((
                ExecutionStepResult {
                    evidence: Some(evidence),
                    ..ExecutionStepResult::default()
                },
                None,
            )),
        );
        let mut configured = exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
            step(StepId::ThemeCheck, false),
        ]);
        configured.theme_check_mode = ThemeCheckMode::Post;

        let outcome = execute_with_adapter(configured, &mut adapter);

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::ReadbackVerified,
            "{label}"
        );
        assert_eq!(
            outcome.report.theme_check_status,
            ThemeCheckStatus::Failed,
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[4].summary, "step theme-check failed during consistency",
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[4].evidence,
            Some(serde_json::json!({
                "failure_phase": "consistency",
                "process_category": "validation",
            })),
            "{label}"
        );
    }
}

#[test]
fn report_writer_rejects_ratchet_failure_with_a_different_baseline_authority() {
    let mut evidence = theme_check_ratchet_evidence();
    evidence["failure_phase"] = serde_json::json!("ratchet");
    evidence["process_category"] = serde_json::json!("validation");
    evidence["baseline_commit"] = serde_json::json!(SHA_B);
    let mut adapter = complete_delivery_adapter(
        true,
        Some((
            ExecutionStepResult {
                evidence: Some(evidence),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::with_exit_code(
                "safe Theme Check ratchet failure",
                Some(23),
            )),
        )),
    );
    let mut configured = exact_claim_plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
        step(StepId::ThemeCheck, false),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Post;

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::ReadbackVerified
    );
    assert_eq!(outcome.report.theme_check_status, ThemeCheckStatus::Failed);
    assert_eq!(
        outcome.report.steps[4].summary,
        "step theme-check failed during consistency"
    );
    assert_eq!(
        outcome.report.steps[4].evidence,
        Some(serde_json::json!({
            "failure_phase": "consistency",
            "process_category": "validation",
        }))
    );
    let error = outcome
        .error
        .expect("closed Theme Check projection failure");
    assert_eq!(error.observed_exit_code(), Some(23));
    assert_eq!(error.exit_code(), 23);
}

#[test]
fn report_writer_rejects_ratchet_decisions_that_contradict_closed_evidence() {
    for label in ["success-with-blocker", "success-with-mismatch"] {
        let mut evidence = theme_check_ratchet_evidence();
        match label {
            "success-with-blocker" => {}
            "success-with-mismatch" => {
                evidence["blocking_errors"] = serde_json::json!([]);
                evidence["unchanged_mismatch_files"] = serde_json::json!(["layout/theme.liquid"]);
            }
            _ => unreachable!("closed Theme Check decision matrix"),
        }
        let mut adapter = complete_delivery_adapter(
            true,
            Some((
                ExecutionStepResult {
                    evidence: Some(evidence),
                    ..ExecutionStepResult::default()
                },
                None,
            )),
        );
        let mut configured = exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
            step(StepId::ThemeCheck, false),
        ]);
        configured.theme_check_mode = ThemeCheckMode::Post;

        let outcome = execute_with_adapter(configured, &mut adapter);

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.theme_check_status,
            ThemeCheckStatus::Failed,
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[4].evidence,
            Some(serde_json::json!({
                "failure_phase": "consistency",
                "process_category": "validation",
            })),
            "{label}"
        );
    }

    let mut evidence = theme_check_ratchet_evidence();
    evidence["failure_phase"] = serde_json::json!("ratchet");
    evidence["process_category"] = serde_json::json!("validation");
    evidence["blocking_errors"] = serde_json::json!([]);
    evidence["unchanged_mismatch_files"] = serde_json::json!([]);
    let mut adapter = complete_delivery_adapter(
        true,
        Some((
            ExecutionStepResult {
                evidence: Some(evidence),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::with_exit_code(
                "safe contradictory Theme Check failure",
                Some(23),
            )),
        )),
    );
    let mut configured = exact_claim_plan(vec![
        step(StepId::Artifact, false),
        step(StepId::ArtifactLineageMerge, false),
        step(StepId::Push, true),
        step(StepId::Readback, true),
        step(StepId::ThemeCheck, false),
    ]);
    configured.theme_check_mode = ThemeCheckMode::Post;

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert_eq!(
        outcome.report.steps[4].evidence,
        Some(serde_json::json!({
            "failure_phase": "consistency",
            "process_category": "validation",
        }))
    );
    let error = outcome
        .error
        .expect("closed Theme Check projection failure");
    assert_eq!(error.observed_exit_code(), Some(23));
    assert_eq!(error.exit_code(), 23);
}

#[test]
fn report_writer_rejects_partial_ratchet_failure_domain_evidence() {
    for missing in [
        "config_sha256",
        "candidate_warnings",
        "shopify_cli_identity",
    ] {
        let mut evidence = theme_check_ratchet_evidence();
        evidence["failure_phase"] = serde_json::json!("ratchet");
        evidence["process_category"] = serde_json::json!("validation");
        evidence["exit_status"] = serde_json::json!(23);
        evidence
            .as_object_mut()
            .expect("ratchet evidence object")
            .remove(missing);
        let mut adapter = complete_delivery_adapter(
            true,
            Some((
                ExecutionStepResult {
                    evidence: Some(evidence),
                    ..ExecutionStepResult::default()
                },
                Some(ExecutionError::with_exit_code(
                    "safe Theme Check ratchet failure",
                    Some(23),
                )),
            )),
        );
        let mut configured = exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
            step(StepId::ThemeCheck, false),
        ]);
        configured.theme_check_mode = ThemeCheckMode::Post;

        let outcome = execute_with_adapter(configured, &mut adapter);

        assert_eq!(
            outcome.report.steps[4].evidence,
            Some(serde_json::json!({
                "failure_phase": "consistency",
                "process_category": "validation",
            })),
            "{missing}"
        );
        let error = outcome.error.expect("Theme Check projection failure");
        assert_eq!(error.observed_exit_code(), Some(23), "{missing}");
        assert_eq!(error.exit_code(), 23, "{missing}");
    }
}

#[test]
fn report_writer_rejects_wrong_typed_required_readback_evidence() {
    let mut adapter = complete_delivery_adapter(true, None);
    let mut returned = readback_success_evidence();
    returned["readback_attempts"] = serde_json::json!("wrong-type");
    returned["raw_output"] = serde_json::json!("must remain memory only");
    adapter.steps[3].0.summary = "untrusted readback runner summary".to_owned();
    adapter.steps[3].0.evidence = Some(returned);
    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Pushed);
    assert_eq!(outcome.report.steps[3].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[3].summary,
        "step readback failed during result-construction"
    );
    assert_eq!(
        outcome.report.steps[3].evidence,
        Some(serde_json::json!({
            "failure_phase": "result-construction",
            "process_category": "validation",
        }))
    );
}

#[test]
fn report_writer_rejects_readback_poll_lexemes_without_typed_runtime_authority() {
    for key in ["readback_poll_interval", "readback_poll_timeout"] {
        let mut adapter = complete_delivery_adapter(true, None);
        adapter.steps[3]
            .0
            .evidence
            .as_mut()
            .expect("readback evidence")[key] = serde_json::json!("synthetic-credential-sentinel");

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
                step(StepId::Readback, true),
            ]),
            &mut adapter,
        );

        assert_eq!(outcome.report.status, ExecutionStatus::Incomplete, "{key}");
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Pushed,
            "{key}"
        );
        assert_eq!(
            outcome.report.steps[3].evidence,
            Some(serde_json::json!({
                "failure_phase": "result-construction",
                "process_category": "validation",
            })),
            "{key}"
        );
        let encoded = encode_struct(&outcome.report).expect("encode closed readback report");
        assert!(!encoded.contains("synthetic-credential-sentinel"), "{key}");
    }
}

#[test]
fn report_writer_accepts_only_the_go_duration_derived_from_typed_poll_authority() {
    let mut adapter = complete_delivery_adapter(true, None);
    adapter.steps[3].0.readback_poll_interval_nanos = Some(17);
    adapter.steps[3].0.readback_poll_timeout_nanos = Some(29);
    let evidence = adapter.steps[3]
        .0
        .evidence
        .as_mut()
        .expect("readback evidence");
    evidence["readback_poll_interval"] = serde_json::json!("17ns");
    evidence["readback_poll_timeout"] = serde_json::json!("29ns");

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.report.status, ExecutionStatus::Passed);
    assert_eq!(
        outcome.report.steps[3]
            .evidence
            .as_ref()
            .and_then(|evidence| evidence.get("readback_poll_interval")),
        Some(&serde_json::json!("17ns"))
    );
    assert_eq!(
        outcome.report.steps[3]
            .evidence
            .as_ref()
            .and_then(|evidence| evidence.get("readback_poll_timeout")),
        Some(&serde_json::json!("29ns"))
    );
}

#[test]
fn report_writer_rejects_readback_that_does_not_match_governed_authority() {
    for label in [
        "deploy-commit-pair",
        "artifact-commit",
        "artifact-root",
        "verified-paths",
    ] {
        let mut adapter = complete_delivery_adapter(true, None);
        match label {
            "deploy-commit-pair" => {
                let other = "e".repeat(40);
                adapter.steps[3]
                    .0
                    .evidence
                    .as_mut()
                    .expect("readback evidence")["readback_expected_deploy_commit"] =
                    serde_json::json!(other);
                adapter.steps[3]
                    .0
                    .evidence
                    .as_mut()
                    .expect("readback evidence")["final_remote_sha"] =
                    serde_json::json!("e".repeat(40));
            }
            "artifact-commit" => {
                adapter.steps[3]
                    .0
                    .evidence
                    .as_mut()
                    .expect("readback evidence")["artifact_commit"] =
                    serde_json::json!("e".repeat(40));
            }
            "artifact-root" => {
                adapter.steps[3]
                    .0
                    .evidence
                    .as_mut()
                    .expect("readback evidence")["artifact_root_sha256"] =
                    serde_json::json!("e".repeat(64));
            }
            "verified-paths" => {
                adapter.steps[3]
                    .0
                    .evidence
                    .as_mut()
                    .expect("readback evidence")["verified_paths"] =
                    serde_json::json!(["templates/product.json"]);
                adapter.steps[3].0.readback.as_mut().expect("readback fact")["verified_paths"] =
                    serde_json::json!(["templates/product.json"]);
            }
            _ => unreachable!("closed mutation matrix"),
        }

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
                step(StepId::Readback, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Pushed,
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[3].status,
            Some(StepStatus::Failed),
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[3].summary, "step readback failed during result-construction",
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[3].evidence,
            Some(serde_json::json!({
                "failure_phase": "result-construction",
                "process_category": "validation",
            })),
            "{label}"
        );
        assert_eq!(outcome.report.readback, None, "{label}");
        assert_eq!(
            outcome.report.cannot_claim,
            pushed_readback_incomplete_claims(),
            "{label}"
        );
    }
}

#[test]
fn report_writer_rejects_late_failure_readback_that_lost_governed_authority() {
    for label in [
        "artifact-reachability-paths",
        "final-cas-expected-commit",
        "final-cas-matched-sha",
        "late-readback-absent",
        "late-required-key-absent",
        "late-wrong-expected-source",
        "late-null-missing-paths",
    ] {
        let mut adapter = complete_delivery_adapter(true, None);
        let mut evidence = readback_success_evidence();
        match label {
            "artifact-reachability-paths" => {
                evidence["failure_phase"] = serde_json::json!("artifact-reachability");
                evidence["process_category"] = serde_json::json!("validation");
                evidence["verified_paths"] = serde_json::json!(["templates/product.json"]);
                adapter.steps[3].0.readback.as_mut().expect("readback fact")["verified_paths"] =
                    serde_json::json!(["templates/product.json"]);
            }
            "final-cas-expected-commit" => {
                evidence["failure_phase"] = serde_json::json!("final-remote-cas");
                evidence["process_category"] = serde_json::json!("validation");
                evidence["final_remote_cas_status"] = serde_json::json!("failed");
                evidence["final_remote_sha"] = serde_json::json!(SHA_B);
                evidence["readback_expected_deploy_commit"] = serde_json::json!("e".repeat(40));
            }
            "final-cas-matched-sha" => {
                evidence["failure_phase"] = serde_json::json!("final-remote-cas");
                evidence["process_category"] = serde_json::json!("validation");
                evidence["final_remote_cas_status"] = serde_json::json!("failed");
            }
            "late-readback-absent" => {
                evidence["failure_phase"] = serde_json::json!("artifact-reachability");
                evidence["process_category"] = serde_json::json!("validation");
                adapter.steps[3].0.readback = None;
            }
            "late-required-key-absent" => {
                evidence["failure_phase"] = serde_json::json!("artifact-reachability");
                evidence["process_category"] = serde_json::json!("validation");
                evidence
                    .as_object_mut()
                    .expect("readback evidence object")
                    .remove("readback_attempts");
            }
            "late-wrong-expected-source" => {
                evidence["failure_phase"] = serde_json::json!("artifact-reachability");
                evidence["process_category"] = serde_json::json!("validation");
                evidence["readback_expected_source"] = serde_json::json!("deploy_artifact");
            }
            "late-null-missing-paths" => {
                evidence["failure_phase"] = serde_json::json!("artifact-reachability");
                evidence["process_category"] = serde_json::json!("validation");
                evidence["expected_missing_paths"] = serde_json::Value::Null;
            }
            _ => unreachable!("closed late failure mutation matrix"),
        }
        adapter.steps[3].0.evidence = Some(evidence);
        let observed_exit_code = (label == "late-readback-absent").then_some(23);
        adapter.steps[3].1 = Some(ExecutionError::with_exit_code(
            "safe late readback failure",
            observed_exit_code,
        ));

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
                step(StepId::Readback, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{label}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Pushed,
            "{label}"
        );
        assert_eq!(outcome.report.readback, None, "{label}");
        assert_eq!(
            outcome.report.steps[3].summary, "step readback failed during result-construction",
            "{label}"
        );
        assert_eq!(
            outcome.report.steps[3].evidence,
            Some(serde_json::json!({
                "failure_phase": "result-construction",
                "process_category": "validation",
            })),
            "{label}"
        );
        assert_eq!(
            outcome.report.cannot_claim,
            pushed_readback_incomplete_claims(),
            "{label}"
        );
        let error = outcome.error.expect("projection failure");
        assert_eq!(error.observed_exit_code(), observed_exit_code, "{label}");
        assert_eq!(
            error.exit_code(),
            observed_exit_code.unwrap_or(1),
            "{label}"
        );
    }
}

#[test]
fn late_readback_failure_keeps_passed_fact_when_optional_diagnostics_are_absent() {
    for (phase, cas_status, final_remote_sha) in [
        ("final-remote-cas", "failed", SHA_B),
        (
            "artifact-reachability",
            "passed",
            "dddddddddddddddddddddddddddddddddddddddd",
        ),
    ] {
        let mut adapter = complete_delivery_adapter(true, None);
        let mut evidence = readback_success_evidence();
        evidence["failure_phase"] = serde_json::json!(phase);
        evidence["final_remote_cas_status"] = serde_json::json!(cas_status);
        evidence["final_remote_sha"] = serde_json::json!(final_remote_sha);
        adapter.steps[3].0.evidence = Some(evidence.clone());
        adapter.steps[3].1 = Some(ExecutionError::new("safe late readback failure"));
        evidence
            .as_object_mut()
            .expect("late readback evidence object")
            .remove("artifact_commit");

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
                step(StepId::Readback, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{phase}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::ReadbackVerified,
            "{phase}"
        );
        assert_eq!(
            outcome.report.readback,
            Some(readback_success_fact()),
            "{phase}"
        );
        assert_eq!(outcome.report.steps[3].evidence, Some(evidence), "{phase}");
    }
}

#[test]
fn early_readback_failures_cannot_promote_an_untrusted_passed_fact() {
    for phase in ["expected-freeze", "pull-polling", "result-construction"] {
        let mut adapter = complete_delivery_adapter(true, None);
        adapter.steps[3].0.evidence = Some(serde_json::json!({
            "failure_phase": phase,
            "process_category": "validation",
        }));
        adapter.steps[3].1 = Some(ExecutionError::new("safe early readback failure"));

        let outcome = execute_with_adapter(
            exact_claim_plan(vec![
                step(StepId::Artifact, false),
                step(StepId::ArtifactLineageMerge, false),
                step(StepId::Push, true),
                step(StepId::Readback, true),
            ]),
            &mut adapter,
        );

        assert_eq!(
            outcome.report.status,
            ExecutionStatus::Incomplete,
            "{phase}"
        );
        assert_eq!(
            outcome.report.deployment_status,
            DeploymentStatus::Pushed,
            "{phase}"
        );
        assert_eq!(outcome.report.readback, None, "{phase}");
        assert_eq!(
            outcome.report.steps[3].evidence,
            Some(serde_json::json!({
                "failure_phase": phase,
                "process_category": "validation",
            })),
            "{phase}"
        );
    }
}

#[test]
fn report_writer_rebuilds_closed_readback_fact_and_success_evidence() {
    let mut adapter = complete_delivery_adapter(true, None);
    let mut evidence = readback_success_evidence();
    evidence["raw_output"] = serde_json::json!("must remain memory only");
    let mut readback = readback_success_fact();
    readback["raw_output"] = serde_json::json!("must remain memory only");
    adapter.steps[3].0.summary = "untrusted readback runner summary".to_owned();
    adapter.steps[3].0.evidence = Some(evidence);
    adapter.steps[3].0.readback = Some(readback);

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![
            step(StepId::Artifact, false),
            step(StepId::ArtifactLineageMerge, false),
            step(StepId::Push, true),
            step(StepId::Readback, true),
        ]),
        &mut adapter,
    );

    assert_eq!(outcome.report.status, ExecutionStatus::Passed);
    assert_eq!(outcome.report.steps[3].status, Some(StepStatus::Passed));
    assert_eq!(
        outcome.report.steps[3].summary,
        "Shopify theme readback passed and final remote CAS matched"
    );
    assert_eq!(
        outcome.report.steps[3].evidence,
        Some(readback_success_evidence())
    );
    assert_eq!(outcome.report.readback, Some(readback_success_fact()));
    let encoded = encode_struct(&outcome.report).expect("encode closed readback report");
    assert!(!encoded.contains("must remain memory only"));
}

#[test]
fn conditional_limitations_are_accepted_only_from_the_step_that_can_observe_them() {
    let mut adapter = FakeAdapter {
        events: Vec::new(),
        source_commits: VecDeque::from([Ok(SHA_A.to_owned()), Ok(SHA_B.to_owned())]),
        validation: Some(Ok(())),
        source_revalidations: VecDeque::new(),
        artifact_validations: VecDeque::new(),
        steps: VecDeque::from([(
            ExecutionStepResult {
                summary: "step deploy-branch-sync failed during local-head".to_owned(),
                evidence: Some(serde_json::json!({
                    "failure_phase": "local-head",
                    "process_category": "validation",
                })),
                cannot_claim: vec![
                    THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned(),
                    GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM.to_owned(),
                ],
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::new("safe sync failure")),
        )]),
    };

    let outcome = execute_with_adapter(
        exact_claim_plan(vec![step(StepId::DeployBranchSync, false)]),
        &mut adapter,
    );

    assert_eq!(
        outcome.report.cannot_claim,
        INITIAL_CANNOT_CLAIM
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
}
