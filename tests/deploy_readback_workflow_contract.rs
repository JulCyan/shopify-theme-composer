use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use shopify_theme_composer::deploy::artifact::DeployArtifactReport;
use shopify_theme_composer::deploy::execution::{
    DeploymentStatus, ExecutionAdapter, ExecutionError, ExecutionStatus, ExecutionStepResult,
    ReadbackArtifactInspection, ReadbackStepRuntime, SystemReadbackStepRuntime,
    execute_with_adapter, run_readback_step_with_runtime,
};
use shopify_theme_composer::deploy::lineage::{LineageOutcome, LineageReport};
use shopify_theme_composer::deploy::plan::{Plan, Step, StepId, StepStatus, ThemeCheckMode};
use shopify_theme_composer::deploy::push::{
    PushGitCall, PushGitOutput, PushGitRunner, PushProcessContext, PushProcessError,
};
use shopify_theme_composer::deploy::readback::{
    FrozenDeployBindingOptions, FrozenReadbackAuthority, GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM,
    GovernedGitKind, GovernedReadbackGitCall, GovernedReadbackGitRunner, GovernedReadbackOptions,
    ReadbackDeliveryError, ReadbackDeliveryOptions, ReadbackDeliveryResult, ReadbackFilesystem,
    ReadbackMetadata, ReadbackPollTimer, ReadbackPollWake, ReadbackResult, ReadbackStatus,
    ShopifyProcessError, TEMP_CLEANUP_CANNOT_CLAIM, ThemePullCommand, ThemePullRunner,
    freeze_governed_readback_with_runner, run_readback_delivery_with,
    validate_frozen_deploy_binding_with_runner,
};
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target, TargetProcessContext,
};

const PARENT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DEPLOY: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const LINEAGE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ARTIFACT: &str = "cccccccccccccccccccccccccccccccccccccccc";
const BLOB_OID: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const ROOT_HASH: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    SuccessAfterThirdScanDrift,
    DriftBetweenFirstAndSecond,
    DriftBetweenSecondAndThird,
    LocalArtifactAuthority,
    InvalidRemotePathBeforeLookup,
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
        if self.scenario == Scenario::InvalidRemotePathBeforeLookup {
            assert_eq!(paths, ["../unsafe"]);
            return Err(ExecutionError::new(
                "readback deploy path is unsafe or non-canonical",
            ));
        }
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

struct LoggedGovernedGitRunner {
    log: Rc<RefCell<Vec<String>>>,
    calls: Vec<GovernedReadbackGitCall>,
    outputs: VecDeque<PushGitOutput>,
}

impl GovernedReadbackGitRunner for LoggedGovernedGitRunner {
    fn run(&mut self, call: GovernedReadbackGitCall) -> PushGitOutput {
        let label = match call.kind {
            GovernedGitKind::CommitParents => "git:commit-parents",
            GovernedGitKind::FirstParentHistory => "git:first-parent-history",
            GovernedGitKind::ListBlob => "git:list-blob",
            GovernedGitKind::ReadBlob => "git:read-blob",
        };
        self.log.borrow_mut().push(label.to_owned());
        self.calls.push(call);
        self.outputs.pop_front().expect("fake governed Git output")
    }
}

struct LoggedPullRunner {
    log: Rc<RefCell<Vec<String>>>,
}

impl ThemePullRunner for LoggedPullRunner {
    fn run_theme_pull(
        &mut self,
        _context: &TargetProcessContext,
        _command: &ThemePullCommand,
    ) -> Result<Vec<u8>, ShopifyProcessError> {
        self.log.borrow_mut().push("pull".to_owned());
        Err(ShopifyProcessError::Start)
    }
}

struct LoggedFilesystem {
    log: Rc<RefCell<Vec<String>>>,
}

impl ReadbackFilesystem for LoggedFilesystem {
    fn create_temp_root(&mut self) -> io::Result<PathBuf> {
        self.log.borrow_mut().push("temp:create".to_owned());
        Ok(PathBuf::from("/synthetic/readback-temp"))
    }

