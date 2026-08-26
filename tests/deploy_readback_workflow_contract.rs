use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use shopify_theme_composer::deploy::artifact::DeployArtifactReport;
use shopify_theme_composer::deploy::execution::{
    DeploymentStatus, ExecutionAdapter, ExecutionError, ExecutionStatus, ExecutionStepResult,
    ReadbackArtifactInspection, ReadbackStepRuntime, SystemReadbackStepRuntime,
    execute_with_adapter, run_readback_step_with_runtime,
};
use shopify_theme_composer::deploy::lineage::{LineageOutcome, LineageReport};
use shopify_theme_composer::deploy::plan::{Plan, Step, StepId, StepStatus, ThemeCheckMode};
use shopify_theme_composer::deploy::push::PushProcessContext;
use shopify_theme_composer::deploy::readback::{
    FrozenDeployBindingOptions, FrozenReadbackAuthority, GovernedReadbackOptions,
    ReadbackDeliveryError, ReadbackDeliveryOptions, ReadbackDeliveryResult, ReadbackResult,
    ReadbackStatus,
};
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target, TargetProcessContext,
};

const PARENT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DEPLOY: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const LINEAGE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ARTIFACT: &str = "cccccccccccccccccccccccccccccccccccccccc";
const ROOT_HASH: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    SuccessAfterThirdScanDrift,
    DriftBetweenFirstAndSecond,
    DriftBetweenSecondAndThird,
    LocalArtifactAuthority,
}

struct FakeReadbackRuntime {
    scenario: Scenario,
    log: Rc<RefCell<Vec<&'static str>>>,
    fail_second_scan: bool,
    current_dist_bytes: Vec<u8>,
    delivered_commit_bytes: bool,
}

