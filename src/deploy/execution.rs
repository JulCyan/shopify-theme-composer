//! Serial deploy execution state and structured report projection.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::composition::tree::{TreeKind, freeze_tree_contained};

use super::artifact::{DeployArtifactReport, validate_report as validate_deploy_artifact_report};
use super::connected::{
    ConnectedGitCall, ConnectedGitFamily, ConnectedGitRunner, ConnectedProcessContext,
    ConnectedProcessError, ConnectedRemoteIdentity, SystemConnectedGitRunner,
    validate_connected_execution_with_runner,
};
use super::lineage::{
    LineageConsumerFailurePhase, LineageConsumerOptions, LineageOutcome, LineageReport,
    consume_lineage_runtime_report_staged, project_safe_theme_path,
    revalidate_governed_lineage_staged,
};
use super::plan::{Plan, Step, StepId, StepStatus, ThemeCheckMode, readback_command};
use super::push::{
    PushGitRunner, PushOptions, PushProcessContext, PushSuccessReport, SystemPushGitRunner,
    push_governed_deploy_with_runner,
};
use super::readback::{
    FrozenDeployBindingOptions, FrozenReadbackAuthority, GovernedReadbackOptions,
    ReadbackDeliveryError, ReadbackDeliveryOptions, ReadbackDeliveryResult,
    SystemGovernedReadbackGitRunner, SystemReadbackFilesystem, SystemReadbackPollTimer,
    SystemThemePullRunner, clean_readback_path, freeze_governed_readback_with_runner,
    run_readback_delivery_with, validate_frozen_deploy_binding_with_runner,
};
use super::runtime::Run;
use super::source_gate::{SourceBranchGateStatus, inspect_source_branch_gate_with_git};
use super::sync::{
    SyncGitRunner, SyncProcessContext, synchronize_deploy_branch_with_runner_and_context,
};
use super::target::{ResolutionStatus, TargetProcessContext, revalidate_shopify_target};
use super::theme_check::{ThemeCheckCandidateAuthority, run_theme_check_workflow};
use super::unicode15::trim_space;

const REPORT_STAGE: &str = "Shopify Theme Composer deploy execution";
const UNAVAILABLE_COMMIT: &str = "<unavailable-or-noncanonical>";
const CONNECTED_ORIGIN_SAMPLE_LIMITATION: &str =
    "connected origin identity samples do not bind subsequent Git network children";
const SOURCE_OBJECT_RESIDUE_LIMITATION: &str =
    "source object database may retain objects from local commit-availability fetch after failure";
const RUNTIME_READER_PREFLIGHT_LIMITATION: &str = "runtime manifest and artifact validation symlink preflight does not bind subsequent file reads";
const RUNTIME_READER_FINAL_READ_LIMITATION: &str =
    "runtime step report final read is not identity-bound to prior artifact validation";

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
            discovered_exit_code: exit_code,
        }
    }

    pub const fn exit_code(&self) -> i32 {
        match self.discovered_exit_code {
            Some(code) if code > 0 => code,
            Some(_) | None => 1,
        }
    }

    pub const fn observed_exit_code(&self) -> Option<i32> {
        self.discovered_exit_code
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
    pub cannot_claim: Vec<String>,
    pub artifact_report: Option<DeployArtifactReport>,
    pub lineage_report: Option<LineageReport>,
    pub push_report: Option<PushSuccessReport>,
    pub connected_head_before: Option<String>,
    pub remote_deploy_ref: Option<String>,
    pub deploy_ref: Option<String>,
    pub deploy_commit: Option<String>,
    pub artifact_commit: Option<String>,
    pub lineage_commit: Option<String>,
    pub lineage_outcome: Option<LineageOutcome>,
    pub readback_paths: Vec<String>,
    pub pushed_ref: Option<String>,
    pub readback: Option<serde_json::Value>,
    pub connected_network_attempted: bool,
    pub commit_availability_fetch_attempted: bool,
    pub runtime_report_reader_attempted: bool,
}

pub trait ExecutionAdapter {
    fn source_commit(&mut self) -> Result<String, ExecutionError>;

    fn validate_execution(&mut self, plan: &Plan) -> Result<(), ExecutionError>;

    fn revalidate_source_branch_gate(&mut self, plan: &Plan) -> Result<(), ExecutionError>;

    fn revalidate_target(&mut self, _plan: &Plan) -> Result<(), ExecutionError> {
        Err(ExecutionError::new(
            "Shopify target revalidation boundary is unavailable",
        ))
    }

    fn run_step(
        &mut self,
        step: &Step,
        plan: &Plan,
    ) -> (ExecutionStepResult, Option<ExecutionError>);