    fn remove_temp_root(&mut self, _path: &Path) -> io::Result<()> {
        self.log.borrow_mut().push("temp:cleanup".to_owned());
        Ok(())
    }

    fn metadata(&mut self, _path: &Path) -> io::Result<ReadbackMetadata> {
        self.log.borrow_mut().push("temp:metadata".to_owned());
        Ok(ReadbackMetadata::non_directory())
    }

    fn read(&mut self, _path: &Path) -> io::Result<Vec<u8>> {
        self.log.borrow_mut().push("temp:read".to_owned());
        Ok(Vec::new())
    }
}

struct StopAfterFirstFailureTimer {
    log: Rc<RefCell<Vec<String>>>,
}

impl ReadbackPollTimer for StopAfterFirstFailureTimer {
    fn start_window(&mut self, _timeout_nanos: i64) {
        self.log.borrow_mut().push("timer:start".to_owned());
    }

    fn wait_after_failure(
        &mut self,
        _context: &TargetProcessContext,
        _interval_nanos: i64,
    ) -> ReadbackPollWake {
        self.log.borrow_mut().push("timer:wait".to_owned());
        ReadbackPollWake::Done
    }
}

struct LoggedFinalGitRunner {
    log: Rc<RefCell<Vec<String>>>,
}

impl PushGitRunner for LoggedFinalGitRunner {
    fn run(&mut self, _call: PushGitCall) -> PushGitOutput {
        self.log.borrow_mut().push("git:final-cas".to_owned());
        PushGitOutput::failed(PushProcessError::Start, Vec::new())
    }
}

struct DuplicateReadbackRuntime {
    log: Rc<RefCell<Vec<String>>>,
    governed_git: LoggedGovernedGitRunner,
    pull: LoggedPullRunner,
    filesystem: LoggedFilesystem,
    timer: StopAfterFirstFailureTimer,
    final_git: LoggedFinalGitRunner,
}

impl DuplicateReadbackRuntime {
    fn new(log: Rc<RefCell<Vec<String>>>, outputs: Vec<PushGitOutput>) -> Self {
        Self {
            governed_git: LoggedGovernedGitRunner {
                log: Rc::clone(&log),
                calls: Vec::new(),
                outputs: outputs.into(),
            },
            pull: LoggedPullRunner {
                log: Rc::clone(&log),
            },
            filesystem: LoggedFilesystem {
                log: Rc::clone(&log),
            },
            timer: StopAfterFirstFailureTimer {
                log: Rc::clone(&log),
            },
            final_git: LoggedFinalGitRunner {
                log: Rc::clone(&log),
            },
            log,
        }
    }
}