impl ReadbackStepRuntime for FakeReadbackRuntime {
    fn validate_artifact_governance(
        &mut self,
        _plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError> {
        self.log.borrow_mut().push("scan2");
        if self.fail_second_scan {
            Err(ExecutionError::new(
                "artifact changed between executor precheck and RunStep validation",
            ))
        } else {
            Ok(())
        }
    }

    fn inspect_artifact(
        &mut self,
        _plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<ReadbackArtifactInspection, ExecutionError> {
        self.log.borrow_mut().push("scan3");
        let root_sha256 = if self.scenario == Scenario::DriftBetweenSecondAndThird {
            "e".repeat(64)
        } else {
            ROOT_HASH.to_owned()
        };
        Ok(ReadbackArtifactInspection {
            root_sha256,
            files: BTreeMap::from([(
                "layout/theme.liquid".to_owned(),
                self.current_dist_bytes.clone(),
            )]),
        })
    }

    fn validate_remote_binding(
        &mut self,
        options: &FrozenDeployBindingOptions,
    ) -> Result<(), ExecutionError> {
        self.log.borrow_mut().push("binding");
        assert_eq!(
            options.connected_root,
            PathBuf::from("/synthetic/connected")
        );
        assert_ne!(options.connected_root, PathBuf::from("/synthetic/project"));
        assert_eq!(options.deploy_commit, DEPLOY);
        assert_eq!(options.deploy_ref, PARENT);
        assert_eq!(options.lineage_commit, LINEAGE);
        assert_eq!(options.artifact_commit, ARTIFACT);
        assert_eq!(options.outcome, LineageOutcome::Merged);
        if self.scenario == Scenario::SuccessAfterThirdScanDrift {
            self.current_dist_bytes = b"post-third-scan-dist-drift".to_vec();
        }
        Ok(())
    }

    fn freeze_remote_authority(
        &mut self,
        options: &GovernedReadbackOptions,
        paths: &[String],
    ) -> Result<FrozenReadbackAuthority, ExecutionError> {
        self.log.borrow_mut().push("git-freeze");
        assert_eq!(
            options.connected_root,
            PathBuf::from("/synthetic/connected")
        );
        assert_eq!(paths, ["layout/theme.liquid"]);
        Ok(FrozenReadbackAuthority {
            expected_files: BTreeMap::from([(
                "layout/theme.liquid".to_owned(),
                b"governed-commit-bytes".to_vec(),
            )]),
            expected_missing_paths: Vec::new(),
        })
    }

    fn deliver(
        &mut self,
        options: ReadbackDeliveryOptions,
        _target_context: &TargetProcessContext,
        _push_context: &PushProcessContext,
    ) -> (ReadbackDeliveryResult, Option<ReadbackDeliveryError>) {
        self.log.borrow_mut().push("pull");
        assert_eq!(
            options.connected_root,
            PathBuf::from("/synthetic/connected")
        );
        let expected = options
            .pull
            .expected_files
            .as_ref()
            .and_then(|files| files.get("layout/theme.liquid"))
            .map(Vec::as_slice);
        if options.remote_write {
            assert_eq!(expected, Some(b"governed-commit-bytes".as_slice()));
            assert_ne!(expected, Some(self.current_dist_bytes.as_slice()));
            assert_eq!(options.readback_expected_source, "governed_deploy_commit");
            assert_eq!(options.readback_expected_deploy_commit, DEPLOY);
        } else {
            assert_eq!(expected, Some(self.current_dist_bytes.as_slice()));
            assert_eq!(options.readback_expected_source, "deploy_artifact");
            assert_eq!(options.readback_expected_deploy_commit, "");
            assert_eq!(options.artifact_commit, "");
        }
        self.delivered_commit_bytes = true;
        let readback = ReadbackResult {
            status: ReadbackStatus::Passed,
            theme_id: "42".to_owned(),
            theme_name: "Target Theme".to_owned(),
            role: "unpublished".to_owned(),
            connected_branch: "deploy/main/store/default".to_owned(),
            preview_url: "https://example.myshopify.com?preview_theme_id=42".to_owned(),
            editor_url: "https://example.myshopify.com/admin/themes/42/editor".to_owned(),
            verified_paths: vec!["layout/theme.liquid".to_owned()],
        };
        (
            ReadbackDeliveryResult {
                summary: "Shopify theme readback passed and final remote CAS matched".to_owned(),
                evidence: serde_json::json!({
                    "artifact_commit": ARTIFACT,
                    "artifact_root_sha256": ROOT_HASH,
                    "expected_missing_paths": [],
                    "final_remote_cas_status": "passed",
                    "final_remote_sha": DEPLOY,
                    "readback_attempts": 1,
                    "readback_expected_deploy_commit": DEPLOY,
                    "readback_expected_source": "governed_deploy_commit",
                    "readback_poll_interval": "5s",
                    "readback_poll_timeout": "2m0s",
                    "theme_id": "42",
                    "theme_name": "Target Theme",
                    "verified_paths": ["layout/theme.liquid"],
                }),
                readback: Some(readback),
            },
            None,
        )
    }
}

struct WorkflowAdapter {
    artifact: DeployArtifactReport,
    lineage: LineageReport,
    runtime: FakeReadbackRuntime,
    artifact_validations: usize,
    source_calls: usize,
}

impl ExecutionAdapter for WorkflowAdapter {
    fn source_commit(&mut self) -> Result<String, ExecutionError> {
        self.source_calls += 1;
        Ok(PARENT.to_owned())
    }

    fn validate_execution(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        Ok(())
    }

    fn revalidate_source_branch_gate(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        Ok(())
    }

    fn validate_artifact_report(
        &mut self,
        _plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError> {
        self.artifact_validations += 1;
        match self.artifact_validations {
            1 => self.runtime.log.borrow_mut().push("scan0"),
            2 => {
                self.runtime.log.borrow_mut().push("scan1");
                if self.runtime.scenario == Scenario::DriftBetweenFirstAndSecond {
                    self.runtime.fail_second_scan = true;
                }
            }
            count => panic!("unexpected artifact validation call {count}"),
        }
        Ok(())
    }

    fn run_step(
        &mut self,
        step: &Step,
        plan: &Plan,
    ) -> (ExecutionStepResult, Option<ExecutionError>) {
        match step.id {
            StepId::Artifact => (
                ExecutionStepResult {
                    summary: "artifact child passed".to_owned(),
                    evidence: Some(serde_json::json!({
                        "artifact_published": true,
                        "artifact_root_sha256": ROOT_HASH,
                        "deliverable": true,
                        "evaluation_ref": self.artifact.overlay_governance.evaluation_ref,
                        "evaluation_sha256": self.artifact.overlay_governance.evaluation_sha256,
                    })),
                    artifact_report: Some(self.artifact.clone()),
                    ..ExecutionStepResult::default()
                },
                None,
            ),
            StepId::Readback => run_readback_step_with_runtime(
                &mut self.runtime,
                plan,
                Some(&self.artifact),
                Some(&self.lineage),
                &TargetProcessContext::background(),
                &PushProcessContext::background(),
            ),
            _ => panic!("unexpected workflow step"),
        }
    }
}

fn artifact_report() -> DeployArtifactReport {
    let mut report: DeployArtifactReport =
        serde_json::from_str("{}").expect("empty artifact report projection");
    report.store = "alpha-store".to_owned();
    report.output_root = "/synthetic/project/dist/alpha-store".to_owned();
    report.artifact_published = true;
    report.artifact_root_sha256 = ROOT_HASH.to_owned();
    report.overlay_governance.deliverable = true;
    report.overlay_governance.evaluation_ref =
        ".runtime/deploy-plan/alpha-store/readback-workflow/evaluations/evaluation.json".to_owned();
    report.overlay_governance.evaluation_sha256 = "f".repeat(64);
    report
}

fn lineage_report() -> LineageReport {
    let mut report: LineageReport =
        serde_json::from_str("{}").expect("empty lineage report projection");
    report.store = "alpha-store".to_owned();
    report.dist_root = "/synthetic/project/dist/alpha-store".to_owned();
    report.current_branch = "deploy/main/store/default".to_owned();
    report.parent_commit = PARENT.to_owned();
    report.readback_base = PARENT.to_owned();
    report.artifact_commit = Some(ARTIFACT.to_owned());
    report.artifact_root_sha256 = ROOT_HASH.to_owned();
    report.source_commit = PARENT.to_owned();
    report.outcome = Some(LineageOutcome::Merged);
    report.lineage_commit = Some(LINEAGE.to_owned());
    report.deploy_commit = Some(DEPLOY.to_owned());
    report.readback_paths = Some(vec!["layout/theme.liquid".to_owned()]);
    report.readback_paths_withheld = Some(false);
    report.remote_write = false;
    report
}

fn plan() -> Plan {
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
    let target = Target {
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
    };
    Plan {
        project_root: PathBuf::from("/synthetic/project"),
        store: "alpha-store".to_owned(),
        source_class: "main".to_owned(),
        feature_slug: "default".to_owned(),
        feature_slug_source: "default-feature-slug".to_owned(),
        source_branch_gate: None,
        deploy_branch: requested.expected_connected_branch.clone(),
        dist_root: "/synthetic/project/dist/alpha-store".to_owned(),
        connected_root: "/synthetic/connected".to_owned(),
        connected_origin: "ssh://synthetic@example.invalid/theme.git".to_owned(),
        connected_push_urls: vec!["ssh://synthetic@example.invalid/theme.git".to_owned()],
        theme_check_mode: ThemeCheckMode::None,
        theme_check_config_path: "/synthetic/project/config/theme-check.deploy.yml".to_owned(),
        requested_target: requested,
        target_resolution: Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: false,
            summary: "synthetic target resolved".to_owned(),
            error: None,
        },
        target: Some(target),
        binding_matched: false,
        readback_paths: vec!["layout/theme.liquid".to_owned()],
        steps: vec![step(StepId::Artifact), step(StepId::Readback)],
        remote_write: true,
        requires_confirm: true,
        live_write: false,
        publish_invoked: false,
        cannot_claim: vec!["remote evidence is incomplete".to_owned()],
        deploy_ref: PARENT.to_owned(),
        remote_deploy_ref: PARENT.to_owned(),
        connected_head_before: PARENT.to_owned(),
        run_id: "readback-workflow".to_owned(),
    }
}

fn step(id: StepId) -> Step {
    Step {
        id,
        command: vec!["synthetic-command".to_owned(), id.to_string()],
        remote_write: false,
        required: true,
        summary: "planned summary".to_owned(),
        status: None,
        evidence: None,
    }
}

fn run_scenario(
    scenario: Scenario,
) -> (
    shopify_theme_composer::deploy::execution::ExecutionOutcome,
    WorkflowAdapter,
) {
    let runtime = FakeReadbackRuntime {
        scenario,
        log: Rc::new(RefCell::new(Vec::new())),
        fail_second_scan: false,
        current_dist_bytes: b"artifact-bytes-at-third-scan".to_vec(),
        delivered_commit_bytes: false,
    };
    let mut adapter = WorkflowAdapter {
        artifact: artifact_report(),
        lineage: lineage_report(),
        runtime,
        artifact_validations: 0,
        source_calls: 0,
    };
    let outcome = execute_with_adapter(plan(), &mut adapter);
    (outcome, adapter)
}

#[test]
fn three_scans_precede_binding_freeze_and_post_third_scan_dist_drift_cannot_change_commit_bytes() {
    let (outcome, adapter) = run_scenario(Scenario::SuccessAfterThirdScanDrift);
    assert_eq!(
        adapter.runtime.log.borrow().as_slice(),
        [
            "scan0",
            "scan1",
            "scan2",
            "scan3",
            "binding",
            "git-freeze",
            "pull"
        ]
    );
    assert!(adapter.runtime.delivered_commit_bytes);
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Passed));
    assert_eq!(
        outcome.report.deployment_status,
        DeploymentStatus::ReadbackVerified
    );
    assert_eq!(outcome.report.status, ExecutionStatus::Incomplete);
    assert!(outcome.report.readback.is_some());
}