    fn validate_artifact_report(
        &mut self,
        plan: &Plan,
        report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError> {
        validate_artifact_report_for_plan(plan, report)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionProcessCall {
    pub command: Vec<OsString>,
    pub cwd: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionProcessError {
    Start,
    Nonzero(Option<i32>),
    Wait,
    Capture,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionProcessOutput {
    pub bytes: Vec<u8>,
    pub error: Option<ExecutionProcessError>,
}

impl ExecutionProcessOutput {
    pub fn success(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            error: None,
        }
    }

    pub fn failed(error: ExecutionProcessError, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            error: Some(error),
        }
    }
}

pub trait ExecutionProcessRunner {
    fn run(&mut self, call: ExecutionProcessCall) -> ExecutionProcessOutput;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemExecutionProcessRunner;

impl ExecutionProcessRunner for SystemExecutionProcessRunner {
    fn run(&mut self, call: ExecutionProcessCall) -> ExecutionProcessOutput {
        run_system_execution_process(call)
    }
}

#[derive(Clone)]
pub struct ExecutionProcessContext {
    source: ConnectedProcessContext,
    target: TargetProcessContext,
    push: PushProcessContext,
    sync: SyncProcessContext,
}

impl ExecutionProcessContext {
    pub fn background() -> Self {
        Self {
            source: ConnectedProcessContext::caller(),
            target: TargetProcessContext::background(),
            push: PushProcessContext::background(),
            sync: SyncProcessContext::background(),
        }
    }

    pub fn cancel(&self) {
        self.source.cancel();
        self.target.cancel();
        self.push.cancel();
        self.sync.cancel();
    }
}

impl Default for ExecutionProcessContext {
    fn default() -> Self {
        Self::background()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadbackArtifactInspection {
    pub root_sha256: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

pub trait ReadbackStepRuntime {
    fn configured_poll_interval_nanos(&self) -> i64 {
        0
    }

    fn configured_poll_timeout_nanos(&self) -> i64 {
        0
    }

    fn validate_artifact_governance(
        &mut self,
        plan: &Plan,
        report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError>;

    fn inspect_artifact(
        &mut self,
        plan: &Plan,
        report: &DeployArtifactReport,
    ) -> Result<ReadbackArtifactInspection, ExecutionError>;

    fn validate_remote_binding(
        &mut self,
        options: &FrozenDeployBindingOptions,
    ) -> Result<(), ExecutionError>;

    fn freeze_remote_authority(
        &mut self,
        options: &GovernedReadbackOptions,
        paths: &[String],
    ) -> Result<FrozenReadbackAuthority, ExecutionError>;

    fn deliver(
        &mut self,
        options: ReadbackDeliveryOptions,
        target_context: &TargetProcessContext,
        push_context: &PushProcessContext,
    ) -> (ReadbackDeliveryResult, Option<ReadbackDeliveryError>);
}

pub struct SystemReadbackStepRuntime {
    governed_git: SystemGovernedReadbackGitRunner,
    pull: SystemThemePullRunner,
    filesystem: SystemReadbackFilesystem,
    timer: SystemReadbackPollTimer,
    final_git: SystemPushGitRunner,
    configured_poll_interval_nanos: i64,
    configured_poll_timeout_nanos: i64,
}

impl SystemReadbackStepRuntime {
    pub fn with_poll_configuration(interval_nanos: i64, timeout_nanos: i64) -> Self {
        Self {
            configured_poll_interval_nanos: interval_nanos,
            configured_poll_timeout_nanos: timeout_nanos,
            ..Self::default()
        }
    }
}

impl Default for SystemReadbackStepRuntime {
    fn default() -> Self {
        Self {
            governed_git: SystemGovernedReadbackGitRunner,
            pull: SystemThemePullRunner,
            filesystem: SystemReadbackFilesystem,
            timer: SystemReadbackPollTimer::default(),
            final_git: SystemPushGitRunner,
            configured_poll_interval_nanos: 0,
            configured_poll_timeout_nanos: 0,
        }
    }
}

impl ReadbackStepRuntime for SystemReadbackStepRuntime {
    fn configured_poll_interval_nanos(&self) -> i64 {
        self.configured_poll_interval_nanos
    }

    fn configured_poll_timeout_nanos(&self) -> i64 {
        self.configured_poll_timeout_nanos
    }

    fn validate_artifact_governance(
        &mut self,
        plan: &Plan,
        report: &DeployArtifactReport,
    ) -> Result<(), ExecutionError> {
        validate_artifact_report_for_plan(plan, report)
    }

    fn inspect_artifact(
        &mut self,
        plan: &Plan,
        _report: &DeployArtifactReport,
    ) -> Result<ReadbackArtifactInspection, ExecutionError> {
        let artifact_root = Path::new(&plan.dist_root);
        let artifact_root = if artifact_root.is_absolute() {
            artifact_root.to_path_buf()
        } else {
            plan.project_root.join(artifact_root)
        };
        let tree = freeze_tree_contained(&plan.project_root, &artifact_root, TreeKind::Source)
            .map_err(|_| ExecutionError::new("freeze readback artifact"))?;
        let root_sha256 = tree
            .root_sha256
            .ok_or_else(|| ExecutionError::new("readback artifact root identity is unavailable"))?;
        let files = tree
            .files
            .into_iter()
            .map(|file| (file.path, file.bytes))
            .collect();
        Ok(ReadbackArtifactInspection { root_sha256, files })
    }

    fn validate_remote_binding(
        &mut self,
        options: &FrozenDeployBindingOptions,
    ) -> Result<(), ExecutionError> {
        validate_frozen_deploy_binding_with_runner(options, &mut self.governed_git)
            .map_err(|error| ExecutionError::with_exit_code(error.to_string(), error.exit_code()))
    }

    fn freeze_remote_authority(
        &mut self,
        options: &GovernedReadbackOptions,
        paths: &[String],
    ) -> Result<FrozenReadbackAuthority, ExecutionError> {
        freeze_governed_readback_with_runner(options, paths, &mut self.governed_git)
            .map_err(|error| ExecutionError::with_exit_code(error.to_string(), error.exit_code()))
    }

    fn deliver(
        &mut self,
        options: ReadbackDeliveryOptions,
        target_context: &TargetProcessContext,
        push_context: &PushProcessContext,
    ) -> (ReadbackDeliveryResult, Option<ReadbackDeliveryError>) {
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

pub struct SystemExecutionAdapter<
    Runner = SystemConnectedGitRunner,
    ProcessRunner = SystemExecutionProcessRunner,
> {
    root: PathBuf,
    runner: Runner,
    process_runner: ProcessRunner,
    context: ExecutionProcessContext,
    artifact_report: Option<DeployArtifactReport>,
    lineage_report: Option<LineageReport>,
    readback_runtime: SystemReadbackStepRuntime,
}

impl SystemExecutionAdapter<SystemConnectedGitRunner, SystemExecutionProcessRunner> {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            runner: SystemConnectedGitRunner,
            process_runner: SystemExecutionProcessRunner,
            context: ExecutionProcessContext::background(),
            artifact_report: None,
            lineage_report: None,
            readback_runtime: SystemReadbackStepRuntime::default(),
        }
    }
}

impl<Runner> SystemExecutionAdapter<Runner, SystemExecutionProcessRunner> {
    pub fn with_runner(root: PathBuf, runner: Runner) -> Self {
        Self {
            root,
            runner,
            process_runner: SystemExecutionProcessRunner,
            context: ExecutionProcessContext::background(),
            artifact_report: None,
            lineage_report: None,
            readback_runtime: SystemReadbackStepRuntime::default(),
        }
    }
}

impl<Runner, ProcessRunner> SystemExecutionAdapter<Runner, ProcessRunner> {
    pub fn with_runners(root: PathBuf, runner: Runner, process_runner: ProcessRunner) -> Self {
        Self {
            root,
            runner,
            process_runner,
            context: ExecutionProcessContext::background(),
            artifact_report: None,
            lineage_report: None,
            readback_runtime: SystemReadbackStepRuntime::default(),
        }
    }

    pub fn with_runners_and_context(
        root: PathBuf,
        runner: Runner,
        process_runner: ProcessRunner,
        context: ExecutionProcessContext,
    ) -> Self {
        Self {
            root,
            runner,
            process_runner,
            context,
            artifact_report: None,
            lineage_report: None,
            readback_runtime: SystemReadbackStepRuntime::default(),
        }
    }

    pub const fn runner(&self) -> &Runner {
        &self.runner
    }

    pub const fn process_runner(&self) -> &ProcessRunner {
        &self.process_runner
    }

    pub fn with_readback_poll_configuration(
        mut self,
        interval_nanos: i64,
        timeout_nanos: i64,
    ) -> Self {
        self.readback_runtime =
            SystemReadbackStepRuntime::with_poll_configuration(interval_nanos, timeout_nanos);
        self
    }

    pub fn readback_poll_interval_nanos(&self) -> i64 {
        super::readback::effective_readback_poll_interval(
            self.readback_runtime.configured_poll_interval_nanos(),
        )
    }

    pub fn readback_poll_timeout_nanos(&self) -> i64 {
        super::readback::effective_readback_poll_timeout(
            self.readback_runtime.configured_poll_timeout_nanos(),
        )
    }
}

impl<Runner, ProcessRunner> ExecutionAdapter for SystemExecutionAdapter<Runner, ProcessRunner>
where
    Runner: ConnectedGitRunner + SyncGitRunner + PushGitRunner,
    ProcessRunner: ExecutionProcessRunner,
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
                context: self.context.source.clone(),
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

    fn revalidate_source_branch_gate(&mut self, plan: &Plan) -> Result<(), ExecutionError> {
        let frozen = plan
            .source_branch_gate
            .as_ref()
            .ok_or_else(|| ExecutionError::new("authoritative source branch gate is missing"))?;
        let root = if self.root.as_os_str().is_empty() {
            &plan.project_root
        } else {
            &self.root
        };
        let fresh = inspect_source_branch_gate_with_git(root, &frozen.expected_branch, "git");
        if let Some(error) = fresh.error {
            return Err(ExecutionError::with_exit_code(
                "authoritative source branch revalidation failed",
                error.exit_status(),
            ));
        }
        let fresh = fresh.gate;
        if fresh.status != SourceBranchGateStatus::Passed
            || fresh.current_branch.as_deref() != Some(frozen.expected_branch.as_str())
            || !fresh.current_branch_matched
            || !fresh.worktree_clean
            || !fresh.head_matches_origin
            || fresh.ahead_count != 0
            || fresh.behind_count != 0
        {
            return Err(ExecutionError::new(
                "authoritative source branch revalidation did not pass",
            ));
        }
        if fresh.head != frozen.head
            || fresh.origin_head != frozen.origin_head
            || fresh.main_head != frozen.main_head
        {
            return Err(ExecutionError::new(
                "authoritative source branch moved after artifact build",
            ));
        }
        Ok(())
    }

    fn revalidate_target(&mut self, plan: &Plan) -> Result<(), ExecutionError> {
        let target = plan.target.as_ref().ok_or_else(|| {
            ExecutionError::new("resolved Shopify target is unavailable for revalidation")
        })?;
        revalidate_shopify_target(&plan.requested_target, target, &self.context.target)
            .map_err(|_| ExecutionError::new("Shopify target revalidation failed before push"))
    }

    fn run_step(
        &mut self,
        step: &Step,
        plan: &Plan,
    ) -> (ExecutionStepResult, Option<ExecutionError>) {
        if step.id == StepId::Artifact {
            let outcome = run_artifact_step(&mut self.process_runner, &self.root, step, plan);
            if let Some(report) = outcome.0.artifact_report.as_ref() {
                self.artifact_report = Some(report.clone());
            }
            return outcome;
        }
        if step.id == StepId::ArtifactLineageMerge {
            let outcome = run_lineage_step(
                &mut self.process_runner,
                &self.root,
                step,
                plan,
                self.artifact_report.as_ref(),
            );
            if let Some(report) = outcome.0.lineage_report.as_ref() {
                self.lineage_report = Some(report.clone());
            }
            return outcome;
        }
        if step.id == StepId::Push {
            return run_push_step(
                &mut self.runner,
                step,
                plan,
                self.artifact_report.as_ref(),
                self.lineage_report.as_ref(),
                self.context.push.clone(),
            );
        }
        if step.id == StepId::Readback {
            return run_readback_step_with_runtime(
                &mut self.readback_runtime,
                plan,
                self.artifact_report.as_ref(),
                self.lineage_report.as_ref(),
                &self.context.target,
                &self.context.push,
            );
        }
        if step.id == StepId::ThemeCheck {
            let Some(lineage) = self.lineage_report.as_ref() else {
                return unavailable_theme_check_authority(
                    "Theme Check requires a validated governed lineage result",
                );
            };
            let (Some(deploy_commit), Some(lineage_commit), Some(artifact_commit), Some(outcome)) = (
                lineage.deploy_commit.as_ref(),
                lineage.lineage_commit.as_ref(),
                lineage.artifact_commit.as_ref(),
                lineage.outcome,
            ) else {
                return unavailable_theme_check_authority(
                    "Theme Check governed lineage identities are incomplete",
                );
            };
            let authority = ThemeCheckCandidateAuthority::GovernedDeployCommit {
                deploy_commit: deploy_commit.clone(),
                lineage_commit: lineage_commit.clone(),
                artifact_commit: artifact_commit.clone(),
                outcome,
                context: self.context.push.clone(),
            };
            let outcome = run_theme_check_workflow(
                plan,
                &step.command,
                &authority,
                &self.context.target,
                &self.context.push,
            );
            return (
                ExecutionStepResult {
                    summary: outcome.summary,
                    evidence: outcome.evidence,
                    cannot_claim: outcome
                        .cannot_claim
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    ..ExecutionStepResult::default()
                },
                outcome.error.map(|error| {
                    ExecutionError::with_exit_code(error.to_string(), error.exit_code())
                }),
            );
        }
        if step.id == StepId::DeployBranchSync {
            let source_root = if self.root.as_os_str().is_empty() {
                Path::new(".")
            } else {
                &self.root
            };
            let (result, error) = synchronize_deploy_branch_with_runner_and_context(
                source_root,
                Path::new(&plan.connected_root),
                &plan.deploy_branch,
                &self.context.sync,
                &mut self.runner,
            );
            return (
                ExecutionStepResult {
                    summary: result.summary,
                    evidence: Some(result.evidence),
                    connected_head_before: nonempty(result.connected_head_before),
                    remote_deploy_ref: nonempty(result.remote_deploy_ref),
                    deploy_ref: nonempty(result.deploy_ref),
                    connected_network_attempted: result.network_child_attempted,
                    commit_availability_fetch_attempted: result.commit_availability_fetch_attempted,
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

fn unavailable_theme_check_authority(
    context: &'static str,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    (
        ExecutionStepResult {
            summary: "Theme Check failed during input-freeze".to_owned(),
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::new(context)),
    )
}

fn run_artifact_step<Runner: ExecutionProcessRunner>(
    runner: &mut Runner,
    adapter_root: &Path,
    step: &Step,
    plan: &Plan,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let output = runner.run(ExecutionProcessCall {
        command: step.command.iter().map(OsString::from).collect(),
        cwd: (!adapter_root.as_os_str().is_empty()).then(|| adapter_root.to_path_buf()),
    });
    if let Some(process_error) = output.error {
        let (category, exit_status) = match process_error {
            ExecutionProcessError::Start => ("start", None),
            ExecutionProcessError::Nonzero(status) => ("nonzero", status),
            ExecutionProcessError::Wait | ExecutionProcessError::Capture => ("io", None),
        };
        return artifact_step_failure(
            "command",
            category,
            exit_status,
            "artifact child process failed",
        );
    }

    let report = match load_artifact_runtime_report(plan) {
        Ok(report) => report,
        Err(failure) => {
            let (mut result, error) =
                artifact_step_failure(failure.phase, failure.category, None, failure.context);
            result.runtime_report_reader_attempted = true;
            return (result, error);
        }
    };
    (
        ExecutionStepResult {
            summary: "Deploy artifact governance validated".to_owned(),
            evidence: Some(artifact_evidence(&report)),
            artifact_report: Some(report),
            runtime_report_reader_attempted: true,
            ..ExecutionStepResult::default()
        },
        None,
    )
}

fn run_lineage_step<Runner: ExecutionProcessRunner>(
    runner: &mut Runner,
    adapter_root: &Path,
    step: &Step,
    plan: &Plan,
    artifact_report: Option<&DeployArtifactReport>,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    if artifact_report.is_none() {
        return lineage_step_failure(
            "artifact-authority",
            "validation",
            None,
            "lineage requires validated deploy artifact governance",
        );
    }
    let output = runner.run(ExecutionProcessCall {
        command: step.command.iter().map(OsString::from).collect(),
        cwd: (!adapter_root.as_os_str().is_empty()).then(|| adapter_root.to_path_buf()),
    });
    if let Some(process_error) = output.error {
        let (category, exit_status) = match process_error {
            ExecutionProcessError::Start => ("start", None),
            ExecutionProcessError::Nonzero(status) => ("nonzero", status),
            ExecutionProcessError::Wait | ExecutionProcessError::Capture => ("io", None),
        };
        return lineage_step_failure(
            "command",
            category,
            exit_status,
            "lineage child process failed",
        );
    }
    let artifact_report = artifact_report.expect("checked lineage artifact authority");
    let Some(source_commit) = plan
        .source_branch_gate
        .as_ref()
        .and_then(|gate| gate.head.as_deref())
        .filter(|commit| canonical_sha(commit))
    else {
        return lineage_step_failure(
            "source-revalidation",
            "validation",
            None,
            "lineage source authority is unavailable",
        );
    };
    let options = LineageConsumerOptions {
        root: plan.project_root.clone(),
        connected_root: PathBuf::from(&plan.connected_root),
        store: plan.store.clone(),
        run_id: plan.run_id.clone(),
        dist_root: PathBuf::from(&plan.dist_root),
        expected_branch: plan.deploy_branch.clone(),
        expected_parent: plan.deploy_ref.clone(),
        readback_base: plan.remote_deploy_ref.clone(),
        source_commit: source_commit.to_owned(),
        artifact_root_sha256: artifact_report.artifact_root_sha256.clone(),
    };
    let report = match consume_lineage_runtime_report_staged(&options) {
        Ok(report) => report,
        Err(failure) => {
            let phase = failure.phase();
            let category = if phase == LineageConsumerFailurePhase::ReportDecode {
                "decode"
            } else {
                "validation"
            };
            let (mut result, error) = lineage_step_failure(
                phase.as_str(),
                category,
                None,
                "lineage governed runtime validation failed",
            );
            result.runtime_report_reader_attempted = true;
            return (result, error);
        }
    };
    (
        ExecutionStepResult {
            summary: "Governed artifact lineage validated".to_owned(),
            evidence: Some(lineage_evidence(&report)),
            deploy_commit: report.deploy_commit.clone(),
            artifact_commit: report.artifact_commit.clone(),
            lineage_commit: report.lineage_commit.clone(),
            lineage_outcome: report.outcome,
            readback_paths: report.readback_paths.clone().unwrap_or_default(),
            lineage_report: Some(report),
            runtime_report_reader_attempted: true,
            ..ExecutionStepResult::default()
        },
        None,
    )
}

pub fn run_readback_step_with_runtime<Runtime: ReadbackStepRuntime + ?Sized>(
    runtime: &mut Runtime,
    plan: &Plan,
    artifact_report: Option<&DeployArtifactReport>,
    lineage_report: Option<&LineageReport>,
    target_context: &TargetProcessContext,
    push_context: &PushProcessContext,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    if plan.readback_paths.is_empty() {
        return readback_step_failure(
            "path-authority",
            ExecutionError::new("readback requires deploy branch update readback paths"),
        );
    }
    let Some(artifact_report) = artifact_report else {
        return readback_step_failure(
            "expected-freeze",
            ExecutionError::new("readback requires validated deploy artifact governance"),
        );
    };
    if let Err(error) = runtime.validate_artifact_governance(plan, artifact_report) {
        return readback_step_failure("expected-freeze", error);
    }
    let inspection = match runtime.inspect_artifact(plan, artifact_report) {
        Ok(inspection) => inspection,
        Err(error) => return readback_step_failure("expected-freeze", error),
    };
    if inspection.root_sha256 != artifact_report.artifact_root_sha256 {
        return readback_step_failure(
            "expected-freeze",
            ExecutionError::new("readback artifact root changed after governance validation"),
        );
    }
    let Some(target) = plan.target.clone() else {
        return readback_step_failure(
            "result-construction",
            ExecutionError::new("readback requires a resolved Shopify target"),
        );
    };

    let (
        authority,
        expected_source,
        expected_deploy_commit,
        governed_deploy_commit,
        artifact_commit,
    ) = if plan.remote_write {
        let Some(lineage_report) = lineage_report else {
            return readback_step_failure(
                "expected-freeze",
                ExecutionError::new("readback requires validated governed lineage"),
            );
        };
        let identities = (
            lineage_report.deploy_commit.clone(),
            lineage_report.lineage_commit.clone(),
            lineage_report.artifact_commit.clone(),
            lineage_report.outcome,
        );
        let (Some(deploy_commit), Some(lineage_commit), Some(artifact_commit), Some(outcome)) =
            identities
        else {
            return readback_step_failure(
                "expected-freeze",
                ExecutionError::new("readback governed lineage identities are incomplete"),
            );
        };
        let binding = FrozenDeployBindingOptions {
            connected_root: PathBuf::from(&plan.connected_root),
            deploy_commit: deploy_commit.clone(),
            deploy_ref: plan.deploy_ref.clone(),
            lineage_commit: lineage_commit.clone(),
            artifact_commit: artifact_commit.clone(),
            outcome,
            context: push_context.clone(),
        };
        if let Err(error) = runtime.validate_remote_binding(&binding) {
            return readback_step_failure("expected-freeze", error);
        }
        let governed = GovernedReadbackOptions {
            connected_root: PathBuf::from(&plan.connected_root),
            deploy_commit: deploy_commit.clone(),
            readback_base: plan.remote_deploy_ref.clone(),
            deploy_ref: plan.deploy_ref.clone(),
            lineage_commit,
            artifact_commit: artifact_commit.clone(),
            context: push_context.clone(),
        };
        let authority = match runtime.freeze_remote_authority(&governed, &plan.readback_paths) {
            Ok(authority) => authority,
            Err(error) => return readback_step_failure("expected-freeze", error),
        };
        (
            authority,
            "governed_deploy_commit".to_owned(),
            deploy_commit.clone(),
            deploy_commit,
            artifact_commit,
        )
    } else {
        let authority = match freeze_local_readback_authority(&inspection, &plan.readback_paths) {
            Ok(authority) => authority,
            Err(error) => return readback_step_failure("expected-freeze", error),
        };
        (
            authority,
            "deploy_artifact".to_owned(),
            String::new(),
            String::new(),
            String::new(),
        )
    };
    let delivery_options = ReadbackDeliveryOptions {
        pull: super::readback::PullOptions {
            store: target.shopify_store.clone(),
            theme_id: target.theme_id.clone(),
            paths: plan.readback_paths.clone(),
            dist_root: None,
            expected_files: Some(authority.expected_files),
            expected_missing_paths: authority.expected_missing_paths,
        },
        target,
        artifact_root_sha256: inspection.root_sha256,
        readback_expected_source: expected_source,
        readback_expected_deploy_commit: expected_deploy_commit,
        remote_write: plan.remote_write,
        connected_root: PathBuf::from(&plan.connected_root),
        deploy_branch: plan.deploy_branch.clone(),
        governed_deploy_commit,
        artifact_commit,
        configured_poll_interval_nanos: runtime.configured_poll_interval_nanos(),
        configured_poll_timeout_nanos: runtime.configured_poll_timeout_nanos(),
    };
    let (delivery, error) = runtime.deliver(delivery_options, target_context, push_context);
    let readback = delivery
        .readback
        .as_ref()
        .map(|readback| serde_json::to_value(readback).expect("readback result serializes"));
    let result = ExecutionStepResult {
        summary: delivery.summary,
        evidence: Some(delivery.evidence),
        readback,
        ..ExecutionStepResult::default()
    };
    let error =
        error.map(|error| ExecutionError::with_exit_code(error.to_string(), error.exit_code()));
    (result, error)
}

fn freeze_local_readback_authority(
    inspection: &ReadbackArtifactInspection,
    paths: &[String],
) -> Result<FrozenReadbackAuthority, ExecutionError> {
    let mut expected_files = BTreeMap::new();
    for raw in paths {
        let path = clean_readback_path(raw)
            .map_err(|_| ExecutionError::new("readback artifact path is unsafe"))?;
        if path != *raw {
            return Err(ExecutionError::new(
                "readback artifact path is unsafe or non-canonical",
            ));
        }
        if expected_files.contains_key(&path) {
            return Err(ExecutionError::new("readback artifact path is duplicated"));
        }
        let body = inspection
            .files
            .get(&path)
            .ok_or_else(|| ExecutionError::new("readback artifact path is missing"))?;
        expected_files.insert(path, body.clone());
    }
    Ok(FrozenReadbackAuthority {
        expected_files,
        expected_missing_paths: Vec::new(),
    })
}

fn readback_step_failure(
    phase: &'static str,
    error: ExecutionError,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let mut evidence = serde_json::Map::new();
    if let Some(exit_status) = error.discovered_exit_code {
        evidence.insert("exit_status".to_owned(), serde_json::json!(exit_status));
    }
    evidence.insert("failure_phase".to_owned(), serde_json::json!(phase));
    evidence.insert(
        "process_category".to_owned(),
        serde_json::json!(if error.discovered_exit_code.is_some() {
            "nonzero"
        } else {
            "validation"
        }),
    );
    (
        ExecutionStepResult {
            summary: format!("step readback failed during {phase}"),
            evidence: Some(serde_json::Value::Object(evidence)),
            ..ExecutionStepResult::default()
        },
        Some(error),
    )
}

fn run_push_step<Runner: ConnectedGitRunner + PushGitRunner>(
    runner: &mut Runner,
    step: &Step,
    plan: &Plan,
    artifact_report: Option<&DeployArtifactReport>,
    lineage_report: Option<&LineageReport>,
    context: PushProcessContext,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let Some(artifact_report) = artifact_report else {
        return push_step_failure(
            Default::default(),
            "artifact-authority",
            "validation",
            None,
            "push requires validated deploy artifact governance",
        );
    };
    let Some(lineage_report) = lineage_report else {
        return push_step_failure(
            Default::default(),
            "governed-binding",
            "validation",
            None,
            "push requires validated governed lineage",
        );
    };
    let Some(deploy_commit) = lineage_report
        .deploy_commit
        .as_deref()
        .filter(|commit| canonical_sha(commit))
    else {
        return push_step_failure(
            Default::default(),
            "command-binding",
            "validation",
            None,
            "push governed deploy commit is unavailable",
        );
    };
    let Some(source_commit) = plan
        .source_branch_gate
        .as_ref()
        .and_then(|gate| gate.head.as_deref())
        .filter(|commit| canonical_sha(commit))
    else {
        return push_step_failure(
            Default::default(),
            "source-revalidation",
            "validation",
            None,
            "push source authority is unavailable",
        );
    };
    let lineage_options = LineageConsumerOptions {
        root: plan.project_root.clone(),
        connected_root: PathBuf::from(&plan.connected_root),
        store: plan.store.clone(),
        run_id: plan.run_id.clone(),
        dist_root: PathBuf::from(&plan.dist_root),
        expected_branch: plan.deploy_branch.clone(),
        expected_parent: plan.deploy_ref.clone(),
        readback_base: plan.remote_deploy_ref.clone(),
        source_commit: source_commit.to_owned(),
        artifact_root_sha256: artifact_report.artifact_root_sha256.clone(),
    };
    let push_options = PushOptions {
        project_root: plan.project_root.clone(),
        connected_root: PathBuf::from(&plan.connected_root),
        deploy_branch: plan.deploy_branch.clone(),
        remote_deploy_ref: plan.remote_deploy_ref.clone(),
        deploy_ref: plan.deploy_ref.clone(),
        deploy_commit: deploy_commit.to_owned(),
        frozen_identity: ConnectedRemoteIdentity {
            fetch_url: plan.connected_origin.clone(),
            push_urls: plan.connected_push_urls.clone(),
        },
        command: step.command.iter().map(OsString::from).collect(),
        context,
    };
    let governed_report = lineage_report.clone();
    let (result, error) = push_governed_deploy_with_runner(&push_options, runner, || {
        revalidate_governed_lineage_staged(&lineage_options, governed_report.clone())
            .map(|_| ())
            .map_err(|_| ())
    });
    if let Some(error) = error {
        let phase = error.phase();
        let category = error.process_category().unwrap_or("validation");
        let exit_code = error.exit_code();
        return push_step_failure(
            result,
            phase,
            category,
            exit_code,
            "governed exact-ref push failed",
        );
    }
    let Some(push_report) = result.success_report else {
        return push_step_failure(
            result,
            "post-push-remote-binding",
            "validation",
            None,
            "push returned no structured confirmed result",
        );
    };
    (
        ExecutionStepResult {
            summary: result.summary,
            evidence: Some(push_report.evidence()),
            push_report: Some(push_report),
            pushed_ref: result.pushed_ref,
            ..ExecutionStepResult::default()
        },
        None,
    )
}

fn push_step_failure(
    result: super::push::GovernedPushResult,
    phase: &'static str,
    category: &'static str,
    exit_status: Option<i32>,
    context: &'static str,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let mut evidence = result.evidence.as_object().cloned().unwrap_or_default();
    if let Some(exit_status) = exit_status.filter(|status| *status > 0) {
        evidence.insert("exit_status".to_owned(), serde_json::json!(exit_status));
    }
    evidence.insert("failure_phase".to_owned(), serde_json::json!(phase));
    evidence.insert("process_category".to_owned(), serde_json::json!(category));
    (
        ExecutionStepResult {
            summary: format!("step push failed during {phase}"),
            evidence: Some(serde_json::Value::Object(evidence)),
            pushed_ref: result.pushed_ref,
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::with_exit_code(context, exit_status)),
    )
}

fn lineage_step_failure(
    phase: &'static str,
    category: &'static str,
    exit_status: Option<i32>,
    context: &'static str,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let mut evidence = serde_json::Map::new();
    if let Some(exit_status) = exit_status.filter(|status| *status > 0) {
        evidence.insert(
            "exit_status".to_owned(),
            serde_json::Value::Number(exit_status.into()),
        );
    }
    evidence.insert(
        "failure_phase".to_owned(),
        serde_json::Value::String(phase.to_owned()),
    );
    evidence.insert(
        "process_category".to_owned(),
        serde_json::Value::String(category.to_owned()),
    );
    (
        ExecutionStepResult {
            summary: format!("step artifact-lineage-merge failed during {phase}"),
            evidence: Some(serde_json::Value::Object(evidence)),
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::with_exit_code(context, exit_status)),
    )
}

#[derive(Debug)]
struct ArtifactStepFailure {
    phase: &'static str,
    category: &'static str,
    context: &'static str,
}

fn load_artifact_runtime_report(plan: &Plan) -> Result<DeployArtifactReport, ArtifactStepFailure> {
    let body = load_artifact_runtime_report_bytes_with_hook(
        &plan.project_root,
        &plan.store,
        &plan.run_id,
        |_| {},
    )?;
    let report = super::artifact::decode_report(&body).map_err(|_| ArtifactStepFailure {
        phase: "report-decode",
        category: "decode",
        context: "decode deploy-plan runtime report",
    })?;
    validate_artifact_report_for_plan(plan, &report).map_err(|_| ArtifactStepFailure {
        phase: "governance-validation",
        category: "validation",
        context: "validate deploy artifact governance",
    })?;
    Ok(report)
}

fn load_artifact_runtime_report_bytes_with_hook(
    root: &Path,
    store: &str,
    run_id: &str,
    after_artifact_validation: impl FnOnce(&Path),
) -> Result<Vec<u8>, ArtifactStepFailure> {
    let runtime =
        Run::load(root, "deploy-plan", store, run_id).map_err(|_| ArtifactStepFailure {
            phase: "runtime-report-load",
            category: "validation",
            context: "load deploy-plan runtime report",
        })?;
    if runtime.status() != "succeeded"
        || runtime.source_worktree_dirty()
        || runtime.source_detached()
    {
        return Err(ArtifactStepFailure {
            phase: "runtime-report-load",
            category: "validation",
            context: "deploy-plan runtime is not terminal clean attached evidence",
        });
    }
    runtime
        .validate_artifacts()
        .map_err(|_| ArtifactStepFailure {
            phase: "runtime-report-load",
            category: "validation",
            context: "validate deploy-plan runtime artifacts",
        })?;
    let report_artifact = runtime
        .artifacts()
        .iter()
        .find(|artifact| artifact.path() == "reports/deploy-plan.json")
        .ok_or(ArtifactStepFailure {
            phase: "runtime-report-load",
            category: "validation",
            context: "deploy-plan runtime report artifact is missing",
        })?;
    if report_artifact.role() != "report"
        || report_artifact.evidence_eligibility() != "feature-evidence"
        || report_artifact.sensitivity() != "passed"
        || report_artifact.content_type() != "application/json"
    {
        return Err(ArtifactStepFailure {
            phase: "runtime-report-load",
            category: "validation",
            context: "deploy-plan runtime report artifact metadata is invalid",
        });
    }
    let final_report_path = runtime.path().join("reports/deploy-plan.json");
    after_artifact_validation(&final_report_path);
    fs::read(final_report_path).map_err(|_| ArtifactStepFailure {
        phase: "runtime-report-load",
        category: "io",
        context: "read deploy-plan runtime report",
    })
}

fn artifact_step_failure(
    phase: &'static str,
    category: &'static str,
    exit_status: Option<i32>,
    context: &'static str,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let mut evidence = serde_json::Map::new();
    if let Some(exit_status) = exit_status.filter(|status| *status > 0) {
        evidence.insert(
            "exit_status".to_owned(),
            serde_json::Value::Number(exit_status.into()),
        );
    }
    evidence.insert(
        "failure_phase".to_owned(),
        serde_json::Value::String(phase.to_owned()),
    );
    evidence.insert(
        "process_category".to_owned(),
        serde_json::Value::String(category.to_owned()),
    );
    (
        ExecutionStepResult {
            summary: format!("step artifact failed during {phase}"),
            evidence: Some(serde_json::Value::Object(evidence)),
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::with_exit_code(context, exit_status)),
    )
}

#[cfg(unix)]
fn run_system_execution_process(call: ExecutionProcessCall) -> ExecutionProcessOutput {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let Some((program, arguments)) = call.command.split_first() else {
        return ExecutionProcessOutput::failed(ExecutionProcessError::Start, Vec::new());
    };
    let (mut reader, stdout_writer) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(_) => {
            return ExecutionProcessOutput::failed(ExecutionProcessError::Capture, Vec::new());
        }
    };
    let stderr_writer = match stdout_writer.try_clone() {
        Ok(writer) => writer,
        Err(_) => {
            return ExecutionProcessOutput::failed(ExecutionProcessError::Capture, Vec::new());
        }
    };
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::null());
    if let Some(cwd) = call.cwd {
        command.current_dir(cwd);
    }
    command
        .stdout(Stdio::from(OwnedFd::from(stdout_writer)))
        .stderr(Stdio::from(OwnedFd::from(stderr_writer)));
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            return ExecutionProcessOutput::failed(ExecutionProcessError::Start, Vec::new());
        }
    };
    drop(command);
    let capture = std::thread::spawn(move || {
        let mut captured = Vec::new();
        reader.read_to_end(&mut captured).map(|_| captured)
    });
    let status = match child.wait() {
        Ok(status) => status,
        Err(_) => {
            return ExecutionProcessOutput::failed(ExecutionProcessError::Wait, Vec::new());
        }
    };
    let bytes = match capture.join() {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) | Err(_) => {
            return ExecutionProcessOutput::failed(ExecutionProcessError::Capture, Vec::new());
        }
    };
    if status.success() {
        ExecutionProcessOutput::success(bytes)
    } else {
        ExecutionProcessOutput::failed(
            ExecutionProcessError::Nonzero(status.code().filter(|code| *code > 0)),
            bytes,
        )
    }
}

#[cfg(not(unix))]
fn run_system_execution_process(call: ExecutionProcessCall) -> ExecutionProcessOutput {
    let Some((program, arguments)) = call.command.split_first() else {
        return ExecutionProcessOutput::failed(ExecutionProcessError::Start, Vec::new());
    };
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::null());
    if let Some(cwd) = call.cwd {
        command.current_dir(cwd);
    }
    let output = match command.output() {
        Ok(output) => output,
        Err(_) => {
            return ExecutionProcessOutput::failed(ExecutionProcessError::Start, Vec::new());
        }
    };
    let mut bytes = output.stdout;
    bytes.extend(output.stderr);
    if output.status.success() {
        ExecutionProcessOutput::success(bytes)
    } else {
        ExecutionProcessOutput::failed(
            ExecutionProcessError::Nonzero(output.status.code().filter(|code| *code > 0)),
            bytes,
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
    let mut validated_artifact_report: Option<DeployArtifactReport> = None;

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
        if step.id == StepId::Push && report.deploy_commit.is_none() {
            return missing_push_commit_outcome(report, index);
        }
        if plan.remote_write
            && matches!(step.id, StepId::ArtifactLineageMerge | StepId::Push)
            && let Err(error) = adapter.revalidate_source_branch_gate(&plan)
        {
            return step_precheck_failure(
                report,
                index,
                adapter,
                &source_before,
                step.id,
                "source-revalidation",
                error,
            );
        }
        if step.id == StepId::Push
            && let Err(error) = adapter.revalidate_target(&plan)
        {
            return step_precheck_failure(
                report,
                index,
                adapter,
                &source_before,
                step.id,
                "target-revalidation",
                error,
            );
        }
        if step_consumes_artifact(step.id, plan.theme_check_mode) {
            let Some(artifact_report) = validated_artifact_report.as_ref() else {
                return step_precheck_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "artifact-authority",
                    ExecutionError::new(format!(
                        "{} requires validated deploy artifact governance",
                        step.id
                    )),
                );
            };
            if let Err(error) = adapter.validate_artifact_report(&plan, artifact_report) {
                return step_precheck_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "artifact-authority",
                    error,
                );
            }
        }
        let (mut result, error) = adapter.run_step(&step, &plan);
        for limitation in &result.cannot_claim {
            append_limitation_once(&mut report.cannot_claim, limitation);
        }
        if result.runtime_report_reader_attempted {
            append_limitation_once(
                &mut report.cannot_claim,
                RUNTIME_READER_PREFLIGHT_LIMITATION,
            );
            append_limitation_once(
                &mut report.cannot_claim,
                RUNTIME_READER_FINAL_READ_LIMITATION,
            );
        }
        if result.connected_network_attempted
            && !report
                .cannot_claim
                .iter()
                .any(|claim| claim == CONNECTED_ORIGIN_SAMPLE_LIMITATION)
        {
            report
                .cannot_claim
                .push(CONNECTED_ORIGIN_SAMPLE_LIMITATION.to_owned());
        }
        if result.commit_availability_fetch_attempted
            && !report
                .cannot_claim
                .iter()
                .any(|claim| claim == SOURCE_OBJECT_RESIDUE_LIMITATION)
        {
            report
                .cannot_claim
                .push(SOURCE_OBJECT_RESIDUE_LIMITATION.to_owned());
        }
        if let Some(error) = error {
            if step.id == StepId::Push {
                result.evidence = Some(project_push_failure_evidence(result.evidence.as_ref()));
            }
            if step.id == StepId::Readback {
                result.evidence = Some(project_readback_failure_evidence(result.evidence.as_ref()));
                if let Some(readback) = result.readback.take() {
                    if readback_passed(&readback) {
                        report.deployment_status = DeploymentStatus::ReadbackVerified;
                    }
                    report.readback = Some(readback);
                }
                report.cannot_claim =
                    failed_readback_cannot_claim(result.evidence.as_ref(), &report.cannot_claim);
            }
            if step.id == StepId::Push
                && confirmed_ambiguous_push(
                    &result,
                    report.deploy_commit.as_deref(),
                    &plan.deploy_branch,
                )
                && let Some(pushed_ref) = result.pushed_ref.clone()
            {
                report.pushed_ref = Some(pushed_ref);
                report.deployment_status = DeploymentStatus::Pushed;
            }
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

        if step.id == StepId::Artifact {
            let returned_evidence = project_artifact_evidence(result.evidence.as_ref());
            let Some(artifact_report) = result.artifact_report.as_ref() else {
                return artifact_post_result_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    returned_evidence,
                    "structured-result",
                    ExecutionError::new("artifact step returned no structured deploy governance"),
                );
            };
            if let Err(error) = adapter.validate_artifact_report(&plan, artifact_report) {
                return artifact_post_result_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    returned_evidence,
                    "governance-validation",
                    error,
                );
            }
            result.summary = "Deploy artifact governance validated".to_owned();
            result.evidence = Some(artifact_evidence(artifact_report));
            validated_artifact_report = Some(artifact_report.clone());
        }

        if step.id == StepId::ArtifactLineageMerge {
            let Some(lineage_report) = result.lineage_report.as_ref() else {
                return step_precheck_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "report-binding",
                    ExecutionError::new("lineage step returned no structured governed result"),
                );
            };
            if !valid_lineage_structured_result(lineage_report) {
                return step_precheck_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "report-binding",
                    ExecutionError::new("lineage step returned invalid governed identities"),
                );
            }
            result.summary = "Governed artifact lineage validated".to_owned();
            result.evidence = Some(lineage_evidence(lineage_report));
            result.deploy_commit = lineage_report.deploy_commit.clone();
            result.artifact_commit = lineage_report.artifact_commit.clone();
            result.lineage_commit = lineage_report.lineage_commit.clone();
            result.lineage_outcome = lineage_report.outcome;
            result.readback_paths = lineage_report.readback_paths.clone().unwrap_or_default();
            let deploy_commit = lineage_report
                .deploy_commit
                .as_deref()
                .expect("validated lineage deploy commit");
            replace_push_command(
                &mut plan.steps,
                &plan.connected_root,
                &plan.deploy_branch,
                deploy_commit,
            );
            replace_push_command(
                &mut report.steps,
                &plan.connected_root,
                &plan.deploy_branch,
                deploy_commit,
            );
            report.plan.steps.clone_from(&plan.steps);
        }

        if step.id == StepId::Push {
            let Some(push_report) = result.push_report.as_ref() else {
                return step_precheck_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "post-push-remote-binding",
                    ExecutionError::new("push step returned no structured confirmed result"),
                );
            };
            if !valid_push_structured_result(
                push_report,
                report.deploy_commit.as_deref(),
                &plan.deploy_branch,
            ) {
                return step_precheck_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "post-push-remote-binding",
                    ExecutionError::new("push step returned invalid confirmed identities"),
                );
            }
            result.summary =
                "Deploy branch push and post-push remote-ref verification passed".to_owned();
            result.evidence = Some(push_report.evidence());
            result.pushed_ref = Some(push_report.pushed_ref.clone());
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
        if !result.readback_paths.is_empty() {
            plan.readback_paths.clone_from(&result.readback_paths);
            report
                .plan
                .readback_paths
                .clone_from(&result.readback_paths);
            let command = readback_command(&plan, &result.readback_paths);
            replace_readback_command(&mut plan.steps, &command);
            replace_readback_command(&mut report.steps, &command);
            report.plan.steps.clone_from(&plan.steps);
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

fn validate_artifact_report_for_plan(
    plan: &Plan,
    report: &DeployArtifactReport,
) -> Result<(), ExecutionError> {
    if report.store != plan.store {
        return Err(ExecutionError::new(
            "artifact report store does not match the execution plan",
        ));
    }
    let plan_output = absolute_clean_path(Path::new(&plan.dist_root), Path::new("."))?;
    let report_output = if Path::new(&report.output_root).is_absolute() {
        absolute_clean_path(Path::new(&report.output_root), Path::new("."))?
    } else {
        absolute_clean_path(Path::new(&report.output_root), &plan.project_root)?
    };
    if report_output != plan_output {
        return Err(ExecutionError::new(
            "artifact report output does not match the execution plan",
        ));
    }
    if report.remote_write {
        return Err(ExecutionError::new(
            "artifact report unexpectedly performed a remote write",
        ));
    }
    if plan.project_root.as_os_str().is_empty() {
        return Err(ExecutionError::new(
            "plan project root is required for artifact governance",
        ));
    }
    validate_deploy_artifact_report(&plan.project_root, report)
        .map_err(|_| ExecutionError::new("artifact governance revalidation failed"))
}

fn absolute_clean_path(path: &Path, relative_base: &Path) -> Result<PathBuf, ExecutionError> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let base = if relative_base.is_absolute() {
            relative_base.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|_| ExecutionError::new("resolve artifact path"))?
                .join(relative_base)
        };
        base.join(path)
    };
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => clean.push(prefix.as_os_str()),
            std::path::Component::RootDir => clean.push(Path::new("/")),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            std::path::Component::Normal(segment) => clean.push(segment),
        }
    }
    Ok(clean)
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

