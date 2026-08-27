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
use shopify_theme_composer::deploy::plan::{Plan, Step, StepId, StepStatus, ThemeCheckMode};
use shopify_theme_composer::deploy::push::{
    PushGitCall, PushGitOutput, PushGitRunner, PushResultKind, PushSuccessReport,
};
use shopify_theme_composer::deploy::sync::{
    SyncGitCall, SyncGitOutput, SyncGitRunner, SyncProcessError,
};
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target,
};
use shopify_theme_composer::deploy::theme_check::THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM;

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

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
    report.overlay_governance.evaluation_ref =
        ".runtime/deploy-plan/alpha-store/execution-contract/evaluations/evaluation.json"
            .to_owned();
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
        source_branch_gate: None,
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
    let mut configured = plan(vec![step(StepId::ThemeCheck, false)]);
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
                cannot_claim: vec![THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned()],
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::new("synthetic Theme Check failure")),
        )]),
    };

    let outcome = execute_with_adapter(configured, &mut adapter);

    assert!(outcome.error.is_some());
    assert_eq!(outcome.report.theme_check_status, ThemeCheckStatus::Failed);
    assert!(
        outcome
            .report
            .cannot_claim
            .contains(&THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM.to_owned())
    );
    assert_eq!(
        outcome.report.steps[0].summary,
        "Theme Check failed during parser validation"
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
                    "failure_phase": "pull",
                    "process_category": "nonzero",
                    "exit_status": 17
                })),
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

fn complete_delivery_adapter(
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
        deploy_content_changed: true,
        deploy_delta_path_count: 1,
        deploy_delta_paths: vec!["layout/theme.liquid".to_owned()],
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
                summary: "Shopify readback passed".to_owned(),
                evidence: Some(serde_json::json!({"status": "passed"})),
                readback: Some(serde_json::json!({
                    "status": "passed",
                    "verified_paths": ["layout/theme.liquid"],
                })),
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
    let mut adapter = complete_delivery_adapter(None);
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
fn post_theme_check_failure_keeps_readback_fact_but_marks_delivery_incomplete() {
    let mut adapter = complete_delivery_adapter(Some((
        ExecutionStepResult {
            summary: "Theme Check failed during ratchet".to_owned(),
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::with_exit_code(
            "synthetic post Theme Check failure",
            Some(23),
        )),
    )));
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
            ["remote evidence is incomplete"],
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
fn system_execution_adapter_runs_connected_sync_then_stops_on_artifact_start_failure() {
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
            "process_category": "start",
        }))
    );
    assert_eq!(
        outcome.error.expect("artifact start failure").to_string(),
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