#[test]
fn drift_between_first_and_second_scan_fails_with_empty_domain_evidence_and_zero_pull() {
    let (outcome, adapter) = run_scenario(Scenario::DriftBetweenFirstAndSecond);
    assert_eq!(
        adapter.runtime.log.borrow().as_slice(),
        ["scan0", "scan1", "scan2"]
    );
    assert!(!adapter.runtime.delivered_commit_bytes);
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[1].evidence,
        Some(serde_json::json!({
            "failure_phase": "expected-freeze",
            "process_category": "validation",
        }))
    );
    assert!(outcome.report.readback.is_none());
}

#[test]
fn drift_between_second_and_third_scan_fails_before_binding_git_and_pull() {
    let (outcome, adapter) = run_scenario(Scenario::DriftBetweenSecondAndThird);
    assert_eq!(
        adapter.runtime.log.borrow().as_slice(),
        ["scan0", "scan1", "scan2", "scan3"]
    );
    assert!(!adapter.runtime.delivered_commit_bytes);
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[1].evidence,
        Some(serde_json::json!({
            "failure_phase": "expected-freeze",
            "process_category": "validation",
        }))
    );
    assert!(outcome.report.readback.is_none());
}

#[test]
fn local_readback_uses_third_scan_artifact_bytes_without_remote_binding_or_git_freeze() {
    let mut configured = plan();
    configured.remote_write = false;
    let artifact = artifact_report();
    let mut runtime = FakeReadbackRuntime {
        scenario: Scenario::LocalArtifactAuthority,
        log: Rc::new(RefCell::new(Vec::new())),
        fail_second_scan: false,
        current_dist_bytes: b"local-artifact-bytes".to_vec(),
        delivered_commit_bytes: false,
    };
    let (result, error) = run_readback_step_with_runtime(
        &mut runtime,
        &configured,
        Some(&artifact),
        None,
        &TargetProcessContext::background(),
        &PushProcessContext::background(),
    );
    assert!(error.is_none());
    assert_eq!(runtime.log.borrow().as_slice(), ["scan2", "scan3", "pull"]);
    assert!(runtime.delivered_commit_bytes);
    assert!(result.readback.is_some());
}