fn valid_lineage_structured_result(report: &LineageReport) -> bool {
    report.artifact_commit.as_deref().is_some_and(canonical_sha)
        && report.lineage_commit.as_deref().is_some_and(canonical_sha)
        && report.deploy_commit.as_deref().is_some_and(canonical_sha)
        && report.outcome.is_some()
        && canonical_sha(&report.parent_commit)
        && canonical_sha(&report.readback_base)
        && canonical_sha(&report.source_commit)
        && full_sha256(&report.artifact_root_sha256)
        && report.readback_paths_withheld != Some(true)
        && report
            .readback_paths
            .as_ref()
            .is_some_and(|paths| !paths.is_empty())
}

fn lineage_evidence(report: &LineageReport) -> serde_json::Value {
    serde_json::json!({
        "artifact_commit": report.artifact_commit,
        "artifact_root_sha256": report.artifact_root_sha256,
        "deploy_commit": report.deploy_commit,
        "lineage_commit": report.lineage_commit,
        "outcome": report.outcome,
        "parent_commit": report.parent_commit,
        "readback_base": report.readback_base,
        "readback_paths": report.readback_paths,
        "readback_paths_withheld": false,
        "source_commit": report.source_commit,
    })
}

fn full_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn step_consumes_artifact(step: StepId, theme_check_mode: ThemeCheckMode) -> bool {
    matches!(
        step,
        StepId::ArtifactLineageMerge | StepId::Push | StepId::Readback
    ) || (step == StepId::ThemeCheck && theme_check_mode != ThemeCheckMode::Post)
}