impl ReadbackStepRuntime for DuplicateReadbackRuntime {
    fn validate_artifact_governance(
        &mut self,
        _plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError> {
        self.log
            .borrow_mut()
            .push("runtime:artifact-validate".to_owned());
        Ok(())
    }

    fn inspect_artifact(
        &mut self,
        _plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<ReadbackArtifactInspection, ExecutionError> {
        self.log
            .borrow_mut()
            .push("runtime:artifact-inspect".to_owned());
        Ok(ReadbackArtifactInspection {
            root_sha256: ROOT_HASH.to_owned(),
            files: BTreeMap::new(),
        })
    }

    fn validate_remote_binding(
        &mut self,
        options: &FrozenDeployBindingOptions,
    ) -> Result<(), ExecutionError> {
        self.log.borrow_mut().push("binding:start".to_owned());
        validate_frozen_deploy_binding_with_runner(options, &mut self.governed_git)
            .map_err(|error| ExecutionError::new(error.to_string()))?;
        self.log.borrow_mut().push("binding:passed".to_owned());
        Ok(())
    }

    fn freeze_remote_authority(
        &mut self,
        options: &GovernedReadbackOptions,
        paths: &[String],
    ) -> Result<FrozenReadbackAuthority, ExecutionError> {
        self.log.borrow_mut().push("freeze:start".to_owned());
        let authority =
            freeze_governed_readback_with_runner(options, paths, &mut self.governed_git)
                .map_err(|error| ExecutionError::new(error.to_string()))?;
        self.log.borrow_mut().push("freeze:passed".to_owned());
        Ok(authority)
    }

    fn deliver(
        &mut self,
        options: ReadbackDeliveryOptions,
        target_context: &TargetProcessContext,
        push_context: &PushProcessContext,
    ) -> (ReadbackDeliveryResult, Option<ReadbackDeliveryError>) {
        self.log.borrow_mut().push("deliver:start".to_owned());
        run_readback_delivery_with(
            options,
            target_context,
            push_context,
            &mut self.pull,
            &mut self.filesystem,
            &mut self.timer,
            &mut self.final_git,
        )
    }
}

struct DuplicateWorkflowAdapter {
    artifact: DeployArtifactReport,
    lineage: LineageReport,
    runtime: DuplicateReadbackRuntime,
    log: Rc<RefCell<Vec<String>>>,
    source_calls: usize,
    artifact_validations: usize,
}

impl ExecutionAdapter for DuplicateWorkflowAdapter {
    fn source_commit(&mut self) -> Result<String, ExecutionError> {
        self.source_calls += 1;
        self.log.borrow_mut().push(
            if self.source_calls == 1 {
                "source:before"
            } else {
                "source:after"
            }
            .to_owned(),
        );
        Ok(PARENT.to_owned())
    }

    fn validate_execution(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        self.log.borrow_mut().push("validate-execution".to_owned());
        Ok(())
    }

    fn revalidate_source_branch_gate(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        self.log.borrow_mut().push("source-revalidation".to_owned());
        Ok(())
    }

    fn validate_artifact_report(
        &mut self,
        _plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError> {
        self.artifact_validations += 1;
        self.log
            .borrow_mut()
            .push(format!("artifact-validate:{}", self.artifact_validations));
        Ok(())
    }

    fn run_step(
        &mut self,
        step: &Step,
        plan: &Plan,
    ) -> (ExecutionStepResult, Option<ExecutionError>) {
        match step.id {
            StepId::Artifact => {
                self.log.borrow_mut().push("step:artifact".to_owned());
                (
                    ExecutionStepResult {
                        summary: "artifact child passed".to_owned(),
                        artifact_report: Some(self.artifact.clone()),
                        ..ExecutionStepResult::default()
                    },
                    None,
                )
            }
            StepId::ArtifactLineageMerge => {
                self.log.borrow_mut().push("step:lineage".to_owned());
                (
                    ExecutionStepResult {
                        summary: "lineage child passed".to_owned(),
                        lineage_report: Some(self.lineage.clone()),
                        ..ExecutionStepResult::default()
                    },
                    None,
                )
            }
            StepId::Readback => {
                self.log.borrow_mut().push("step:readback".to_owned());
                run_readback_step_with_runtime(
                    &mut self.runtime,
                    plan,
                    Some(&self.artifact),
                    Some(&self.lineage),
                    &TargetProcessContext::background(),
                    &PushProcessContext::background(),
                )
            }
            _ => panic!("unexpected duplicate workflow step"),
        }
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
        connected_origin: b"ssh://synthetic@example.invalid/theme.git".to_vec(),
        connected_push_urls: vec![b"ssh://synthetic@example.invalid/theme.git".to_vec()],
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

fn governed_success(output: impl Into<Vec<u8>>) -> PushGitOutput {
    PushGitOutput::success(output)
}

fn governed_missing() -> PushGitOutput {
    governed_success(Vec::new())
}

fn governed_tree(path: &str) -> PushGitOutput {
    governed_success(format!("100644 blob {BLOB_OID}\t{path}\0").into_bytes())
}

fn governed_parents(parents: &[&str]) -> PushGitOutput {
    governed_success(format!("{}\n", parents.join(" ")).into_bytes())
}

fn governed_missing_with_boundary(path: &str) -> Vec<PushGitOutput> {
    vec![
        governed_missing(),
        governed_parents(&[PARENT, ARTIFACT]),
        governed_parents(&[]),
        governed_tree(path),
        governed_success(b"historical boundary bytes".to_vec()),
    ]
}

fn run_duplicate_lineage_workflow(
    path: &str,
    governed_outputs: Vec<PushGitOutput>,
) -> (
    shopify_theme_composer::deploy::execution::ExecutionOutcome,
    DuplicateWorkflowAdapter,
) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut lineage = lineage_report();
    lineage.readback_paths = Some(vec![path.to_owned(), path.to_owned()]);
    let mut configured = plan();
    configured.steps = vec![
        step(StepId::Artifact),
        step(StepId::ArtifactLineageMerge),
        step(StepId::Readback),
    ];
    let mut adapter = DuplicateWorkflowAdapter {
        artifact: artifact_report(),
        lineage,
        runtime: DuplicateReadbackRuntime::new(Rc::clone(&log), governed_outputs),
        log,
        source_calls: 0,
        artifact_validations: 0,
    };
    let outcome = execute_with_adapter(configured, &mut adapter);
    (outcome, adapter)
}

fn duplicate_workflow_prefix() -> Vec<String> {
    [
        "source:before",
        "validate-execution",
        "step:artifact",
        "artifact-validate:1",
        "source-revalidation",
        "artifact-validate:2",
        "step:lineage",
        "artifact-validate:3",
        "step:readback",
        "runtime:artifact-validate",
        "runtime:artifact-inspect",
        "binding:start",
        "git:commit-parents",
        "binding:passed",
        "freeze:start",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[test]
fn co_mutated_present_duplicate_stops_after_two_authority_git_calls_in_serial_workflow() {
    let path = "assets/theme.js";
    let outputs = vec![
        governed_parents(&[PARENT, ARTIFACT]),
        governed_tree(path),
        governed_success(b"governed present bytes".to_vec()),
    ];
    let (outcome, adapter) = run_duplicate_lineage_workflow(path, outputs);

    let mut expected_log = duplicate_workflow_prefix();
    expected_log.extend(
        ["git:list-blob", "git:read-blob", "source:after"]
            .into_iter()
            .map(str::to_owned),
    );
    assert_eq!(adapter.log.borrow().as_slice(), expected_log.as_slice());
    assert_eq!(adapter.runtime.governed_git.calls.len(), 3);
    assert_eq!(
        adapter
            .runtime
            .governed_git
            .calls
            .iter()
            .map(|call| call.kind)
            .collect::<Vec<_>>(),
        [
            GovernedGitKind::CommitParents,
            GovernedGitKind::ListBlob,
            GovernedGitKind::ReadBlob,
        ]
    );
    assert!(adapter.runtime.governed_git.outputs.is_empty());
    assert_eq!(
        outcome.report.plan.readback_paths,
        [path.to_owned(), path.to_owned()]
    );
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[2].evidence,
        Some(serde_json::json!({
            "failure_phase": "expected-freeze",
            "process_category": "validation",
        }))
    );
    assert!(
        outcome
            .report
            .cannot_claim
            .contains(&GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM.to_owned())
    );
    assert!(
        !outcome
            .report
            .cannot_claim
            .contains(&TEMP_CLEANUP_CANNOT_CLAIM.to_owned())
    );
}

#[test]
fn co_mutated_missing_duplicate_runs_ten_authority_git_calls_then_fails_before_temp() {
    let path = "blocks/retired.liquid";
    let mut outputs = vec![governed_parents(&[PARENT, ARTIFACT])];
    outputs.extend(governed_missing_with_boundary(path));
    outputs.extend(governed_missing_with_boundary(path));
    let (outcome, adapter) = run_duplicate_lineage_workflow(path, outputs);

    let authority_kinds = [
        GovernedGitKind::ListBlob,
        GovernedGitKind::CommitParents,
        GovernedGitKind::CommitParents,
        GovernedGitKind::ListBlob,
        GovernedGitKind::ReadBlob,
        GovernedGitKind::ListBlob,
        GovernedGitKind::CommitParents,
        GovernedGitKind::CommitParents,
        GovernedGitKind::ListBlob,
        GovernedGitKind::ReadBlob,
    ];
    assert_eq!(adapter.runtime.governed_git.calls.len(), 11);
    assert_eq!(
        adapter.runtime.governed_git.calls[0].kind,
        GovernedGitKind::CommitParents
    );
    assert_eq!(
        adapter.runtime.governed_git.calls[1..]
            .iter()
            .map(|call| call.kind)
            .collect::<Vec<_>>(),
        authority_kinds
    );
    assert!(adapter.runtime.governed_git.outputs.is_empty());

    let mut expected_log = duplicate_workflow_prefix();
    expected_log.extend(
        [
            "git:list-blob",
            "git:commit-parents",
            "git:commit-parents",
            "git:list-blob",
            "git:read-blob",
            "git:list-blob",
            "git:commit-parents",
            "git:commit-parents",
            "git:list-blob",
            "git:read-blob",
            "freeze:passed",
            "deliver:start",
            "timer:start",
            "timer:wait",
            "source:after",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    assert_eq!(adapter.log.borrow().as_slice(), expected_log.as_slice());
    assert!(
        !adapter
            .log
            .borrow()
            .iter()
            .any(|event| event.starts_with("temp:") || event == "pull")
    );
    assert_eq!(
        outcome.report.plan.readback_paths,
        [path.to_owned(), path.to_owned()]
    );
    assert_eq!(outcome.report.steps[0].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.steps[1].status, Some(StepStatus::Passed));
    assert_eq!(outcome.report.steps[2].status, Some(StepStatus::Failed));
    assert_eq!(
        outcome.report.steps[2].evidence,
        Some(serde_json::json!({
            "failure_phase": "pull-polling",
            "process_category": "validation",
        }))
    );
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
    assert!(
        outcome
            .report
            .cannot_claim
            .contains(&GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM.to_owned())
    );
    assert!(
        outcome
            .report
            .cannot_claim
            .contains(&TEMP_CLEANUP_CANNOT_CLAIM.to_owned())
    );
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
    assert_eq!(result.readback_poll_interval_nanos, Some(5_000_000_000));
    assert_eq!(result.readback_poll_timeout_nanos, Some(120_000_000_000));
    assert_eq!(result.cannot_claim, [TEMP_CLEANUP_CANNOT_CLAIM.to_owned()]);
}

#[test]
fn invalid_first_remote_path_fails_before_governed_blob_lookup_limitation_exists() {
    let mut configured = plan();
    configured.readback_paths = vec!["../unsafe".to_owned()];
    let artifact = artifact_report();
    let lineage = lineage_report();
    let mut runtime = FakeReadbackRuntime {
        scenario: Scenario::InvalidRemotePathBeforeLookup,
        log: Rc::new(RefCell::new(Vec::new())),
        fail_second_scan: false,
        current_dist_bytes: b"local-artifact-bytes".to_vec(),
        delivered_commit_bytes: false,
    };

    let (result, error) = run_readback_step_with_runtime(
        &mut runtime,
        &configured,
        Some(&artifact),
        Some(&lineage),
        &TargetProcessContext::background(),
        &PushProcessContext::background(),
    );

    assert!(error.is_some());
    assert_eq!(
        runtime.log.borrow().as_slice(),
        ["scan2", "scan3", "binding", "git-freeze"]
    );
    assert!(!runtime.delivered_commit_bytes);
    assert!(result.cannot_claim.is_empty());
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
