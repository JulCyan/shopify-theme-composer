//! Serial deploy execution state and structured report projection.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::connected::{
    ConnectedGitCall, ConnectedGitFamily, ConnectedGitRunner, ConnectedProcessError,
    ConnectedRemoteIdentity, SystemConnectedGitRunner, validate_connected_execution_with_runner,
};
use super::plan::{Plan, Step, StepId, StepStatus, ThemeCheckMode};
use super::sync::{SyncGitRunner, synchronize_deploy_branch_with_runner};
use super::target::ResolutionStatus;
use super::unicode15::trim_space;

const REPORT_STAGE: &str = "Shopify Theme Composer deploy execution";
const UNAVAILABLE_COMMIT: &str = "<unavailable-or-noncanonical>";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionStatus {
    Passed,
    Failed,
    Incomplete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentStatus {
    NotStarted,
    Failed,
    Pushed,
    ReadbackVerified,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeCheckStatus {
    NotRequested,
    Pending,
    Passed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ExecutionReport {
    pub schema_version: i32,
    pub stage: &'static str,
    pub status: ExecutionStatus,
    pub deployment_status: DeploymentStatus,
    pub theme_check_status: ThemeCheckStatus,
    pub plan: Plan,
    pub source_commit_before: String,
    pub source_commit_after: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deploy_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pushed_ref: Option<String>,
    pub steps: Vec<Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readback: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    pub cannot_claim: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionError {
    context: String,
    discovered_exit_code: Option<i32>,
}

impl ExecutionError {
    pub fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            discovered_exit_code: None,
        }
    }

    pub fn with_exit_code(context: impl Into<String>, exit_code: Option<i32>) -> Self {
        Self {
            context: context.into(),
            discovered_exit_code: exit_code.filter(|code| *code > 0),
        }
    }

    pub const fn exit_code(&self) -> i32 {
        match self.discovered_exit_code {
            Some(code) => code,
            None => 1,
        }
    }
}

impl fmt::Display for ExecutionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for ExecutionError {}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExecutionStepResult {
    pub summary: String,
    pub evidence: Option<serde_json::Value>,
    pub connected_head_before: Option<String>,
    pub remote_deploy_ref: Option<String>,
    pub deploy_ref: Option<String>,
    pub deploy_commit: Option<String>,
    pub pushed_ref: Option<String>,
    pub readback: Option<serde_json::Value>,
}

pub trait ExecutionAdapter {
    fn source_commit(&mut self) -> Result<String, ExecutionError>;

    fn validate_execution(&mut self, plan: &Plan) -> Result<(), ExecutionError>;

    fn run_step(
        &mut self,
        step: &Step,
        plan: &Plan,
    ) -> (ExecutionStepResult, Option<ExecutionError>);
}

pub struct SystemExecutionAdapter<Runner = SystemConnectedGitRunner> {
    root: PathBuf,
    runner: Runner,
}

impl SystemExecutionAdapter<SystemConnectedGitRunner> {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            runner: SystemConnectedGitRunner,
        }
    }
}

impl<Runner> SystemExecutionAdapter<Runner> {
    pub fn with_runner(root: PathBuf, runner: Runner) -> Self {
        Self { root, runner }
    }

    pub const fn runner(&self) -> &Runner {
        &self.runner
    }
}