fn replace_readback_command(steps: &mut [Step], command: &[String]) {
    if let Some(step) = steps.iter_mut().find(|step| step.id == StepId::Readback) {
        step.command = command.to_vec();
    }
}

fn replace_push_command(steps: &mut [Step], root: &str, branch: &str, deploy_commit: &str) {
    if let Some(step) = steps.iter_mut().find(|step| step.id == StepId::Push) {
        step.command = vec![
            "git".to_owned(),
            "-C".to_owned(),
            root.to_owned(),
            "push".to_owned(),
            "origin".to_owned(),
            format!("{deploy_commit}:refs/heads/{branch}"),
        ];
    }
}

fn valid_push_structured_result(
    report: &PushSuccessReport,
    expected_deploy_commit: Option<&str>,
    expected_branch: &str,
) -> bool {
    let expected_ref = format!("origin/{expected_branch}");
    expected_deploy_commit == Some(report.deploy_commit.as_str())
        && canonical_sha(&report.deploy_commit)
        && report.remote_sha == report.deploy_commit
        && report.pushed_ref == expected_ref
        && report.pushed_ref.len() > "origin/".len()
        && report.deploy_content_changed == (report.deploy_delta_path_count > 0)
        && report.deploy_delta_path_count >= report.deploy_delta_paths.len()
        && report
            .deploy_delta_paths
            .windows(2)
            .all(|paths| paths[0].as_bytes() <= paths[1].as_bytes())
        && report
            .deploy_delta_paths
            .iter()
            .all(|path| project_safe_theme_path(path.as_bytes()).as_deref() == Some(path.as_str()))
        && (report.deploy_delta_paths_withheld
            || report.deploy_delta_path_count == report.deploy_delta_paths.len())
}