#[cfg(unix)]
#[test]
fn system_scan3_rejects_outside_root_and_symlinked_artifact_ancestors() {
    use std::os::unix::fs::symlink;

    let project = tempfile::tempdir().expect("create contained project");
    let contained_theme = project.path().join("dist/alpha-store");
    fs::create_dir_all(contained_theme.join("layout")).expect("create contained theme root");
    fs::write(
        contained_theme.join("layout/theme.liquid"),
        b"contained artifact bytes",
    )
    .expect("write contained theme file");
    let external = tempfile::tempdir().expect("create external artifact parent");
    let external_theme = external.path().join("alpha-store");
    fs::create_dir_all(external_theme.join("layout")).expect("create external theme root");
    fs::write(
        external_theme.join("layout/theme.liquid"),
        b"external artifact bytes",
    )
    .expect("write external theme file");

    let mut configured = plan();
    configured.project_root = project.path().to_owned();
    let report = artifact_report();
    let mut runtime = SystemReadbackStepRuntime::default();
    configured.dist_root = contained_theme.to_string_lossy().into_owned();
    let inspection = runtime
        .inspect_artifact(&configured, &report)
        .expect("inspect contained theme");
    assert_eq!(
        inspection.files.get("layout/theme.liquid"),
        Some(&b"contained artifact bytes".to_vec())
    );

    configured.dist_root = external_theme.to_string_lossy().into_owned();
    assert!(runtime.inspect_artifact(&configured, &report).is_err());

    let symlink_project = tempfile::tempdir().expect("create symlinked project");
    symlink(external.path(), symlink_project.path().join("dist"))
        .expect("create synthetic dist ancestor symlink");
    configured.project_root = symlink_project.path().to_owned();
    configured.dist_root = symlink_project
        .path()
        .join("dist/alpha-store")
        .to_string_lossy()
        .into_owned();
    assert!(runtime.inspect_artifact(&configured, &report).is_err());
}