impl<Runner: ConnectedGitRunner + SyncGitRunner> ExecutionAdapter
    for SystemExecutionAdapter<Runner>
{
    fn source_commit(&mut self) -> Result<String, ExecutionError> {
        let root = if self.root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            &self.root
        };
        let output = ConnectedGitRunner::run(
            &mut self.runner,
            ConnectedGitCall {
                root: root.to_path_buf(),
                arguments: ["rev-parse", "HEAD"]
                    .into_iter()
                    .map(OsString::from)
                    .collect(),
                family: ConnectedGitFamily::StdoutOutput,
            },
        )
        .map_err(source_process_error)?;
        Ok(trim_space(&String::from_utf8_lossy(&output)).to_owned())
    }

    fn validate_execution(&mut self, plan: &Plan) -> Result<(), ExecutionError> {
        let Some(target) = plan
            .target
            .as_ref()
            .filter(|_| plan.target_resolution.status == ResolutionStatus::Resolved)
        else {
            return Err(ExecutionError::new(
                "resolved Shopify target is required before deploy execution",
            ));
        };
        if plan.requested_target.expected_connected_branch != plan.deploy_branch {
            return Err(ExecutionError::new(
                "declared Shopify connector branch must match the deploy branch",
            ));
        }
        if target.connected_branch != plan.deploy_branch {
            return Err(ExecutionError::new(
                "resolved Shopify target connector branch must match the deploy branch",
            ));
        }
        let frozen_identity = ConnectedRemoteIdentity {
            fetch_url: plan.connected_origin.clone(),
            push_urls: plan.connected_push_urls.clone(),
        };
        validate_connected_execution_with_runner(
            &plan.project_root,
            Path::new(&plan.connected_root),
            &plan.deploy_branch,
            &frozen_identity,
            &mut self.runner,
        )
        .map_err(|error| ExecutionError::with_exit_code(error.to_string(), error.exit_code()))
    }

    fn run_step(
        &mut self,
        step: &Step,
        plan: &Plan,
    ) -> (ExecutionStepResult, Option<ExecutionError>) {
        if step.id == StepId::DeployBranchSync {
            let source_root = if self.root.as_os_str().is_empty() {
                Path::new(".")
            } else {
                &self.root
            };
            let (result, error) = synchronize_deploy_branch_with_runner(
                source_root,
                Path::new(&plan.connected_root),
                &plan.deploy_branch,
                &mut self.runner,
            );
            return (
                ExecutionStepResult {
                    summary: result.summary,
                    evidence: Some(result.evidence),
                    connected_head_before: nonempty(result.connected_head_before),
                    remote_deploy_ref: nonempty(result.remote_deploy_ref),
                    deploy_ref: nonempty(result.deploy_ref),
                    ..ExecutionStepResult::default()
                },
                error.map(|error| {
                    ExecutionError::with_exit_code(error.to_string(), Some(error.exit_code()))
                }),
            );
        }
        let failure_phase = match step.id {
            StepId::Artifact | StepId::ArtifactLineageMerge => "command",
            StepId::ThemeCheck => "input-freeze",
            StepId::Push => "command-binding",
            StepId::Readback => "path-authority",
            StepId::DeployBranchSync => unreachable!("sync is dispatched above"),
        };
        (
            ExecutionStepResult {
                summary: format!("step {} failed during {failure_phase}", step.id),
                evidence: Some(serde_json::json!({
                    "failure_phase": failure_phase,
                    "process_category": "validation"
                })),
                ..ExecutionStepResult::default()
            },
            Some(ExecutionError::new(
                "deploy-step-execution-unavailable: this deploy step is not implemented yet; no remote write was attempted",
            )),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecutionOutcome {
    pub report: ExecutionReport,
    pub error: Option<ExecutionError>,
}

pub fn new_execution_report(plan: Plan, source_commit: &str) -> ExecutionReport {
    let mut steps = plan.steps.clone();
    for step in &mut steps {
        step.status = Some(StepStatus::Pending);
    }
    let theme_check_status = if plan.theme_check_mode == ThemeCheckMode::None {
        ThemeCheckStatus::NotRequested
    } else {
        ThemeCheckStatus::Pending
    };
    ExecutionReport {
        schema_version: 1,
        stage: REPORT_STAGE,
        status: ExecutionStatus::Incomplete,
        deployment_status: DeploymentStatus::NotStarted,
        theme_check_status,
        source_commit_before: source_commit.to_owned(),
        source_commit_after: source_commit.to_owned(),
        deploy_commit: None,
        pushed_ref: None,
        steps,
        readback: None,
        stop_reason: None,
        cannot_claim: plan.cannot_claim.clone(),
        plan,
    }
}

pub fn execute_with_adapter<Adapter: ExecutionAdapter>(
    mut plan: Plan,
    adapter: &mut Adapter,
) -> ExecutionOutcome {
    let source_before = safe_source_commit(adapter.source_commit());
    let mut report = new_execution_report(plan.clone(), &source_before);

    if let Err(error) = adapter.validate_execution(&plan) {
        report.status = ExecutionStatus::Failed;
        report.stop_reason = Some(error.to_string());
        mark_all(&mut report.steps, StepStatus::Skipped);
        report.source_commit_after = source_after(adapter, &source_before);
        return ExecutionOutcome {
            report,
            error: Some(error),
        };
    }

    if plan.target_resolution.status != ResolutionStatus::Resolved || plan.target.is_none() {
        let error = ExecutionError::new(format!(
            "target resolution failed: {}",
            plan.target_resolution.summary
        ));
        report.status = ExecutionStatus::Failed;
        report.stop_reason = Some(error.to_string());
        mark_all(&mut report.steps, StepStatus::Skipped);
        return ExecutionOutcome {
            report,
            error: Some(error),
        };
    }

    for index in 0..plan.steps.len() {
        let step = plan.steps[index].clone();
        let (result, error) = adapter.run_step(&step, &plan);
        if let Some(error) = error {
            report.status = if step.remote_write
                || report.pushed_ref.is_some()
                || step.id == StepId::Readback
            {
                ExecutionStatus::Incomplete
            } else {
                ExecutionStatus::Failed
            };
            report.stop_reason = Some(format!("{} failed: {error}", step.id));
            if step.id == StepId::ThemeCheck {
                report.theme_check_status = ThemeCheckStatus::Failed;
            }
            if report.deployment_status == DeploymentStatus::NotStarted
                && step.id != StepId::ThemeCheck
            {
                report.deployment_status = DeploymentStatus::Failed;
            }
            report.steps[index].status = Some(StepStatus::Failed);
            report.steps[index].summary = error.to_string();
            if evidence_present(result.evidence.as_ref()) {
                report.steps[index].evidence = result.evidence;
            }
            if !trim_space(&result.summary).is_empty() {
                report.steps[index].summary = result.summary;
            }
            mark_all(&mut report.steps[index + 1..], StepStatus::Skipped);
            report.source_commit_after = source_after(adapter, &source_before);
            return ExecutionOutcome {
                report,
                error: Some(error),
            };
        }

        if step.id == StepId::DeployBranchSync && result.deploy_ref.is_some() {
            let identities = (
                result.connected_head_before.as_deref(),
                result.remote_deploy_ref.as_deref(),
                result.deploy_ref.as_deref(),
            );
            let (Some(local), Some(remote), Some(merged)) = identities else {
                return incomplete_sync_outcome(report, index);
            };
            if !canonical_sha(local) || !canonical_sha(remote) || !canonical_sha(merged) {
                return incomplete_sync_outcome(report, index);
            }
            plan.connected_head_before = local.to_owned();
            plan.remote_deploy_ref = remote.to_owned();
            plan.deploy_ref = merged.to_owned();
            update_step_flag(
                &mut plan.steps,
                StepId::ArtifactLineageMerge,
                "--expected-parent",
                merged,
            );
            update_step_flag(
                &mut plan.steps,
                StepId::ArtifactLineageMerge,
                "--readback-base",
                remote,
            );
            update_step_flag(
                &mut report.steps,
                StepId::ArtifactLineageMerge,
                "--expected-parent",
                merged,
            );
            update_step_flag(
                &mut report.steps,
                StepId::ArtifactLineageMerge,
                "--readback-base",
                remote,
            );
            report.plan.connected_head_before = local.to_owned();
            report.plan.remote_deploy_ref = remote.to_owned();
            report.plan.deploy_ref = merged.to_owned();
            report.plan.steps.clone_from(&plan.steps);
        }

        report.steps[index].status = Some(StepStatus::Passed);
        report.steps[index].summary = result.summary;
        report.steps[index].evidence = result.evidence;
        if step.id == StepId::ThemeCheck {
            report.theme_check_status = ThemeCheckStatus::Passed;
        }
        if let Some(deploy_commit) = result.deploy_commit.filter(|value| canonical_sha(value)) {
            report.deploy_commit = Some(deploy_commit);
        }
        if let Some(pushed_ref) = result.pushed_ref {
            report.pushed_ref = Some(pushed_ref);
            report.deployment_status = DeploymentStatus::Pushed;
        }
        if let Some(readback) = result.readback {
            if readback_passed(&readback) {
                report.deployment_status = DeploymentStatus::ReadbackVerified;
            }
            report.readback = Some(readback);
        }
    }

    report.source_commit_after = source_after(adapter, &source_before);
    if !execution_has_full_evidence(&report) {
        let error = ExecutionError::new(
            "deploy execution completed without full commit/push/readback evidence",
        );
        report.status = ExecutionStatus::Incomplete;
        report.stop_reason = Some(error.to_string());
        return ExecutionOutcome {
            report,
            error: Some(error),
        };
    }
    report.status = ExecutionStatus::Passed;
    ExecutionOutcome {
        report,
        error: None,
    }
}

fn incomplete_sync_outcome(mut report: ExecutionReport, index: usize) -> ExecutionOutcome {
    let error = ExecutionError::new("deploy branch sync returned incomplete L0/D0/M0 identities");
    report.status = ExecutionStatus::Failed;
    report.stop_reason = Some(error.to_string());
    report.steps[index].status = Some(StepStatus::Failed);
    report.steps[index].summary =
        "step deploy-branch-sync failed during result-identity".to_owned();
    report.steps[index].evidence = Some(serde_json::json!({
        "failure_phase": "result-identity",
        "process_category": "validation"
    }));
    mark_all(&mut report.steps[index + 1..], StepStatus::Skipped);
    ExecutionOutcome {
        report,
        error: Some(error),
    }
}

fn safe_source_commit(result: Result<String, ExecutionError>) -> String {
    result
        .ok()
        .filter(|value| canonical_sha(value))
        .unwrap_or_else(|| UNAVAILABLE_COMMIT.to_owned())
}

fn nonempty(value: String) -> Option<String> {
    (!trim_space(&value).is_empty()).then_some(value)
}

fn source_process_error(error: ConnectedProcessError) -> ExecutionError {
    let context = match error {
        ConnectedProcessError::Start => {
            "source-commit-git-start-failed: unable to start Git; verify local Git and retry"
                .to_owned()
        }
        ConnectedProcessError::Exit(Some(code)) if code > 0 => format!(
            "source-commit-git-exit: Git exited with status {code}; verify local Git and retry"
        ),
        ConnectedProcessError::Exit(_) => "source-commit-git-exit: Git terminated without a positive exit status; verify local Git and retry".to_owned(),
        ConnectedProcessError::Wait => "source-commit-git-wait-failed: unable to reap Git; verify local Git and retry".to_owned(),
        ConnectedProcessError::Capture => "source-commit-git-capture-failed: unable to capture Git output; verify local Git and retry".to_owned(),
    };
    ExecutionError::with_exit_code(context, error.exit_code())
}

fn source_after<Adapter: ExecutionAdapter>(adapter: &mut Adapter, fallback: &str) -> String {
    adapter
        .source_commit()
        .ok()
        .filter(|value| canonical_sha(value))
        .unwrap_or_else(|| fallback.to_owned())
}

fn canonical_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn evidence_present(value: Option<&serde_json::Value>) -> bool {
    match value {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Object(values)) => !values.is_empty(),
        Some(_) => true,
    }
}

fn readback_passed(value: &serde_json::Value) -> bool {
    value.get("status").and_then(serde_json::Value::as_str) == Some("passed")
}

fn execution_has_full_evidence(report: &ExecutionReport) -> bool {
    report.deploy_commit.is_some()
        && report.pushed_ref.is_some()
        && report.readback.as_ref().is_some_and(readback_passed)
}

fn mark_all(steps: &mut [Step], status: StepStatus) {
    for step in steps {
        step.status = Some(status);
    }
}

fn update_step_flag(steps: &mut [Step], id: StepId, flag: &str, value: &str) {
    for step in steps.iter_mut().filter(|step| step.id == id) {
        let Some(index) = step.command.iter().position(|token| token == flag) else {
            continue;
        };
        if let Some(current) = step.command.get_mut(index + 1) {
            current.clear();
            current.push_str(value);
        }
    }
}