fn confirmed_ambiguous_push(
    result: &ExecutionStepResult,
    expected_deploy_commit: Option<&str>,
    expected_branch: &str,
) -> bool {
    let expected_ref = format!("origin/{expected_branch}");
    let evidence = result
        .evidence
        .as_ref()
        .and_then(serde_json::Value::as_object);
    let expected_commit = expected_deploy_commit.filter(|commit| canonical_sha(commit));
    result.pushed_ref.as_deref() == Some(expected_ref.as_str())
        && evidence
            .and_then(|evidence| evidence.get("remote_binding_status"))
            .and_then(serde_json::Value::as_str)
            == Some("deploy_merge_confirmed")
        && evidence
            .and_then(|evidence| evidence.get("push_command_status"))
            .and_then(serde_json::Value::as_str)
            == Some("ambiguous")
        && evidence
            .and_then(|evidence| evidence.get("remote_sha"))
            .and_then(serde_json::Value::as_str)
            == expected_commit
}

fn project_push_failure_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    const DIAGNOSTIC: [&str; 3] = ["exit_status", "failure_phase", "process_category"];
    const AMBIGUOUS: [&str; 14] = [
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
    ];
    const POST_BINDING: [&str; 12] = [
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
        "remote_sha",
    ];
    let source = evidence.and_then(serde_json::Value::as_object);
    let phase = source
        .and_then(|source| source.get("failure_phase"))
        .and_then(serde_json::Value::as_str);
    let command_status = source
        .and_then(|source| source.get("push_command_status"))
        .and_then(serde_json::Value::as_str);
    let domain = if phase == Some("push-command") && command_status == Some("ambiguous") {
        AMBIGUOUS.as_slice()
    } else if phase == Some("post-push-remote-binding") {
        POST_BINDING.as_slice()
    } else {
        &[]
    };
    let mut projected = serde_json::Map::new();
    for key in domain.iter().chain(DIAGNOSTIC.iter()) {
        if let Some(value) = source.and_then(|source| source.get(*key)) {
            projected.insert((*key).to_owned(), value.clone());
        }
    }
    serde_json::Value::Object(projected)
}

fn project_readback_failure_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    const DIAGNOSTIC: [&str; 3] = ["exit_status", "failure_phase", "process_category"];
    const LATE_READBACK: [&str; 12] = [
        "artifact_root_sha256",
        "expected_missing_paths",
        "final_remote_cas_status",
        "final_remote_sha",
        "readback_attempts",
        "readback_expected_deploy_commit",
        "readback_expected_source",
        "readback_poll_interval",
        "readback_poll_timeout",
        "theme_id",
        "theme_name",
        "verified_paths",
    ];
    let source = evidence.and_then(serde_json::Value::as_object);
    let phase = source
        .and_then(|source| source.get("failure_phase"))
        .and_then(serde_json::Value::as_str);
    let domain = if matches!(phase, Some("final-remote-cas" | "artifact-reachability")) {
        LATE_READBACK.as_slice()
    } else {
        &[]
    };
    let mut projected = serde_json::Map::new();
    for key in domain.iter().chain(DIAGNOSTIC.iter()) {
        if let Some(value) = source.and_then(|source| source.get(*key)) {
            projected.insert((*key).to_owned(), value.clone());
        }
    }
    serde_json::Value::Object(projected)
}

fn failed_readback_cannot_claim(
    evidence: Option<&serde_json::Value>,
    prior: &[String],
) -> Vec<String> {
    const PUBLISH: &str = "Shopify theme publish has not been executed";
    const ROLLOUT: &str = "all configured store rollouts have not been completed";
    const BINDING: &str =
        "Shopify connected branch is operator-declared and not independently read from Shopify";
    const FINALIZATION: &str = "OpenSpec-native evidence finalization has not been completed";
    const RUNTIME_ROOT: &str = "runtime path preflight does not bind subsequent directory creation or mutation to the validated root";
    let final_cas_failed = evidence
        .and_then(|evidence| evidence.get("final_remote_cas_status"))
        .and_then(serde_json::Value::as_str)
        == Some("failed");
    let first = if final_cas_failed {
        "deploy branch final remote CAS is incomplete"
    } else {
        "Shopify Connector readback has not been completed"
    };
    let mut claims = [first, PUBLISH, ROLLOUT, BINDING, FINALIZATION, RUNTIME_ROOT]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for limitation in [
        RUNTIME_READER_PREFLIGHT_LIMITATION,
        RUNTIME_READER_FINAL_READ_LIMITATION,
        CONNECTED_ORIGIN_SAMPLE_LIMITATION,
        SOURCE_OBJECT_RESIDUE_LIMITATION,
    ] {
        if prior.iter().any(|claim| claim == limitation) {
            claims.push(limitation.to_owned());
        }
    }
    claims
}

fn append_limitation_once(claims: &mut Vec<String>, limitation: &str) {
    if !claims.iter().any(|claim| claim == limitation) {
        claims.push(limitation.to_owned());
    }
}

fn project_artifact_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    const KEYS: [&str; 5] = [
        "artifact_published",
        "artifact_root_sha256",
        "deliverable",
        "evaluation_ref",
        "evaluation_sha256",
    ];
    let source = evidence.and_then(serde_json::Value::as_object);
    let mut projected = serde_json::Map::new();
    for key in KEYS {
        if let Some(value) = source.and_then(|source| source.get(key)) {
            projected.insert(key.to_owned(), value.clone());
        }
    }
    serde_json::Value::Object(projected)
}

fn artifact_post_result_failure<Adapter: ExecutionAdapter>(
    mut report: ExecutionReport,
    index: usize,
    adapter: &mut Adapter,
    source_before: &str,
    mut evidence: serde_json::Value,
    phase: &'static str,
    error: ExecutionError,
) -> ExecutionOutcome {
    let summary = format!("step artifact failed during {phase}");
    if let Some(evidence) = evidence.as_object_mut() {
        evidence.insert(
            "failure_phase".to_owned(),
            serde_json::Value::String(phase.to_owned()),
        );
        evidence.insert(
            "process_category".to_owned(),
            serde_json::Value::String("validation".to_owned()),
        );
    }
    report.status = ExecutionStatus::Failed;
    report.stop_reason = Some(format!("artifact failed during {phase}: {error}"));
    report.steps[index].status = Some(StepStatus::Failed);
    report.steps[index].summary = summary;
    report.steps[index].evidence = Some(evidence);
    mark_all(&mut report.steps[index + 1..], StepStatus::Skipped);
    report.source_commit_after = source_after(adapter, source_before);
    ExecutionOutcome {
        report,
        error: Some(error),
    }
}

fn step_precheck_failure<Adapter: ExecutionAdapter>(
    mut report: ExecutionReport,
    index: usize,
    adapter: &mut Adapter,
    source_before: &str,
    step: StepId,
    phase: &'static str,
    error: ExecutionError,
) -> ExecutionOutcome {
    let summary = format!("step {step} failed during {phase}");
    let mut evidence = serde_json::Map::new();
    if let Some(exit_status) = error.discovered_exit_code {
        evidence.insert(
            "exit_status".to_owned(),
            serde_json::Value::Number(exit_status.into()),
        );
    }
    evidence.insert(
        "failure_phase".to_owned(),
        serde_json::Value::String(phase.to_owned()),
    );
    evidence.insert(
        "process_category".to_owned(),
        serde_json::Value::String("validation".to_owned()),
    );
    report.status = ExecutionStatus::Failed;
    report.stop_reason = Some(format!("{step} failed during {phase}: {error}"));
    if report.deployment_status == DeploymentStatus::NotStarted && step != StepId::ThemeCheck {
        report.deployment_status = DeploymentStatus::Failed;
    }
    report.steps[index].status = Some(StepStatus::Failed);
    report.steps[index].summary = summary;
    report.steps[index].evidence = Some(serde_json::Value::Object(evidence));
    mark_all(&mut report.steps[index + 1..], StepStatus::Skipped);
    report.source_commit_after = source_after(adapter, source_before);
    ExecutionOutcome {
        report,
        error: Some(error),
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

fn missing_push_commit_outcome(mut report: ExecutionReport, index: usize) -> ExecutionOutcome {
    let error = ExecutionError::new("push requires the governed deploy branch commit");
    report.status = ExecutionStatus::Failed;
    report.stop_reason = Some(error.to_string());
    report.steps[index].status = Some(StepStatus::Failed);
    report.steps[index].summary = "step push failed during command-binding".to_owned();
    report.steps[index].evidence = Some(serde_json::json!({
        "failure_phase": "command-binding",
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
        ConnectedProcessError::TimedOut => "source-commit-git-timeout: Git exceeded its caller-owned deadline; verify local Git and retry".to_owned(),
        ConnectedProcessError::WaitDelay => "source-commit-git-wait-delay: Git descendants retained process pipes after exit; verify local Git and retry".to_owned(),
        ConnectedProcessError::Cancelled => "source-commit-git-cancelled: Git was cancelled after spawn; verify local Git and retry".to_owned(),
        ConnectedProcessError::CancelledBeforeSpawn => "source-commit-git-cancelled: Git was cancelled before spawn; verify local Git and retry".to_owned(),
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

#[cfg(test)]
mod cannot_claim_contract_tests {
    use super::*;

    #[test]
    fn theme_check_authority_failure_has_no_pre_ratchet_evidence() {
        let (result, error) = unavailable_theme_check_authority(
            "Theme Check requires a validated governed lineage result",
        );

        assert!(result.evidence.is_none());
        assert!(result.cannot_claim.is_empty());
        assert!(error.is_some());
    }

    #[test]
    fn readback_failure_reducer_retains_the_connected_network_sample_limitation_once() {
        let prior = vec![
            CONNECTED_ORIGIN_SAMPLE_LIMITATION.to_owned(),
            CONNECTED_ORIGIN_SAMPLE_LIMITATION.to_owned(),
            SOURCE_OBJECT_RESIDUE_LIMITATION.to_owned(),
            SOURCE_OBJECT_RESIDUE_LIMITATION.to_owned(),
        ];

        let claims = failed_readback_cannot_claim(None, &prior);

        assert_eq!(
            claims
                .iter()
                .filter(|claim| claim.as_str() == CONNECTED_ORIGIN_SAMPLE_LIMITATION)
                .count(),
            1
        );
        assert_eq!(
            claims
                .iter()
                .filter(|claim| claim.as_str() == SOURCE_OBJECT_RESIDUE_LIMITATION)
                .count(),
            1
        );
        assert_eq!(
            &claims[claims.len() - 2..],
            [
                CONNECTED_ORIGIN_SAMPLE_LIMITATION,
                SOURCE_OBJECT_RESIDUE_LIMITATION
            ]
        );
    }
}

#[cfg(test)]
mod runtime_step_reader_contract_tests {
    use super::*;
    use crate::deploy::runtime::{
        ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, RunOptions, RunStatus,
        Sensitivity,
    };

    #[test]
    fn artifact_final_read_observes_replacement_after_artifact_validation() {
        let fixture = tempfile::tempdir().expect("create artifact reader fixture");
        fs::write(
            fixture.path().join("stores-config.yaml"),
            "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/theme\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n",
        )
        .expect("write synthetic registry");
        let mut run = Run::create(RunOptions {
            root: fixture.path().to_path_buf(),
            capability: "deploy-plan".to_owned(),
            store_id: "alpha-store".to_owned(),
            run_id: "identity-window".to_owned(),
            source_commit: "a".repeat(40),
            source_worktree_dirty: false,
            source_detached: false,
            remote_write: false,
        })
        .expect("create artifact runtime");
        run.write_artifact(
            "reports/deploy-plan.json",
            ArtifactOptions {
                role: ArtifactRole::Report,
                evidence_eligibility: EvidenceEligibility::FeatureEvidence,
                sensitivity: Sensitivity::Passed,
                content_type: ContentType::ApplicationJson,
            },
            br#"{"stage":"registered"}"#,
        )
        .expect("write registered artifact report");
        run.finish(RunStatus::Succeeded, Vec::new(), None)
            .expect("finish artifact runtime");

        let replacement = br#"{"unknown_after_validation":true}"#;
        let bytes = load_artifact_runtime_report_bytes_with_hook(
            fixture.path(),
            "alpha-store",
            "identity-window",
            |path| fs::write(path, replacement).expect("replace final artifact report"),
        )
        .expect("plain final read observes replacement bytes");

        assert_eq!(bytes, replacement);
        assert!(super::super::artifact::decode_report(&bytes).is_err());
    }
}
