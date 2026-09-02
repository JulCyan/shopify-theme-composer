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
};
use super::plan::{
    DEFAULT_THEME_CHECK_CONFIG, Plan, Step, StepId, StepStatus, ThemeCheckMode, readback_command,
};
use super::push::{
    PushGitRunner, PushOptions, PushProcessContext, PushSuccessReport, SystemPushGitRunner,
    push_governed_deploy_with_runner,
};
use super::readback::{
    DEFAULT_READBACK_POLL_INTERVAL_NANOS, DEFAULT_READBACK_POLL_TIMEOUT_NANOS,
    FrozenDeployBindingOptions, FrozenReadbackAuthority, GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM,
    GovernedReadbackOptions, ReadbackDeliveryError, ReadbackDeliveryOptions,
    ReadbackDeliveryResult, SystemGovernedReadbackGitRunner, SystemReadbackFilesystem,
    SystemReadbackPollTimer, SystemThemePullRunner, TEMP_CLEANUP_CANNOT_CLAIM, clean_readback_path,
    effective_readback_poll_interval, effective_readback_poll_timeout,
    freeze_governed_readback_with_runner, go_duration_string, run_readback_delivery_with,
    validate_frozen_deploy_binding_with_push_runner, validate_frozen_deploy_binding_with_runner,
};
use super::runtime::Run;
use super::source_gate::{SourceBranchGateStatus, inspect_source_branch_gate_with_git_and_context};
use super::sync::{
    SyncGitRunner, SyncProcessContext, synchronize_deploy_branch_with_runner_and_context,
};
use super::target::{ResolutionStatus, TargetProcessContext, revalidate_shopify_target};
use super::theme_check::{
    THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM, THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
    THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM, THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
    ThemeCheckCandidateAuthority, ThemeCheckWorkflowOutcome, run_theme_check_workflow,
};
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
const RUNTIME_ROOT_LIMITATION: &str = "runtime path preflight does not bind subsequent directory creation or mutation to the validated root";
const CONNECTOR_READBACK_LIMITATION: &str = "Shopify Connector readback has not been completed";
const PUBLISH_LIMITATION: &str = "Shopify theme publish has not been executed";
const ROLLOUT_LIMITATION: &str = "all configured store rollouts have not been completed";
const BINDING_LIMITATION: &str =
    "Shopify connected branch is operator-declared and not independently read from Shopify";
const FINALIZATION_LIMITATION: &str =
    "OpenSpec-native evidence finalization has not been completed";
const PUSH_VERIFICATION_LIMITATION: &str = "deploy branch push final verification is incomplete";
const FINAL_CAS_LIMITATION: &str = "deploy branch final remote CAS is incomplete";
const THEME_CHECK_NONE_LIMITATION: &str =
    "Theme Check was not requested and the deploy merge cannot be claimed as Theme Check passed";
const NO_CONTENT_LIMITATION: &str = "this deploy changed no theme-tree content and does not prove a Shopify Connector content write";
const POST_THEME_CHECK_LIMITATION: &str = "post-deploy Theme Check did not pass";
const ARTIFACT_REACHABILITY_THEME_CHECK_LIMITATION: &str = "artifact reachability through the deploy merge second parent does not prove Theme Check passed";
const LINEAGE_TEMP_CLEANUP_LIMITATION: &str =
    "lineage temporary-index cleanup outcome is not observable";
const LINEAGE_ROLLBACK_LIMITATION: &str =
    "lineage failure does not prove local Git state was rolled back";

const PUSHED_READBACK_INCOMPLETE_BASE: [&str; 6] = [
    CONNECTOR_READBACK_LIMITATION,
    PUBLISH_LIMITATION,
    ROLLOUT_LIMITATION,
    BINDING_LIMITATION,
    FINALIZATION_LIMITATION,
    RUNTIME_ROOT_LIMITATION,
];
const FINAL_CAS_INCOMPLETE_BASE: [&str; 6] = [
    FINAL_CAS_LIMITATION,
    PUBLISH_LIMITATION,
    ROLLOUT_LIMITATION,
    BINDING_LIMITATION,
    FINALIZATION_LIMITATION,
    RUNTIME_ROOT_LIMITATION,
];
const PASSED_BASE: [&str; 5] = [
    PUBLISH_LIMITATION,
    ROLLOUT_LIMITATION,
    BINDING_LIMITATION,
    FINALIZATION_LIMITATION,
    RUNTIME_ROOT_LIMITATION,
];
const POST_THEME_CHECK_FAILURE_BASE: [&str; 7] = [
    POST_THEME_CHECK_LIMITATION,
    ARTIFACT_REACHABILITY_THEME_CHECK_LIMITATION,
    PUBLISH_LIMITATION,
    ROLLOUT_LIMITATION,
    BINDING_LIMITATION,
    FINALIZATION_LIMITATION,
    RUNTIME_ROOT_LIMITATION,
];
const CONDITIONAL_LIMITATIONS: [&str; 12] = [
    RUNTIME_READER_PREFLIGHT_LIMITATION,
    RUNTIME_READER_FINAL_READ_LIMITATION,
    CONNECTED_ORIGIN_SAMPLE_LIMITATION,
    SOURCE_OBJECT_RESIDUE_LIMITATION,
    THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM,
    THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
    THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
    THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM,
    GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM,
    TEMP_CLEANUP_CANNOT_CLAIM,
    LINEAGE_TEMP_CLEANUP_LIMITATION,
    LINEAGE_ROLLBACK_LIMITATION,
];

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
    preserve_empty_evidence: bool,
}

impl ExecutionError {
    pub fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            discovered_exit_code: None,
            preserve_empty_evidence: false,
        }
    }

    pub fn with_exit_code(context: impl Into<String>, exit_code: Option<i32>) -> Self {
        Self {
            context: context.into(),
            discovered_exit_code: exit_code,
            preserve_empty_evidence: false,
        }
    }

    fn with_source_empty_evidence(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            discovered_exit_code: None,
            preserve_empty_evidence: true,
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

    const fn preserves_empty_evidence(&self) -> bool {
        self.preserve_empty_evidence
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
    pub readback_poll_interval_nanos: Option<i64>,
    pub readback_poll_timeout_nanos: Option<i64>,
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
    pub context: ConnectedProcessContext,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionProcessError {
    Start,
    Nonzero(Option<i32>),
    Wait,
    Capture,
    Cancelled,
    CancelledBeforeSpawn,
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

    #[cfg(test)]
    pub(crate) fn is_cancelled(&self) -> bool {
        self.source.is_cancelled()
            && self.target.is_cancelled()
            && self.push.is_cancelled()
            && self.sync.is_cancelled()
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
        let fresh = inspect_source_branch_gate_with_git_and_context(
            root,
            &frozen.expected_branch,
            "git",
            &self.context.source,
        );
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
            let outcome = run_artifact_step(
                &mut self.process_runner,
                &self.root,
                step,
                plan,
                self.context.source.clone(),
            );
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
                self.context.source.clone(),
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
            return project_theme_check_workflow_outcome(outcome);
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
            summary: "step theme-check failed during input-freeze".to_owned(),
            evidence: Some(serde_json::json!({
                "failure_phase": "input-freeze",
                "process_category": "validation",
            })),
            ..ExecutionStepResult::default()
        },
        Some(ExecutionError::new(context)),
    )
}

fn project_theme_check_workflow_outcome(
    outcome: ThemeCheckWorkflowOutcome,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let ThemeCheckWorkflowOutcome {
        mut summary,
        mut evidence,
        cannot_claim,
        error,
    } = outcome;
    let error = error.map(|error| {
        if error.category() == "identity-after" {
            evidence = None;
            summary = error.to_string();
            return ExecutionError::with_source_empty_evidence(error.to_string());
        }
        let phase = theme_check_report_phase(error.category());
        let evidence = evidence.get_or_insert_with(|| serde_json::json!({}));
        let evidence = evidence
            .as_object_mut()
            .expect("Theme Check safe evidence is an object");
        evidence.insert("failure_phase".to_owned(), serde_json::json!(phase));
        if let Some(exit_code) = error.exit_code().filter(|exit_code| *exit_code > 0) {
            evidence.insert("process_category".to_owned(), serde_json::json!("nonzero"));
            evidence.insert("exit_status".to_owned(), serde_json::json!(exit_code));
        } else if !matches!(phase, "cli-identity" | "text-process" | "json-process") {
            evidence.insert(
                "process_category".to_owned(),
                serde_json::json!("validation"),
            );
        }
        ExecutionError::with_exit_code(error.to_string(), error.exit_code())
    });
    (
        ExecutionStepResult {
            summary,
            evidence,
            cannot_claim: cannot_claim.into_iter().map(str::to_owned).collect(),
            ..ExecutionStepResult::default()
        },
        error,
    )
}

fn run_artifact_step<Runner: ExecutionProcessRunner>(
    runner: &mut Runner,
    adapter_root: &Path,
    step: &Step,
    plan: &Plan,
    context: ConnectedProcessContext,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let output = runner.run(ExecutionProcessCall {
        command: step.command.iter().map(OsString::from).collect(),
        cwd: (!adapter_root.as_os_str().is_empty()).then(|| adapter_root.to_path_buf()),
        context,
    });
    if let Some(process_error) = output.error {
        let (category, exit_status) = match process_error {
            ExecutionProcessError::Start => ("start", None),
            ExecutionProcessError::Nonzero(status) => ("nonzero", status),
            ExecutionProcessError::Wait | ExecutionProcessError::Capture => ("io", None),
            ExecutionProcessError::Cancelled | ExecutionProcessError::CancelledBeforeSpawn => {
                ("cancelled", None)
            }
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
    context: ConnectedProcessContext,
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
        context,
    });
    if let Some(process_error) = output.error {
        let (category, exit_status) = match process_error {
            ExecutionProcessError::Start => ("start", None),
            ExecutionProcessError::Nonzero(status) => ("nonzero", status),
            ExecutionProcessError::Wait | ExecutionProcessError::Capture => ("io", None),
            ExecutionProcessError::Cancelled | ExecutionProcessError::CancelledBeforeSpawn => {
                ("cancelled", None)
            }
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
        let governed_blob_lookup_attempted =
            governed_blob_lookup_will_attempt(&plan.readback_paths);
        let authority = match runtime.freeze_remote_authority(&governed, &plan.readback_paths) {
            Ok(authority) => authority,
            Err(error) => {
                let (mut result, error) = readback_step_failure("expected-freeze", error);
                if governed_blob_lookup_attempted {
                    result
                        .cannot_claim
                        .push(GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM.to_owned());
                }
                return (result, error);
            }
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
    let result_deploy_commit = nonempty(expected_deploy_commit.clone());
    let result_artifact_commit = nonempty(artifact_commit.clone());
    let result_lineage_commit = lineage_report.and_then(|report| report.lineage_commit.clone());
    let result_lineage_outcome = lineage_report.and_then(|report| report.outcome);
    let configured_poll_interval_nanos = runtime.configured_poll_interval_nanos();
    let configured_poll_timeout_nanos = runtime.configured_poll_timeout_nanos();
    let readback_poll_interval_nanos =
        effective_readback_poll_interval(configured_poll_interval_nanos);
    let readback_poll_timeout_nanos =
        effective_readback_poll_timeout(configured_poll_timeout_nanos);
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
        configured_poll_interval_nanos,
        configured_poll_timeout_nanos,
    };
    let (delivery, error) = runtime.deliver(delivery_options, target_context, push_context);
    let readback = delivery
        .readback
        .as_ref()
        .map(|readback| serde_json::to_value(readback).expect("readback result serializes"));
    let mut cannot_claim = Vec::with_capacity(2);
    if plan.remote_write && governed_blob_lookup_will_attempt(&plan.readback_paths) {
        cannot_claim.push(GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM.to_owned());
    }
    cannot_claim.push(TEMP_CLEANUP_CANNOT_CLAIM.to_owned());
    let result = ExecutionStepResult {
        summary: delivery.summary,
        evidence: Some(delivery.evidence),
        cannot_claim,
        readback,
        deploy_commit: result_deploy_commit,
        artifact_commit: result_artifact_commit,
        lineage_commit: result_lineage_commit,
        lineage_outcome: result_lineage_outcome,
        readback_paths: plan.readback_paths.clone(),
        readback_poll_interval_nanos: Some(readback_poll_interval_nanos),
        readback_poll_timeout_nanos: Some(readback_poll_timeout_nanos),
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

fn governed_blob_lookup_will_attempt(paths: &[String]) -> bool {
    let Some(raw) = paths.first() else {
        return false;
    };
    clean_readback_path(raw).is_ok_and(|path| path == *raw)
}

fn readback_step_failure(
    phase: &'static str,
    error: ExecutionError,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let mut evidence = serde_json::Map::new();
    if let Some(exit_status) = error.discovered_exit_code.filter(|status| *status > 0) {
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
    let Some(_artifact_report) = artifact_report else {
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
    if plan
        .source_branch_gate
        .as_ref()
        .and_then(|gate| gate.head.as_deref())
        .filter(|commit| canonical_sha(commit))
        .is_none()
    {
        return push_step_failure(
            Default::default(),
            "source-revalidation",
            "validation",
            None,
            "push source authority is unavailable",
        );
    }
    let (Some(lineage_commit), Some(artifact_commit), Some(lineage_outcome)) = (
        lineage_report
            .lineage_commit
            .as_deref()
            .filter(|commit| canonical_sha(commit)),
        lineage_report
            .artifact_commit
            .as_deref()
            .filter(|commit| canonical_sha(commit)),
        lineage_report.outcome,
    ) else {
        return push_step_failure(
            Default::default(),
            "governed-binding",
            "validation",
            None,
            "push governed lineage identities are unavailable",
        );
    };
    let binding_options = FrozenDeployBindingOptions {
        connected_root: PathBuf::from(&plan.connected_root),
        deploy_commit: deploy_commit.to_owned(),
        deploy_ref: plan.deploy_ref.clone(),
        lineage_commit: lineage_commit.to_owned(),
        artifact_commit: artifact_commit.to_owned(),
        outcome: lineage_outcome,
        context: context.clone(),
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
    let (result, error) = push_governed_deploy_with_runner(&push_options, runner, |runner| {
        validate_frozen_deploy_binding_with_push_runner(&binding_options, runner).map_err(|_| ())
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

    if call.context.is_cancelled() {
        return ExecutionProcessOutput::failed(
            ExecutionProcessError::CancelledBeforeSpawn,
            Vec::new(),
        );
    }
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
    let (status, cancelled) = match wait_for_execution_child(&mut child, &call.context) {
        Ok(result) => result,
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
    if cancelled {
        return ExecutionProcessOutput::failed(ExecutionProcessError::Cancelled, bytes);
    }
    if status.success() {
        ExecutionProcessOutput::success(bytes)
    } else {
        ExecutionProcessOutput::failed(
            ExecutionProcessError::Nonzero(status.code().filter(|code| *code > 0)),
            bytes,
        )
    }
}

#[cfg(unix)]
fn wait_for_execution_child(
    child: &mut std::process::Child,
    context: &ConnectedProcessContext,
) -> Result<(std::process::ExitStatus, bool), ExecutionProcessError> {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    use rustix::process::{Pid, Signal, kill_process};

    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ExecutionProcessError::Start);
    };
    let (completed, watchdog) = mpsc::channel();
    let context = context.clone();
    let cancellation = std::thread::spawn(move || {
        loop {
            if context.is_cancelled() {
                let _ = kill_process(pid, Signal::KILL);
                return true;
            }
            match watchdog.recv_timeout(Duration::from_millis(10)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return false,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    });
    let status = child.wait().map_err(|_| ExecutionProcessError::Wait);
    let _ = completed.send(());
    let cancelled = cancellation
        .join()
        .map_err(|_| ExecutionProcessError::Wait)?;
    status.map(|status| (status, cancelled))
}

#[cfg(not(unix))]
fn run_system_execution_process(call: ExecutionProcessCall) -> ExecutionProcessOutput {
    if call.context.is_cancelled() {
        return ExecutionProcessOutput::failed(
            ExecutionProcessError::CancelledBeforeSpawn,
            Vec::new(),
        );
    }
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
    let mut validated_lineage_report: Option<LineageReport> = None;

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
        let mut step = plan.steps[index].clone();
        if step.id == StepId::Readback && !plan.readback_paths.is_empty() {
            let command = readback_command(&plan, &plan.readback_paths);
            step.command.clone_from(&command);
            report.steps[index].command = command;
        }
        if step.id == StepId::Push {
            let Some(deploy_commit) = report.deploy_commit.as_deref() else {
                return missing_push_commit_outcome(report, index);
            };
            let command = push_command(&plan.connected_root, &plan.deploy_branch, deploy_commit);
            step.command.clone_from(&command);
            report.steps[index].command = command;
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
        let returned_readback = result.readback.take();
        let returned_readback_present = returned_readback.is_some();
        let returned_readback_passed = returned_readback.as_ref().is_some_and(readback_passed);
        result.readback = if step.id == StepId::Readback {
            returned_readback
                .as_ref()
                .and_then(|readback| project_readback_fact(&plan, readback))
        } else {
            None
        };
        append_closed_step_limitations(step.id, &mut report.cannot_claim, &result.cannot_claim);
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
            let preserve_empty_evidence = error.preserves_empty_evidence();
            if preserve_empty_evidence {
                result.evidence = None;
            } else {
                result.evidence = Some(project_step_failure_evidence(
                    step.id,
                    result.evidence.as_ref(),
                ));
                if result
                    .evidence
                    .as_ref()
                    .and_then(|evidence| evidence.get("failure_phase"))
                    .and_then(serde_json::Value::as_str)
                    .is_none()
                {
                    return step_projection_failure_with_exit_code(
                        report,
                        index,
                        adapter,
                        &source_before,
                        step.id,
                        default_failure_phase(step.id),
                        error.observed_exit_code(),
                    );
                }
            }
            if step.id == StepId::DeployBranchSync {
                let Some(evidence) =
                    bind_sync_failure_evidence(&plan, &result, result.evidence.as_ref())
                else {
                    return step_projection_failure_with_exit_code(
                        report,
                        index,
                        adapter,
                        &source_before,
                        step.id,
                        "result-identity",
                        error.observed_exit_code(),
                    );
                };
                result.evidence = Some(evidence);
            }
            if step.id == StepId::ThemeCheck
                && theme_check_failure_requires_authority(result.evidence.as_ref())
            {
                let Some(evidence) = bind_theme_check_evidence(
                    &plan,
                    &report,
                    validated_artifact_report.as_ref(),
                    validated_lineage_report.as_ref(),
                    result.evidence.as_ref(),
                    ThemeCheckProjectionKind::RatchetFailure,
                ) else {
                    return step_projection_failure_with_exit_code(
                        report,
                        index,
                        adapter,
                        &source_before,
                        step.id,
                        "consistency",
                        error.observed_exit_code(),
                    );
                };
                result.evidence = Some(evidence);
            }
            if step.id == StepId::Readback
                && !readback_failure_requires_passed_fact(result.evidence.as_ref())
            {
                result.readback = None;
            }
            if step.id == StepId::Readback
                && readback_failure_requires_passed_fact(result.evidence.as_ref())
            {
                if !returned_readback_passed {
                    return step_projection_failure_with_exit_code(
                        report,
                        index,
                        adapter,
                        &source_before,
                        step.id,
                        "result-construction",
                        error.observed_exit_code(),
                    );
                }
                let bound = bind_readback_evidence(
                    &plan,
                    &report,
                    validated_artifact_report.as_ref(),
                    validated_lineage_report.as_ref(),
                    &result,
                    result.evidence.as_ref(),
                    ReadbackProjectionKind::LateFailure,
                );
                let Some(evidence) = bound.filter(|evidence| {
                    result.readback.is_some()
                        && readback_fact_matches_evidence(result.readback.as_ref(), Some(evidence))
                }) else {
                    return step_projection_failure_with_exit_code(
                        report,
                        index,
                        adapter,
                        &source_before,
                        step.id,
                        "result-construction",
                        error.observed_exit_code(),
                    );
                };
                result.evidence = Some(evidence);
            }
            if step.id == StepId::Push && push_failure_has_domain(result.evidence.as_ref()) {
                let Some(evidence) = bind_push_failure_evidence(
                    &plan,
                    &result,
                    report.deploy_commit.as_deref(),
                    result.evidence.as_ref(),
                ) else {
                    return step_projection_failure_with_exit_code(
                        report,
                        index,
                        adapter,
                        &source_before,
                        step.id,
                        "post-push-remote-binding",
                        error.observed_exit_code(),
                    );
                };
                result.evidence = Some(evidence);
            }
            if step.id == StepId::Push && push_command_attempted(result.evidence.as_ref()) {
                report.cannot_claim =
                    push_verification_incomplete_cannot_claim(&report.cannot_claim);
            }
            if step.id == StepId::Readback {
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
                if plan.theme_check_mode == ThemeCheckMode::Post
                    && report.deployment_status == DeploymentStatus::ReadbackVerified
                {
                    report.cannot_claim = post_theme_check_failure_cannot_claim(
                        &report.cannot_claim,
                        report_deploy_content_changed(&report),
                    );
                }
            }
            if report.deployment_status == DeploymentStatus::NotStarted
                && step.id != StepId::ThemeCheck
            {
                report.deployment_status = DeploymentStatus::Failed;
            }
            report.steps[index].status = Some(StepStatus::Failed);
            report.steps[index].summary = if preserve_empty_evidence {
                result.summary.clone()
            } else {
                closed_failure_summary(step.id, result.evidence.as_ref())
            };
            if evidence_present(result.evidence.as_ref()) {
                report.steps[index].evidence = result.evidence;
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
                return step_post_result_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "report-binding",
                    ExecutionError::new("lineage step returned no structured governed result"),
                    ExecutionStatus::Failed,
                    DeploymentStatus::Failed,
                );
            };
            if !valid_lineage_structured_result(lineage_report) {
                return step_post_result_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "report-binding",
                    ExecutionError::new("lineage step returned invalid governed identities"),
                    ExecutionStatus::Failed,
                    DeploymentStatus::Failed,
                );
            }
            result.summary = "Governed artifact lineage validated".to_owned();
            result.evidence = Some(lineage_evidence(lineage_report));
            result.deploy_commit = lineage_report.deploy_commit.clone();
            result.artifact_commit = lineage_report.artifact_commit.clone();
            result.lineage_commit = lineage_report.lineage_commit.clone();
            result.lineage_outcome = lineage_report.outcome;
            result.readback_paths = lineage_report.readback_paths.clone().unwrap_or_default();
            validated_lineage_report = Some(lineage_report.clone());
        }

        if step.id == StepId::Push {
            let Some(push_report) = result.push_report.as_ref() else {
                return step_post_result_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "post-push-remote-binding",
                    ExecutionError::new("push step returned no structured confirmed result"),
                    ExecutionStatus::Incomplete,
                    DeploymentStatus::Failed,
                );
            };
            if !valid_push_structured_result(
                push_report,
                report.deploy_commit.as_deref(),
                &plan.deploy_branch,
            ) {
                return step_post_result_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "post-push-remote-binding",
                    ExecutionError::new("push step returned invalid confirmed identities"),
                    ExecutionStatus::Incomplete,
                    DeploymentStatus::Failed,
                );
            }
            result.summary =
                "Deploy branch push and post-push remote-ref verification passed".to_owned();
            result.evidence = Some(push_report.evidence());
            result.pushed_ref = Some(push_report.pushed_ref.clone());
        }

        result.evidence = match project_step_success_evidence(
            step.id,
            result.evidence.as_ref(),
            plan.remote_write,
        ) {
            Ok(evidence) => Some(evidence),
            Err(phase) => {
                return step_projection_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    phase,
                );
            }
        };
        if step.id == StepId::DeployBranchSync {
            let Some(evidence) =
                bind_sync_success_evidence(&plan, &result, result.evidence.as_ref())
            else {
                return step_validation_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "result-identity",
                    ExecutionError::new(
                        "deploy-branch-sync returned an incomplete or invalid safe evidence projection",
                    ),
                    ExecutionStatus::Failed,
                    None,
                );
            };
            result.evidence = Some(evidence);
        }
        if step.id == StepId::ThemeCheck {
            let Some(evidence) = bind_theme_check_evidence(
                &plan,
                &report,
                validated_artifact_report.as_ref(),
                validated_lineage_report.as_ref(),
                result.evidence.as_ref(),
                ThemeCheckProjectionKind::Success,
            ) else {
                return step_projection_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "consistency",
                );
            };
            result.evidence = Some(evidence);
        }
        if step.id == StepId::Readback {
            let Some(evidence) = bind_readback_evidence(
                &plan,
                &report,
                validated_artifact_report.as_ref(),
                validated_lineage_report.as_ref(),
                &result,
                result.evidence.as_ref(),
                ReadbackProjectionKind::Success,
            ) else {
                return step_projection_failure(
                    report,
                    index,
                    adapter,
                    &source_before,
                    step.id,
                    "result-construction",
                );
            };
            result.evidence = Some(evidence);
        }
        if step.id == StepId::Readback
            && (!returned_readback_present
                || result.readback.is_none()
                || !readback_fact_matches_evidence(
                    result.readback.as_ref(),
                    result.evidence.as_ref(),
                ))
        {
            return step_projection_failure(
                report,
                index,
                adapter,
                &source_before,
                step.id,
                "result-construction",
            );
        }
        result.summary =
            closed_success_summary(step.id, plan.theme_check_mode, result.evidence.as_ref());

        report.steps[index].status = Some(StepStatus::Passed);
        report.steps[index].summary = result.summary;
        report.steps[index].evidence = result.evidence;
        if step.id == StepId::ThemeCheck {
            report.theme_check_status = ThemeCheckStatus::Passed;
        }
        if step.id == StepId::ArtifactLineageMerge
            && let Some(deploy_commit) = result.deploy_commit.filter(|value| canonical_sha(value))
        {
            report.deploy_commit = Some(deploy_commit);
        }
        if step.id == StepId::ArtifactLineageMerge && !result.readback_paths.is_empty() {
            plan.readback_paths.clone_from(&result.readback_paths);
            report
                .plan
                .readback_paths
                .clone_from(&result.readback_paths);
        }
        if step.id == StepId::Push
            && let Some(pushed_ref) = result.pushed_ref
        {
            report.pushed_ref = Some(pushed_ref);
            report.deployment_status = DeploymentStatus::Pushed;
            if step.id == StepId::Push {
                report.cannot_claim = select_cannot_claim_base(
                    &report.cannot_claim,
                    &[],
                    &PUSHED_READBACK_INCOMPLETE_BASE,
                );
            }
        }
        if step.id == StepId::Readback
            && let Some(readback) = result.readback
        {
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
    report.cannot_claim = passed_cannot_claim(&report);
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

fn push_command(root: &str, branch: &str, deploy_commit: &str) -> Vec<String> {
    vec![
        "git".to_owned(),
        "-C".to_owned(),
        root.to_owned(),
        "push".to_owned(),
        "origin".to_owned(),
        format!("{deploy_commit}:refs/heads/{branch}"),
    ]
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
        && evidence.is_some_and(valid_ambiguous_push_failure_evidence)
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

fn project_step_failure_evidence(
    step: StepId,
    evidence: Option<&serde_json::Value>,
) -> serde_json::Value {
    match step {
        StepId::DeployBranchSync => project_sync_failure_evidence(evidence),
        StepId::Artifact | StepId::ArtifactLineageMerge => {
            project_diagnostic_evidence(step, evidence)
        }
        StepId::ThemeCheck => project_theme_check_failure_evidence(evidence),
        StepId::Push => project_push_failure_evidence(evidence),
        StepId::Readback => project_readback_failure_evidence(evidence),
    }
}

fn project_step_success_evidence(
    step: StepId,
    evidence: Option<&serde_json::Value>,
    remote_write: bool,
) -> Result<serde_json::Value, &'static str> {
    let projected = match step {
        StepId::DeployBranchSync => project_sync_success_evidence(evidence),
        StepId::Artifact => project_artifact_evidence(evidence),
        StepId::ArtifactLineageMerge => project_lineage_success_evidence(evidence),
        StepId::ThemeCheck => project_theme_check_success_evidence(evidence),
        StepId::Push => project_push_success_evidence(evidence),
        StepId::Readback => project_readback_success_evidence(evidence),
    };
    if valid_projected_success_evidence(step, &projected, remote_write) {
        Ok(projected)
    } else {
        Err(match step {
            StepId::DeployBranchSync => "result-identity",
            StepId::Artifact => "structured-result",
            StepId::ArtifactLineageMerge => "report-binding",
            StepId::ThemeCheck => "consistency",
            StepId::Push => "post-push-remote-binding",
            StepId::Readback => "result-construction",
        })
    }
}

fn valid_projected_success_evidence(
    step: StepId,
    evidence: &serde_json::Value,
    remote_write: bool,
) -> bool {
    let Some(evidence) = evidence.as_object() else {
        return false;
    };
    match step {
        StepId::DeployBranchSync => {
            // The frozen source allows an empty M0 fake seam to pass the high-level
            // identity gate and continue. Production sync returns the full 12-key shape.
            evidence.is_empty() || evidence.len() == 12
        }
        StepId::Artifact => evidence.len() == 5,
        StepId::ArtifactLineageMerge => {
            evidence.len() == 10
                && evidence
                    .get("readback_paths")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|paths| !paths.is_empty())
        }
        StepId::Push => {
            let count = evidence
                .get("deploy_delta_path_count")
                .and_then(serde_json::Value::as_u64);
            let paths = evidence
                .get("deploy_delta_paths")
                .and_then(serde_json::Value::as_array);
            evidence.len() == 11
                && count.zip(paths).is_some_and(|(count, paths)| {
                    count >= paths.len() as u64
                        && evidence
                            .get("deploy_content_changed")
                            .and_then(serde_json::Value::as_bool)
                            == Some(count > 0)
                        && (evidence
                            .get("deploy_delta_paths_withheld")
                            .and_then(serde_json::Value::as_bool)
                            == Some(true)
                            || count == paths.len() as u64)
                })
        }
        StepId::Readback => {
            let expected_len = if remote_write { 13 } else { 12 };
            let expected_commit = evidence
                .get("readback_expected_deploy_commit")
                .and_then(serde_json::Value::as_str);
            let final_remote_sha = evidence
                .get("final_remote_sha")
                .and_then(serde_json::Value::as_str);
            let remote_shape = evidence
                .get("final_remote_cas_status")
                .and_then(serde_json::Value::as_str)
                == Some(if remote_write {
                    "passed"
                } else {
                    "not_applicable"
                })
                && if remote_write {
                    expected_commit.is_some_and(canonical_sha)
                        && final_remote_sha == expected_commit
                } else {
                    expected_commit == Some("") && final_remote_sha == Some("")
                }
                && evidence.get("expected_missing_paths").is_some_and(|paths| {
                    if remote_write {
                        paths.is_array()
                    } else {
                        paths.is_null()
                    }
                })
                && evidence
                    .get("readback_expected_source")
                    .and_then(serde_json::Value::as_str)
                    == Some(if remote_write {
                        "governed_deploy_commit"
                    } else {
                        "deploy_artifact"
                    });
            evidence.len() == expected_len
                && evidence.contains_key("readback_attempts")
                && evidence.contains_key("artifact_root_sha256")
                && evidence.contains_key("verified_paths")
                && evidence.contains_key("theme_id")
                && evidence.contains_key("theme_name")
                && evidence.contains_key("readback_poll_interval")
                && evidence.contains_key("readback_poll_timeout")
                && remote_shape
                && evidence.contains_key("readback_expected_deploy_commit")
                && evidence.contains_key("artifact_commit") == remote_write
        }
        StepId::ThemeCheck => match evidence.get("policy").and_then(serde_json::Value::as_str) {
            Some("absolute-zero-errors") => evidence.len() == 11,
            Some("frozen-deploy-changed-file-ratchet-v1") => evidence.len() == 27,
            _ => false,
        },
    }
}

fn closed_failure_summary(step: StepId, evidence: Option<&serde_json::Value>) -> String {
    let phase = evidence
        .and_then(serde_json::Value::as_object)
        .and_then(|evidence| evidence.get("failure_phase"))
        .and_then(serde_json::Value::as_str)
        .filter(|phase| valid_failure_phase(step, phase))
        .unwrap_or_else(|| default_failure_phase(step));
    format!("step {step} failed during {phase}")
}

fn closed_success_summary(
    step: StepId,
    theme_check_mode: ThemeCheckMode,
    evidence: Option<&serde_json::Value>,
) -> String {
    match step {
        StepId::DeployBranchSync => {
            let mode = evidence
                .and_then(|evidence| evidence.get("sync_mode"))
                .and_then(serde_json::Value::as_str)
                .filter(|mode| valid_sync_mode(mode))
                .unwrap_or("merge");
            format!("Connected deploy branch synchronization completed ({mode})")
        }
        StepId::Artifact => "Deploy artifact governance validated".to_owned(),
        StepId::ArtifactLineageMerge => "Governed artifact lineage validated".to_owned(),
        StepId::Push => {
            "Deploy branch push and post-push remote-ref verification passed".to_owned()
        }
        StepId::Readback => "Shopify theme readback passed and final remote CAS matched".to_owned(),
        StepId::ThemeCheck if theme_check_mode == ThemeCheckMode::Pre => {
            "Pre-push Theme Check passed".to_owned()
        }
        StepId::ThemeCheck => "Post-readback Theme Check passed".to_owned(),
    }
}

fn default_failure_phase(step: StepId) -> &'static str {
    match step {
        StepId::DeployBranchSync => "local-head",
        StepId::Artifact => "command",
        StepId::ArtifactLineageMerge => "command",
        StepId::ThemeCheck => "input-freeze",
        StepId::Push => "command-binding",
        StepId::Readback => "path-authority",
    }
}

fn valid_failure_phase(step: StepId, phase: &str) -> bool {
    match step {
        StepId::DeployBranchSync => matches!(
            phase,
            "local-head"
                | "pull"
                | "remote-head-after-pull"
                | "conflict-inspection"
                | "identity-validation"
                | "merged-head"
                | "local-ancestry"
                | "remote-ancestry"
                | "connected-readiness"
                | "source-fetch"
                | "source-remote-head"
                | "commit-availability"
                | "final-remote-cas"
                | "result-identity"
        ),
        StepId::Artifact => matches!(
            phase,
            "command"
                | "runtime-report-load"
                | "report-decode"
                | "governance-validation"
                | "structured-result"
        ),
        StepId::ArtifactLineageMerge => matches!(
            phase,
            "source-revalidation"
                | "artifact-authority"
                | "command"
                | "runtime-report-load"
                | "report-decode"
                | "report-binding"
                | "governed-commit-validation"
                | "readback-path-authority"
        ),
        StepId::Push => matches!(
            phase,
            "source-revalidation"
                | "target-revalidation"
                | "artifact-authority"
                | "command-binding"
                | "remote-preflight"
                | "parent-ancestry"
                | "governed-binding"
                | "deploy-delta"
                | "origin-revalidation"
                | "push-command"
                | "post-push-remote-binding"
        ),
        StepId::Readback => matches!(
            phase,
            "artifact-authority"
                | "path-authority"
                | "expected-freeze"
                | "pull-polling"
                | "result-construction"
                | "final-remote-cas"
                | "artifact-reachability"
        ),
        StepId::ThemeCheck => matches!(
            phase,
            "input-freeze"
                | "snapshot-materialization"
                | "cli-identity"
                | "text-process"
                | "json-process"
                | "text-parse"
                | "json-parse"
                | "consistency"
                | "ratchet"
        ),
    }
}

fn theme_check_report_phase(category: &str) -> &'static str {
    if category.starts_with("snapshot-")
        || matches!(category, "candidate-snapshot" | "baseline-snapshot")
    {
        return "snapshot-materialization";
    }
    if category.starts_with("identity-") {
        return "cli-identity";
    }
    if matches!(category, "text-process" | "text-limit" | "process-command") {
        return "text-process";
    }
    if category == "json-process" {
        return "json-process";
    }
    if category.starts_with("text-") {
        return "text-parse";
    }
    if category.starts_with("json-") {
        return "json-parse";
    }
    if category.starts_with("consistency-") {
        return "consistency";
    }
    if category == "ratchet" {
        return "ratchet";
    }
    "input-freeze"
}

fn project_diagnostic_evidence(
    step: StepId,
    evidence: Option<&serde_json::Value>,
) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let mut projected = serde_json::Map::new();
    project_diagnostics(step, source, &mut projected);
    serde_json::Value::Object(projected)
}

fn project_diagnostics(
    step: StepId,
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    let phase = source
        .and_then(|source| source.get("failure_phase"))
        .and_then(serde_json::Value::as_str)
        .filter(|phase| valid_failure_phase(step, phase));
    if let Some(phase) = phase {
        projected.insert(
            "failure_phase".to_owned(),
            serde_json::Value::String(phase.to_owned()),
        );
    }
    copy_if(source, projected, "process_category", |value| {
        value.as_str().is_some_and(|category| {
            matches!(
                category,
                "start" | "nonzero" | "cancelled" | "timeout" | "io" | "decode" | "validation"
            )
        })
    });
    copy_if(source, projected, "exit_status", |value| {
        value
            .as_i64()
            .is_some_and(|status| status > 0 && i32::try_from(status).is_ok())
    });
    phase.map(str::to_owned)
}

fn copy_if(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    valid: impl FnOnce(&serde_json::Value) -> bool,
) {
    if let Some(value) = source.and_then(|source| source.get(key))
        && valid(value)
    {
        projected.insert(key.to_owned(), value.clone());
    }
}

fn canonical_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn canonical_or_unavailable_sha(value: &str) -> bool {
    canonical_sha(value) || value == UNAVAILABLE_COMMIT
}

fn valid_sync_mode(value: &str) -> bool {
    matches!(
        value,
        "up-to-date" | "fast-forward" | "local-ahead" | "merge"
    )
}

fn safe_theme_path_array(value: &serde_json::Value) -> bool {
    value.as_array().is_some_and(|paths| {
        paths.iter().all(|path| {
            path.as_str().is_some_and(|path| {
                project_safe_theme_path(path.as_bytes()).as_deref() == Some(path)
            })
        })
    })
}

fn safe_theme_path_array_or_null(value: &serde_json::Value) -> bool {
    value.is_null() || safe_theme_path_array(value)
}

fn string_array(value: &serde_json::Value) -> bool {
    value
        .as_array()
        .is_some_and(|values| values.iter().all(serde_json::Value::is_string))
}

fn project_sync_failure_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let phase = source
        .and_then(|source| source.get("failure_phase"))
        .and_then(serde_json::Value::as_str)
        .filter(|phase| valid_failure_phase(StepId::DeployBranchSync, phase));
    let mut projected = serde_json::Map::new();
    match phase {
        Some("pull" | "remote-head-after-pull" | "conflict-inspection" | "merged-head") => {
            project_sync_p(source, &mut projected);
            if phase == Some("pull") {
                copy_if(
                    source,
                    &mut projected,
                    "conflict_paths",
                    safe_theme_path_array,
                );
                copy_if(
                    source,
                    &mut projected,
                    "conflict_paths_withheld",
                    serde_json::Value::is_boolean,
                );
                copy_if(
                    source,
                    &mut projected,
                    "recovery_abort_command",
                    string_array,
                );
            }
        }
        Some("identity-validation" | "local-ancestry" | "remote-ancestry") => {
            project_sync_m(source, &mut projected);
        }
        Some("connected-readiness") => {
            project_sync_m(source, &mut projected);
            copy_exact_string(source, &mut projected, "post_pull_validation", &["failed"]);
        }
        Some("source-fetch") => {
            project_sync_r(source, &mut projected);
            copy_exact_string(source, &mut projected, "source_fetch_status", &["failed"]);
        }
        Some("source-remote-head") => {
            project_sync_r(source, &mut projected);
            copy_exact_string(
                source,
                &mut projected,
                "source_fetch_status",
                &["succeeded"],
            );
            copy_if(source, &mut projected, "source_remote_head", |value| {
                value.as_str().is_some_and(canonical_sha)
            });
        }
        Some("commit-availability") => project_sync_s(source, &mut projected),
        Some("final-remote-cas") => {
            project_sync_s(source, &mut projected);
            copy_if(source, &mut projected, "remote_cas_head", |value| {
                value.as_str().is_some_and(canonical_sha)
            });
        }
        Some("local-head" | "result-identity") | None => {}
        Some(_) => {}
    }
    project_diagnostics(StepId::DeployBranchSync, source, &mut projected);
    serde_json::Value::Object(projected)
}

fn project_sync_success_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let mut projected = serde_json::Map::new();
    project_sync_s(source, &mut projected);
    copy_if(source, &mut projected, "remote_cas_head", |value| {
        value.as_str().is_some_and(canonical_or_unavailable_sha)
    });
    serde_json::Value::Object(projected)
}

fn bind_sync_failure_evidence(
    plan: &Plan,
    result: &ExecutionStepResult,
    evidence: Option<&serde_json::Value>,
) -> Option<serde_json::Value> {
    let evidence = evidence?.as_object()?;
    let phase = evidence.get("failure_phase")?.as_str()?;
    let mut required = vec!["failure_phase"];
    let mut optional = vec!["process_category", "exit_status"];
    let has_p = !matches!(phase, "local-head" | "result-identity");
    let has_m = matches!(
        phase,
        "identity-validation"
            | "local-ancestry"
            | "remote-ancestry"
            | "connected-readiness"
            | "source-fetch"
            | "source-remote-head"
            | "commit-availability"
            | "final-remote-cas"
    );
    let has_r = matches!(
        phase,
        "source-fetch" | "source-remote-head" | "commit-availability" | "final-remote-cas"
    );
    let has_s = matches!(phase, "commit-availability" | "final-remote-cas");
    if has_p {
        required.extend([
            "local_head_before",
            "remote_head_after_pull",
            "pull_command",
            "non_interactive",
            "pull_status",
            "remote_head_status",
        ]);
    }
    if phase == "pull" {
        required.extend(["conflict_paths", "conflict_paths_withheld"]);
        optional.push("recovery_abort_command");
    }
    if has_m {
        required.push("connected_head_after_pull");
    }
    if has_r {
        required.extend(["post_pull_validation", "sync_mode"]);
    }
    if phase == "connected-readiness" {
        required.push("post_pull_validation");
    }
    if phase == "source-fetch" {
        required.push("source_fetch_status");
    }
    if phase == "source-remote-head" {
        required.push("source_fetch_status");
        optional.push("source_remote_head");
    }
    if has_s {
        required.extend(["source_fetch_status", "source_remote_head"]);
    }
    if phase == "final-remote-cas" {
        optional.push("remote_cas_head");
    }
    if !required_and_optional_keys(evidence, &required, &optional) {
        return None;
    }
    if has_p
        && (!sync_sha_matches(
            evidence,
            "local_head_before",
            result.connected_head_before.as_deref(),
        ) || !sync_sha_matches(
            evidence,
            "remote_head_after_pull",
            result.remote_deploy_ref.as_deref(),
        ) || evidence
            .get("non_interactive")
            .and_then(serde_json::Value::as_bool)
            != Some(true))
    {
        return None;
    }
    if has_m
        && !sync_sha_matches(
            evidence,
            "connected_head_after_pull",
            result.deploy_ref.as_deref(),
        )
    {
        return None;
    }
    if has_r && !sync_mode_matches_frozen_heads(evidence, result) {
        return None;
    }
    let frozen_remote = result
        .remote_deploy_ref
        .as_deref()
        .filter(|value| canonical_sha(value));
    if has_s
        && evidence
            .get("source_remote_head")
            .and_then(serde_json::Value::as_str)
            != frozen_remote
    {
        return None;
    }
    if phase == "source-remote-head"
        && evidence
            .get("source_remote_head")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|source_remote| Some(source_remote) == frozen_remote)
    {
        return None;
    }
    if phase == "final-remote-cas"
        && evidence
            .get("remote_cas_head")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|remote_cas| Some(remote_cas) == frozen_remote)
    {
        return None;
    }
    if !valid_sync_failure_statuses(evidence, phase) {
        return None;
    }
    if phase == "pull" {
        if !evidence
            .get("conflict_paths")
            .is_some_and(sorted_safe_theme_path_array)
        {
            return None;
        }
        let paths_present = !evidence.get("conflict_paths")?.as_array()?.is_empty();
        let paths_withheld = evidence.get("conflict_paths_withheld")?.as_bool()?;
        if evidence.contains_key("recovery_abort_command") != (paths_present || paths_withheld) {
            return None;
        }
    }

    let mut bound = evidence.clone();
    if has_p {
        bound.insert("pull_command".to_owned(), sync_pull_command(plan));
    }
    if phase == "pull" && bound.contains_key("recovery_abort_command") {
        bound.insert(
            "recovery_abort_command".to_owned(),
            sync_recovery_command(plan),
        );
    }
    Some(serde_json::Value::Object(bound))
}

fn bind_sync_success_evidence(
    plan: &Plan,
    result: &ExecutionStepResult,
    evidence: Option<&serde_json::Value>,
) -> Option<serde_json::Value> {
    let evidence = evidence?.as_object()?;
    if evidence.is_empty() {
        return result
            .deploy_ref
            .is_none()
            .then(|| serde_json::Value::Object(evidence.clone()));
    }
    const REQUIRED: [&str; 12] = [
        "connected_head_after_pull",
        "local_head_before",
        "non_interactive",
        "post_pull_validation",
        "pull_command",
        "pull_status",
        "remote_cas_head",
        "remote_head_after_pull",
        "remote_head_status",
        "source_fetch_status",
        "source_remote_head",
        "sync_mode",
    ];
    if !required_and_optional_keys(evidence, &REQUIRED, &[])
        || evidence
            .get("non_interactive")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || evidence
            .get("pull_status")
            .and_then(serde_json::Value::as_str)
            != Some("succeeded")
        || evidence
            .get("remote_head_status")
            .and_then(serde_json::Value::as_str)
            != Some("resolved")
        || evidence
            .get("post_pull_validation")
            .and_then(serde_json::Value::as_str)
            != Some("passed")
        || evidence
            .get("source_fetch_status")
            .and_then(serde_json::Value::as_str)
            != Some("succeeded")
    {
        return None;
    }
    let local = result
        .connected_head_before
        .as_deref()
        .filter(|value| canonical_sha(value))?;
    let remote = result
        .remote_deploy_ref
        .as_deref()
        .filter(|value| canonical_sha(value))?;
    let merged = result
        .deploy_ref
        .as_deref()
        .filter(|value| canonical_sha(value))?;
    if plan.connected_head_before != local
        || plan.remote_deploy_ref != remote
        || plan.deploy_ref != merged
        || evidence.get("local_head_before")?.as_str()? != local
        || evidence.get("remote_head_after_pull")?.as_str()? != remote
        || evidence.get("connected_head_after_pull")?.as_str()? != merged
        || evidence.get("source_remote_head")?.as_str()? != remote
        || evidence.get("remote_cas_head")?.as_str()? != remote
        || !sync_mode_matches_frozen_heads(evidence, result)
    {
        return None;
    }
    let mut bound = evidence.clone();
    bound.insert("pull_command".to_owned(), sync_pull_command(plan));
    Some(serde_json::Value::Object(bound))
}

fn sync_mode_matches_frozen_heads(
    evidence: &serde_json::Map<String, serde_json::Value>,
    result: &ExecutionStepResult,
) -> bool {
    let local = result
        .connected_head_before
        .as_deref()
        .filter(|value| canonical_sha(value));
    let remote = result
        .remote_deploy_ref
        .as_deref()
        .filter(|value| canonical_sha(value));
    let merged = result
        .deploy_ref
        .as_deref()
        .filter(|value| canonical_sha(value));
    let (Some(local), Some(remote), Some(merged)) = (local, remote, merged) else {
        return false;
    };
    let expected = if local == remote && merged == remote {
        "up-to-date"
    } else if merged == remote {
        "fast-forward"
    } else if merged == local {
        "local-ahead"
    } else {
        "merge"
    };
    evidence
        .get("sync_mode")
        .and_then(serde_json::Value::as_str)
        == Some(expected)
}

fn sync_sha_matches(
    evidence: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    expected: Option<&str>,
) -> bool {
    let expected = expected
        .filter(|value| canonical_sha(value))
        .unwrap_or(UNAVAILABLE_COMMIT);
    evidence.get(key).and_then(serde_json::Value::as_str) == Some(expected)
}

fn valid_sync_failure_statuses(
    evidence: &serde_json::Map<String, serde_json::Value>,
    phase: &str,
) -> bool {
    if matches!(phase, "local-head" | "result-identity") {
        return true;
    }
    let pull_status = evidence
        .get("pull_status")
        .and_then(serde_json::Value::as_str);
    let remote_status = evidence
        .get("remote_head_status")
        .and_then(serde_json::Value::as_str);
    let pull_valid = match phase {
        "pull" | "conflict-inspection" => pull_status == Some("failed"),
        "remote-head-after-pull" => matches!(pull_status, Some("succeeded" | "failed")),
        _ => pull_status == Some("succeeded"),
    };
    let remote_valid = if phase == "remote-head-after-pull" {
        remote_status == Some("failed")
    } else {
        remote_status == Some("resolved")
    };
    pull_valid
        && remote_valid
        && (phase != "connected-readiness"
            || evidence
                .get("post_pull_validation")
                .and_then(serde_json::Value::as_str)
                == Some("failed"))
}

fn sync_pull_command(plan: &Plan) -> serde_json::Value {
    serde_json::json!([
        "git",
        "-C",
        plan.connected_root,
        "pull",
        "--no-rebase",
        "--no-edit",
        "origin",
        plan.deploy_branch,
    ])
}

fn sync_recovery_command(plan: &Plan) -> serde_json::Value {
    serde_json::json!(["git", "-C", plan.connected_root, "merge", "--abort"])
}

fn project_sync_p(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
) {
    for key in ["local_head_before", "remote_head_after_pull"] {
        copy_if(source, projected, key, |value| {
            value.as_str().is_some_and(canonical_or_unavailable_sha)
        });
    }
    copy_if(source, projected, "pull_command", string_array);
    copy_if(source, projected, "non_interactive", |value| {
        value.as_bool() == Some(true)
    });
    copy_exact_string(source, projected, "pull_status", &["succeeded", "failed"]);
    copy_exact_string(
        source,
        projected,
        "remote_head_status",
        &["resolved", "failed"],
    );
}

fn project_sync_m(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
) {
    project_sync_p(source, projected);
    copy_if(source, projected, "connected_head_after_pull", |value| {
        value.as_str().is_some_and(canonical_or_unavailable_sha)
    });
}

fn project_sync_r(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
) {
    project_sync_m(source, projected);
    copy_exact_string(source, projected, "post_pull_validation", &["passed"]);
    copy_if(source, projected, "sync_mode", |value| {
        value.as_str().is_some_and(valid_sync_mode)
    });
}

fn project_sync_s(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
) {
    project_sync_r(source, projected);
    copy_exact_string(source, projected, "source_fetch_status", &["succeeded"]);
    copy_if(source, projected, "source_remote_head", |value| {
        value.as_str().is_some_and(canonical_or_unavailable_sha)
    });
}

fn copy_exact_string(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    allowed: &[&str],
) {
    copy_if(source, projected, key, |value| {
        value.as_str().is_some_and(|value| allowed.contains(&value))
    });
}

fn project_push_failure_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let phase = source
        .and_then(|source| source.get("failure_phase"))
        .and_then(serde_json::Value::as_str);
    let command_status = source
        .and_then(|source| source.get("push_command_status"))
        .and_then(serde_json::Value::as_str);
    let mut projected = serde_json::Map::new();
    if phase == Some("push-command") && command_status == Some("ambiguous") {
        project_push_common(source, &mut projected);
        copy_exact_string(
            source,
            &mut projected,
            "post_push_verification_stage",
            &["push-command-outcome"],
        );
        copy_exact_string(
            source,
            &mut projected,
            "post_push_verification_status",
            &["incomplete"],
        );
        copy_if(source, &mut projected, "push_command_attempted", |value| {
            value.as_bool() == Some(true)
        });
        copy_exact_string(
            source,
            &mut projected,
            "push_command_status",
            &["ambiguous"],
        );
        copy_if(source, &mut projected, "push_command_succeeded", |value| {
            value.as_bool() == Some(false)
        });
        copy_if(
            source,
            &mut projected,
            "remote_binding_readback_attempted",
            |value| value.as_bool() == Some(true),
        );
        copy_exact_string(
            source,
            &mut projected,
            "remote_binding_status",
            &[
                "deploy_merge_confirmed",
                "deploy_merge_not_confirmed",
                "readback_failed",
            ],
        );
        copy_if(source, &mut projected, "remote_sha", |value| {
            value.as_str().is_some_and(canonical_sha)
        });
    } else if phase == Some("post-push-remote-binding") {
        project_push_common(source, &mut projected);
        copy_exact_string(
            source,
            &mut projected,
            "post_push_verification_stage",
            &["remote-binding"],
        );
        copy_exact_string(
            source,
            &mut projected,
            "post_push_verification_status",
            &["failed"],
        );
        copy_if(source, &mut projected, "push_command_attempted", |value| {
            value.as_bool() == Some(true)
        });
        copy_exact_string(
            source,
            &mut projected,
            "push_command_status",
            &["succeeded"],
        );
        copy_if(source, &mut projected, "push_command_succeeded", |value| {
            value.as_bool() == Some(true)
        });
        copy_if(source, &mut projected, "remote_sha", |value| {
            value.as_str().is_some_and(canonical_sha)
        });
    }
    project_diagnostics(StepId::Push, source, &mut projected);
    let valid_domain = match phase {
        Some("push-command") if command_status == Some("ambiguous") => {
            valid_ambiguous_push_failure_evidence(&projected)
        }
        Some("post-push-remote-binding") => valid_post_binding_push_failure_evidence(&projected),
        _ => true,
    };
    if !valid_domain {
        projected.clear();
        project_diagnostics(StepId::Push, source, &mut projected);
    }
    serde_json::Value::Object(projected)
}

fn valid_ambiguous_push_failure_evidence(
    evidence: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    const REQUIRED: [&str; 14] = [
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
        "failure_phase",
    ];
    if !required_and_optional_keys(
        evidence,
        &REQUIRED,
        &["remote_sha", "process_category", "exit_status"],
    ) || !valid_push_common_evidence(evidence)
        || evidence
            .get("post_push_verification_stage")
            .and_then(serde_json::Value::as_str)
            != Some("push-command-outcome")
        || evidence
            .get("post_push_verification_status")
            .and_then(serde_json::Value::as_str)
            != Some("incomplete")
        || evidence
            .get("push_command_attempted")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        || evidence
            .get("push_command_status")
            .and_then(serde_json::Value::as_str)
            != Some("ambiguous")
        || evidence
            .get("push_command_succeeded")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || evidence
            .get("remote_binding_readback_attempted")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
    {
        return false;
    }
    let deploy_commit = evidence
        .get("deploy_commit")
        .and_then(serde_json::Value::as_str);
    match evidence
        .get("remote_binding_status")
        .and_then(serde_json::Value::as_str)
    {
        Some("deploy_merge_confirmed") => {
            evidence
                .get("remote_sha")
                .and_then(serde_json::Value::as_str)
                == deploy_commit
        }
        Some("deploy_merge_not_confirmed") => evidence
            .get("remote_sha")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|remote| canonical_sha(remote) && Some(remote) != deploy_commit),
        Some("readback_failed") => !evidence.contains_key("remote_sha"),
        _ => false,
    }
}

fn push_failure_has_domain(evidence: Option<&serde_json::Value>) -> bool {
    evidence
        .and_then(serde_json::Value::as_object)
        .is_some_and(|evidence| evidence.contains_key("deploy_commit"))
}

fn bind_push_failure_evidence(
    plan: &Plan,
    result: &ExecutionStepResult,
    expected_deploy_commit: Option<&str>,
    evidence: Option<&serde_json::Value>,
) -> Option<serde_json::Value> {
    let expected = expected_deploy_commit.filter(|value| canonical_sha(value))?;
    let evidence = evidence?.as_object()?;
    if evidence
        .get("deploy_commit")
        .and_then(serde_json::Value::as_str)
        != Some(expected)
    {
        return None;
    }
    let phase = evidence.get("failure_phase")?.as_str()?;
    let remote_sha = evidence
        .get("remote_sha")
        .and_then(serde_json::Value::as_str);
    let expected_pushed_ref = format!("origin/{}", plan.deploy_branch);
    let valid_remote = match phase {
        "push-command" => match evidence
            .get("remote_binding_status")
            .and_then(serde_json::Value::as_str)
        {
            Some("deploy_merge_confirmed") => {
                remote_sha == Some(expected)
                    && result.pushed_ref.as_deref() == Some(expected_pushed_ref.as_str())
            }
            Some("deploy_merge_not_confirmed") => {
                result.pushed_ref.is_none()
                    && remote_sha.is_some_and(|remote| canonical_sha(remote) && remote != expected)
            }
            Some("readback_failed") => result.pushed_ref.is_none() && remote_sha.is_none(),
            _ => false,
        },
        "post-push-remote-binding" => {
            result.pushed_ref.is_none()
                && remote_sha.is_none_or(|remote| canonical_sha(remote) && remote != expected)
        }
        _ => false,
    };
    valid_remote.then(|| serde_json::Value::Object(evidence.clone()))
}

fn valid_post_binding_push_failure_evidence(
    evidence: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    const REQUIRED: [&str; 12] = [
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
        "failure_phase",
    ];
    required_and_optional_keys(
        evidence,
        &REQUIRED,
        &["remote_sha", "process_category", "exit_status"],
    ) && valid_push_common_evidence(evidence)
        && evidence
            .get("post_push_verification_stage")
            .and_then(serde_json::Value::as_str)
            == Some("remote-binding")
        && evidence
            .get("post_push_verification_status")
            .and_then(serde_json::Value::as_str)
            == Some("failed")
        && evidence
            .get("push_command_attempted")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        && evidence
            .get("push_command_status")
            .and_then(serde_json::Value::as_str)
            == Some("succeeded")
        && evidence
            .get("push_command_succeeded")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
}

fn valid_push_common_evidence(evidence: &serde_json::Map<String, serde_json::Value>) -> bool {
    let count = evidence
        .get("deploy_delta_path_count")
        .and_then(serde_json::Value::as_u64);
    let paths = evidence
        .get("deploy_delta_paths")
        .and_then(serde_json::Value::as_array);
    count.zip(paths).is_some_and(|(count, paths)| {
        evidence
            .get("deploy_commit")
            .and_then(serde_json::Value::as_str)
            .is_some_and(canonical_sha)
            && count >= paths.len() as u64
            && evidence
                .get("deploy_content_changed")
                .and_then(serde_json::Value::as_bool)
                == Some(count > 0)
            && (evidence
                .get("deploy_delta_paths_withheld")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
                || count == paths.len() as u64)
            && evidence
                .get("push_result")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|value| matches!(value, "updated" | "up_to_date"))
    })
}

fn required_and_optional_keys(
    evidence: &serde_json::Map<String, serde_json::Value>,
    required: &[&str],
    optional: &[&str],
) -> bool {
    required.iter().all(|key| evidence.contains_key(*key))
        && evidence
            .keys()
            .all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
}

fn project_push_success_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let mut projected = serde_json::Map::new();
    project_push_common(source, &mut projected);
    copy_exact_string(
        source,
        &mut projected,
        "post_push_verification_status",
        &["passed"],
    );
    copy_if(source, &mut projected, "push_command_attempted", |value| {
        value.as_bool() == Some(true)
    });
    copy_exact_string(
        source,
        &mut projected,
        "push_command_status",
        &["succeeded"],
    );
    copy_if(source, &mut projected, "push_command_succeeded", |value| {
        value.as_bool() == Some(true)
    });
    copy_if(source, &mut projected, "remote_sha", |value| {
        value.as_str().is_some_and(canonical_sha)
    });
    serde_json::Value::Object(projected)
}

fn project_push_common(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
) {
    copy_if(source, projected, "deploy_commit", |value| {
        value.as_str().is_some_and(canonical_sha)
    });
    copy_if(
        source,
        projected,
        "deploy_content_changed",
        serde_json::Value::is_boolean,
    );
    copy_if(source, projected, "deploy_delta_path_count", |value| {
        value.as_u64().is_some()
    });
    copy_if(
        source,
        projected,
        "deploy_delta_paths",
        sorted_safe_theme_path_array,
    );
    copy_if(
        source,
        projected,
        "deploy_delta_paths_withheld",
        serde_json::Value::is_boolean,
    );
    copy_exact_string(source, projected, "push_result", &["updated", "up_to_date"]);
}

fn sorted_safe_theme_path_array(value: &serde_json::Value) -> bool {
    let Some(paths) = value.as_array() else {
        return false;
    };
    if !safe_theme_path_array(value) {
        return false;
    }
    paths.windows(2).all(|pair| {
        pair[0]
            .as_str()
            .zip(pair[1].as_str())
            .is_some_and(|(left, right)| left.as_bytes() <= right.as_bytes())
    })
}

fn project_readback_failure_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let phase = source
        .and_then(|source| source.get("failure_phase"))
        .and_then(serde_json::Value::as_str);
    let mut projected = serde_json::Map::new();
    if matches!(phase, Some("final-remote-cas" | "artifact-reachability")) {
        project_readback_common(source, &mut projected, false);
    }
    project_diagnostics(StepId::Readback, source, &mut projected);
    serde_json::Value::Object(projected)
}

fn project_readback_success_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let mut projected = serde_json::Map::new();
    project_readback_common(source, &mut projected, true);
    serde_json::Value::Object(projected)
}

fn project_readback_common(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    projected: &mut serde_json::Map<String, serde_json::Value>,
    include_artifact_commit: bool,
) {
    if include_artifact_commit {
        copy_if(source, projected, "artifact_commit", |value| {
            value.as_str().is_some_and(canonical_sha)
        });
    }
    copy_if(source, projected, "artifact_root_sha256", |value| {
        value.as_str().is_some_and(canonical_hash)
    });
    copy_if(source, projected, "expected_missing_paths", |value| {
        value.is_null() || safe_theme_path_array(value)
    });
    copy_exact_string(
        source,
        projected,
        "final_remote_cas_status",
        &["passed", "failed", "not_applicable"],
    );
    copy_if(source, projected, "final_remote_sha", |value| {
        value
            .as_str()
            .is_some_and(|value| value.is_empty() || canonical_sha(value))
    });
    copy_if(source, projected, "readback_attempts", |value| {
        value.as_u64().is_some_and(|attempts| attempts > 0)
    });
    copy_if(
        source,
        projected,
        "readback_expected_deploy_commit",
        |value| {
            value
                .as_str()
                .is_some_and(|value| value.is_empty() || canonical_sha(value))
        },
    );
    copy_exact_string(
        source,
        projected,
        "readback_expected_source",
        &["governed_deploy_commit", "deploy_artifact"],
    );
    for key in ["readback_poll_interval", "readback_poll_timeout"] {
        copy_if(source, projected, key, |value| {
            value.as_str().is_some_and(|value| {
                !value.is_empty() && value.len() <= 64 && !value.chars().any(char::is_control)
            })
        });
    }
    copy_if(source, projected, "theme_id", |value| {
        value.as_str().is_some_and(|value| {
            !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
        })
    });
    copy_if(
        source,
        projected,
        "theme_name",
        serde_json::Value::is_string,
    );
    copy_if(source, projected, "verified_paths", safe_theme_path_array);
}

fn project_readback_fact(plan: &Plan, value: &serde_json::Value) -> Option<serde_json::Value> {
    let source = value.as_object()?;
    if source.get("status")?.as_str()? != "passed" {
        return None;
    }
    let target = plan.target.as_ref()?;
    for (key, expected) in [
        ("theme_id", target.theme_id.as_str()),
        ("theme_name", target.theme_name.as_str()),
        ("role", target.role.as_str()),
        ("connected_branch", target.connected_branch.as_str()),
        ("preview_url", target.preview_url.as_str()),
        ("editor_url", target.editor_url.as_str()),
    ] {
        if expected.is_empty() || source.get(key)?.as_str()? != expected {
            return None;
        }
    }
    let verified_paths = source.get("verified_paths")?;
    if !safe_theme_path_array(verified_paths)
        || plan.readback_paths.is_empty()
        || !json_paths_equal(verified_paths, &plan.readback_paths)
    {
        return None;
    }
    Some(serde_json::json!({
        "status": "passed",
        "theme_id": target.theme_id,
        "theme_name": target.theme_name,
        "role": target.role,
        "connected_branch": target.connected_branch,
        "preview_url": target.preview_url,
        "editor_url": target.editor_url,
        "verified_paths": plan.readback_paths,
    }))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReadbackProjectionKind {
    Success,
    LateFailure,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ReadbackReportAuthority {
    deploy_commit: Option<String>,
    artifact_commit: Option<String>,
    artifact_root_sha256: String,
    verified_paths: Vec<String>,
}

fn bind_readback_evidence(
    plan: &Plan,
    report: &ExecutionReport,
    artifact: Option<&DeployArtifactReport>,
    lineage: Option<&LineageReport>,
    result: &ExecutionStepResult,
    evidence: Option<&serde_json::Value>,
    kind: ReadbackProjectionKind,
) -> Option<serde_json::Value> {
    let source = evidence?.as_object()?;
    if kind == ReadbackProjectionKind::LateFailure && !valid_late_readback_domain(source) {
        return None;
    }
    let target = plan.target.as_ref()?;
    let authority = readback_report_authority(plan, report, artifact, lineage, result)?;
    if !json_paths_equal(source.get("verified_paths")?, &authority.verified_paths)
        || plan.readback_paths.is_empty()
        || !json_paths_equal(source.get("verified_paths")?, &plan.readback_paths)
        || source.get("theme_id")?.as_str()? != target.theme_id
        || source.get("theme_name")?.as_str()? != target.theme_name
        || source.get("artifact_root_sha256")?.as_str()? != authority.artifact_root_sha256
    {
        return None;
    }
    let expected_poll_interval = match result.readback_poll_interval_nanos {
        Some(value) if value > 0 => value,
        Some(_) => return None,
        None => DEFAULT_READBACK_POLL_INTERVAL_NANOS,
    };
    let expected_poll_timeout = match result.readback_poll_timeout_nanos {
        Some(value) if value > 0 => value,
        Some(_) => return None,
        None => DEFAULT_READBACK_POLL_TIMEOUT_NANOS,
    };
    if source
        .get("readback_poll_interval")
        .and_then(serde_json::Value::as_str)
        != Some(go_duration_string(expected_poll_interval).as_str())
        || source
            .get("readback_poll_timeout")
            .and_then(serde_json::Value::as_str)
            != Some(go_duration_string(expected_poll_timeout).as_str())
    {
        return None;
    }
    if plan.remote_write {
        if source
            .get("readback_expected_source")
            .and_then(serde_json::Value::as_str)
            != Some("governed_deploy_commit")
            || !source
                .get("expected_missing_paths")
                .is_some_and(serde_json::Value::is_array)
        {
            return None;
        }
    } else if source
        .get("readback_expected_source")
        .and_then(serde_json::Value::as_str)
        != Some("deploy_artifact")
        || !source
            .get("expected_missing_paths")
            .is_some_and(serde_json::Value::is_null)
    {
        return None;
    }

    let mut bound = source.clone();
    bound.insert(
        "artifact_root_sha256".to_owned(),
        serde_json::json!(authority.artifact_root_sha256),
    );
    bound.insert("theme_id".to_owned(), serde_json::json!(target.theme_id));
    bound.insert(
        "theme_name".to_owned(),
        serde_json::json!(target.theme_name),
    );
    bound.insert(
        "verified_paths".to_owned(),
        serde_json::json!(authority.verified_paths),
    );

    if plan.remote_write {
        let deploy_commit = authority.deploy_commit.as_deref()?;
        let artifact_commit = authority.artifact_commit.as_deref()?;
        if source.get("readback_expected_deploy_commit")?.as_str()? != deploy_commit {
            return None;
        }
        bound.insert(
            "readback_expected_deploy_commit".to_owned(),
            serde_json::json!(deploy_commit),
        );

        match kind {
            ReadbackProjectionKind::Success => {
                if source.get("final_remote_sha")?.as_str()? != deploy_commit
                    || source.get("artifact_commit")?.as_str()? != artifact_commit
                {
                    return None;
                }
                bound.insert(
                    "artifact_commit".to_owned(),
                    serde_json::json!(artifact_commit),
                );
                bound.insert(
                    "final_remote_sha".to_owned(),
                    serde_json::json!(deploy_commit),
                );
            }
            ReadbackProjectionKind::LateFailure => {
                let phase = source.get("failure_phase")?.as_str()?;
                let cas_status = source.get("final_remote_cas_status")?.as_str()?;
                let final_remote_sha = source.get("final_remote_sha")?.as_str()?;
                if (phase == "artifact-reachability"
                    && (cas_status != "passed" || final_remote_sha != deploy_commit))
                    || (phase == "final-remote-cas"
                        && (cas_status != "failed" || final_remote_sha == deploy_commit))
                    || !matches!(phase, "artifact-reachability" | "final-remote-cas")
                {
                    return None;
                }
            }
        }
    } else if source.get("artifact_commit").is_some()
        || !source
            .get("readback_expected_deploy_commit")?
            .as_str()?
            .is_empty()
        || !source.get("final_remote_sha")?.as_str()?.is_empty()
    {
        return None;
    }

    Some(serde_json::Value::Object(bound))
}

fn readback_failure_requires_passed_fact(evidence: Option<&serde_json::Value>) -> bool {
    matches!(
        evidence
            .and_then(|evidence| evidence.get("failure_phase"))
            .and_then(serde_json::Value::as_str),
        Some("final-remote-cas" | "artifact-reachability")
    )
}

fn valid_late_readback_domain(source: &serde_json::Map<String, serde_json::Value>) -> bool {
    let required = [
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
        "failure_phase",
    ];
    required_and_optional_keys(source, &required, &["process_category", "exit_status"])
}

fn readback_report_authority(
    plan: &Plan,
    report: &ExecutionReport,
    artifact: Option<&DeployArtifactReport>,
    lineage: Option<&LineageReport>,
    result: &ExecutionStepResult,
) -> Option<ReadbackReportAuthority> {
    let artifact = artifact?;
    if !full_sha256(&artifact.artifact_root_sha256)
        || plan.readback_paths.is_empty()
        || !plan
            .readback_paths
            .iter()
            .all(|path| project_safe_theme_path(path.as_bytes()).as_deref() == Some(path.as_str()))
    {
        return None;
    }
    if let Some(paths) = lineage.and_then(|lineage| lineage.readback_paths.as_deref())
        && paths != plan.readback_paths
    {
        return None;
    }
    if !result.readback_paths.is_empty() && result.readback_paths != plan.readback_paths {
        return None;
    }

    if !plan.remote_write {
        if report.deploy_commit.is_some()
            || result.deploy_commit.is_some()
            || result.artifact_commit.is_some()
            || lineage.is_some()
        {
            return None;
        }
        return Some(ReadbackReportAuthority {
            deploy_commit: None,
            artifact_commit: None,
            artifact_root_sha256: artifact.artifact_root_sha256.clone(),
            verified_paths: plan.readback_paths.clone(),
        });
    }

    let mut deploy_commit: Option<&str> = None;
    for candidate in [
        report.deploy_commit.as_deref(),
        lineage.and_then(|lineage| lineage.deploy_commit.as_deref()),
        result.deploy_commit.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !canonical_sha(candidate) || deploy_commit.is_some_and(|current| current != candidate) {
            return None;
        }
        deploy_commit = Some(candidate);
    }

    let mut artifact_commit: Option<&str> = None;
    for candidate in [
        lineage.and_then(|lineage| lineage.artifact_commit.as_deref()),
        result.artifact_commit.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !canonical_sha(candidate) || artifact_commit.is_some_and(|current| current != candidate)
        {
            return None;
        }
        artifact_commit = Some(candidate);
    }

    if let Some(lineage) = lineage {
        if lineage.artifact_root_sha256 != artifact.artifact_root_sha256 {
            return None;
        }
        if let Some(result_lineage_commit) = result.lineage_commit.as_deref()
            && lineage.lineage_commit.as_deref() != Some(result_lineage_commit)
        {
            return None;
        }
        if let Some(result_outcome) = result.lineage_outcome
            && lineage.outcome != Some(result_outcome)
        {
            return None;
        }
    } else if !result.lineage_commit.as_deref().is_some_and(canonical_sha)
        || result.lineage_outcome.is_none()
        || result.readback_paths != plan.readback_paths
    {
        return None;
    }

    Some(ReadbackReportAuthority {
        deploy_commit: Some(deploy_commit?.to_owned()),
        artifact_commit: Some(artifact_commit?.to_owned()),
        artifact_root_sha256: artifact.artifact_root_sha256.clone(),
        verified_paths: plan.readback_paths.clone(),
    })
}

fn json_paths_equal(value: &serde_json::Value, expected: &[String]) -> bool {
    value.as_array().is_some_and(|paths| {
        paths.len() == expected.len()
            && paths
                .iter()
                .zip(expected)
                .all(|(actual, expected)| actual.as_str() == Some(expected.as_str()))
    })
}

fn readback_fact_matches_evidence(
    readback: Option<&serde_json::Value>,
    evidence: Option<&serde_json::Value>,
) -> bool {
    let (Some(readback), Some(evidence)) = (readback, evidence) else {
        return false;
    };
    for key in ["theme_id", "theme_name", "verified_paths"] {
        if readback.get(key) != evidence.get(key) {
            return false;
        }
    }
    true
}

fn project_lineage_success_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let mut projected = serde_json::Map::new();
    for key in [
        "artifact_commit",
        "deploy_commit",
        "lineage_commit",
        "parent_commit",
        "readback_base",
        "source_commit",
    ] {
        copy_if(source, &mut projected, key, |value| {
            value.as_str().is_some_and(canonical_sha)
        });
    }
    copy_if(source, &mut projected, "artifact_root_sha256", |value| {
        value.as_str().is_some_and(canonical_hash)
    });
    copy_exact_string(source, &mut projected, "outcome", &["merged", "reused"]);
    copy_if(
        source,
        &mut projected,
        "readback_paths",
        safe_theme_path_array,
    );
    copy_if(source, &mut projected, "readback_paths_withheld", |value| {
        value.as_bool() == Some(false)
    });
    serde_json::Value::Object(projected)
}

fn project_theme_check_failure_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let phase = source
        .and_then(|source| source.get("failure_phase"))
        .and_then(serde_json::Value::as_str);
    let mut projected = if phase == Some("ratchet") {
        project_theme_check_evidence_map(source, true)
    } else {
        serde_json::Map::new()
    };
    project_diagnostics(StepId::ThemeCheck, source, &mut projected);
    serde_json::Value::Object(projected)
}

fn project_theme_check_success_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let ratchet = source
        .and_then(|source| source.get("policy"))
        .and_then(serde_json::Value::as_str)
        == Some("frozen-deploy-changed-file-ratchet-v1");
    serde_json::Value::Object(project_theme_check_evidence_map(source, ratchet))
}

fn theme_check_failure_requires_authority(evidence: Option<&serde_json::Value>) -> bool {
    evidence
        .and_then(serde_json::Value::as_object)
        .and_then(|evidence| evidence.get("failure_phase"))
        .and_then(serde_json::Value::as_str)
        == Some("ratchet")
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ThemeCheckProjectionKind {
    Success,
    RatchetFailure,
}

fn bind_theme_check_evidence(
    plan: &Plan,
    report: &ExecutionReport,
    artifact: Option<&DeployArtifactReport>,
    lineage: Option<&LineageReport>,
    evidence: Option<&serde_json::Value>,
    kind: ThemeCheckProjectionKind,
) -> Option<serde_json::Value> {
    let artifact = artifact?;
    let evidence = evidence?.as_object()?;
    if kind == ThemeCheckProjectionKind::RatchetFailure {
        let mut domain = evidence.clone();
        for key in ["failure_phase", "process_category", "exit_status"] {
            domain.remove(key);
        }
        if !valid_projected_success_evidence(
            StepId::ThemeCheck,
            &serde_json::Value::Object(domain),
            plan.remote_write,
        ) {
            return None;
        }
    }
    if evidence
        .get("candidate_root_sha256")
        .and_then(serde_json::Value::as_str)
        != Some(artifact.artifact_root_sha256.as_str())
    {
        return None;
    }

    let (candidate_source, candidate_commit) = match plan.theme_check_mode {
        ThemeCheckMode::Pre | ThemeCheckMode::Post => {
            let lineage = lineage?;
            let deploy_commit = report
                .deploy_commit
                .as_deref()
                .filter(|value| canonical_sha(value))?;
            if lineage.deploy_commit.as_deref() != Some(deploy_commit)
                || lineage.artifact_root_sha256 != artifact.artifact_root_sha256
            {
                return None;
            }
            ("governed_deploy_commit", deploy_commit)
        }
        ThemeCheckMode::None => return None,
    };
    if evidence
        .get("candidate_source")
        .and_then(serde_json::Value::as_str)
        != Some(candidate_source)
        || evidence
            .get("candidate_commit")
            .and_then(serde_json::Value::as_str)
            != Some(candidate_commit)
    {
        return None;
    }

    let (config_source, config_source_commit) = theme_check_config_authority(plan)?;
    if evidence
        .get("config_source")
        .and_then(serde_json::Value::as_str)
        != Some(config_source)
        || evidence
            .get("config_source_commit")
            .and_then(serde_json::Value::as_str)
            != Some(config_source_commit.as_str())
    {
        return None;
    }

    if evidence.get("policy").and_then(serde_json::Value::as_str)
        == Some("frozen-deploy-changed-file-ratchet-v1")
    {
        if evidence
            .get("baseline_commit")
            .and_then(serde_json::Value::as_str)
            != Some(plan.deploy_ref.as_str())
        {
            return None;
        }
        let has_blockers = source_slice_nonempty(evidence.get("blocking_errors")?)?;
        let has_mismatches = source_slice_nonempty(evidence.get("unchanged_mismatch_files")?)?;
        let decision_failed = has_blockers || has_mismatches;
        if (kind == ThemeCheckProjectionKind::Success && decision_failed)
            || (kind == ThemeCheckProjectionKind::RatchetFailure && !decision_failed)
        {
            return None;
        }
    } else if kind == ThemeCheckProjectionKind::RatchetFailure {
        return None;
    }
    Some(serde_json::Value::Object(evidence.clone()))
}

fn source_slice_nonempty(value: &serde_json::Value) -> Option<bool> {
    if value.is_null() {
        Some(false)
    } else {
        value.as_array().map(|values| !values.is_empty())
    }
}

fn theme_check_config_authority(plan: &Plan) -> Option<(&'static str, String)> {
    let config_path =
        absolute_clean_path(Path::new(&plan.theme_check_config_path), &plan.project_root).ok()?;
    let default_path =
        absolute_clean_path(Path::new(DEFAULT_THEME_CHECK_CONFIG), &plan.project_root).ok()?;
    if !plan.remote_write {
        return Some(("source-commit", String::new()));
    }
    if config_path != default_path {
        return Some(("explicit-tooling-path", String::new()));
    }
    let source_commit = plan
        .source_branch_gate
        .as_ref()
        .and_then(|gate| gate.head.as_deref())
        .filter(|value| canonical_sha(value))?;
    Some(("source-commit", source_commit.to_owned()))
}

fn project_theme_check_evidence_map(
    source: Option<&serde_json::Map<String, serde_json::Value>>,
    ratchet: bool,
) -> serde_json::Map<String, serde_json::Value> {
    let mut projected = serde_json::Map::new();
    copy_exact_string(
        source,
        &mut projected,
        "policy",
        if ratchet {
            &["frozen-deploy-changed-file-ratchet-v1"]
        } else {
            &["absolute-zero-errors"]
        },
    );
    copy_if(
        source,
        &mut projected,
        "candidate_inspected_files",
        |value| value.as_i64().is_some_and(|count| count > 0),
    );
    copy_if(source, &mut projected, "candidate_root_sha256", |value| {
        value.as_str().is_some_and(canonical_hash)
    });
    copy_exact_string(
        source,
        &mut projected,
        "candidate_source",
        &["deploy_artifact", "governed_deploy_commit"],
    );
    copy_if(source, &mut projected, "candidate_commit", |value| {
        value
            .as_str()
            .is_some_and(|value| value.is_empty() || canonical_sha(value))
    });
    copy_if(source, &mut projected, "config_sha256", |value| {
        value.as_str().is_some_and(canonical_hash)
    });
    copy_exact_string(
        source,
        &mut projected,
        "config_source",
        &["source-commit", "explicit-tooling-path"],
    );
    copy_if(source, &mut projected, "config_source_commit", |value| {
        value
            .as_str()
            .is_some_and(|value| value.is_empty() || canonical_sha(value))
    });
    if let Some(identity) = source
        .and_then(|source| source.get("shopify_cli_identity"))
        .and_then(serde_json::Value::as_object)
    {
        let mut projected_identity = serde_json::Map::new();
        copy_if(
            Some(identity),
            &mut projected_identity,
            "executable_path",
            |value| value.as_str().is_some_and(|value| !value.is_empty()),
        );
        copy_if(
            Some(identity),
            &mut projected_identity,
            "executable_sha256",
            |value| value.as_str().is_some_and(canonical_hash),
        );
        copy_exact_string(
            Some(identity),
            &mut projected_identity,
            "version_identity",
            &["matched"],
        );
        if projected_identity.len() == 3 {
            projected.insert(
                "shopify_cli_identity".to_owned(),
                serde_json::Value::Object(projected_identity),
            );
        }
    }
    copy_exact_string(source, &mut projected, "candidate_text_status", &["parsed"]);
    copy_exact_string(source, &mut projected, "candidate_json_status", &["parsed"]);
    if ratchet {
        copy_if(source, &mut projected, "baseline_commit", |value| {
            value.as_str().is_some_and(canonical_sha)
        });
        copy_if(
            source,
            &mut projected,
            "baseline_inspected_files",
            |value| value.as_i64().is_some_and(|count| count > 0),
        );
        copy_if(source, &mut projected, "baseline_root_sha256", |value| {
            value.as_str().is_some_and(canonical_hash)
        });
        for key in [
            "candidate_errors",
            "baseline_errors",
            "candidate_warnings",
            "baseline_warnings",
            "candidate_infos",
            "baseline_infos",
        ] {
            copy_if(source, &mut projected, key, |value| {
                value.as_i64().is_some_and(|count| count >= 0)
            });
        }
        copy_if(source, &mut projected, "warning_delta", |value| {
            value.as_i64().is_some()
        });
        for key in ["changed_files", "removed_files", "unchanged_mismatch_files"] {
            copy_if(source, &mut projected, key, safe_theme_path_array_or_null);
        }
        if let Some(blockers) = source
            .and_then(|source| source.get("blocking_errors"))
            .and_then(project_theme_check_blockers)
        {
            projected.insert("blocking_errors".to_owned(), blockers);
        }
        copy_exact_string(source, &mut projected, "baseline_text_status", &["parsed"]);
        copy_exact_string(source, &mut projected, "baseline_json_status", &["parsed"]);
    }
    projected
}

fn project_theme_check_blockers(value: &serde_json::Value) -> Option<serde_json::Value> {
    if value.is_null() {
        return Some(serde_json::Value::Null);
    }
    let blockers = value.as_array()?;
    let mut projected = Vec::with_capacity(blockers.len());
    for blocker in blockers {
        let blocker = blocker.as_object()?;
        let path = blocker.get("path")?.as_str()?;
        if project_safe_theme_path(path.as_bytes()).as_deref() != Some(path) {
            return None;
        }
        if blocker.get("severity")?.as_str()? != "error" {
            return None;
        }
        let mut safe = serde_json::Map::new();
        safe.insert("path".to_owned(), serde_json::json!(path));
        safe.insert("severity".to_owned(), serde_json::json!("error"));
        for key in ["start_row", "start_column", "end_row", "end_column"] {
            let value = blocker.get(key)?.as_i64()?;
            if value < 0 {
                return None;
            }
            safe.insert(key.to_owned(), serde_json::json!(value));
        }
        projected.push(serde_json::Value::Object(safe));
    }
    Some(serde_json::Value::Array(projected))
}

fn failed_readback_cannot_claim(
    evidence: Option<&serde_json::Value>,
    prior: &[String],
) -> Vec<String> {
    let final_cas_failed = evidence
        .and_then(|evidence| evidence.get("final_remote_cas_status"))
        .and_then(serde_json::Value::as_str)
        == Some("failed");
    if final_cas_failed {
        select_cannot_claim_base(prior, &[], &FINAL_CAS_INCOMPLETE_BASE)
    } else {
        select_cannot_claim_base(prior, &[], &PUSHED_READBACK_INCOMPLETE_BASE)
    }
}

fn push_verification_incomplete_cannot_claim(prior: &[String]) -> Vec<String> {
    select_cannot_claim_base(
        prior,
        &[PUSH_VERIFICATION_LIMITATION],
        &PUSHED_READBACK_INCOMPLETE_BASE,
    )
}

fn post_theme_check_failure_cannot_claim(prior: &[String], content_changed: bool) -> Vec<String> {
    let prefixes: &[&str] = if content_changed {
        &[]
    } else {
        &[NO_CONTENT_LIMITATION]
    };
    select_cannot_claim_base(prior, prefixes, &POST_THEME_CHECK_FAILURE_BASE)
}

fn passed_cannot_claim(report: &ExecutionReport) -> Vec<String> {
    let mut prefixes = Vec::with_capacity(2);
    if report.plan.theme_check_mode == ThemeCheckMode::None {
        prefixes.push(THEME_CHECK_NONE_LIMITATION);
    }
    if !report_deploy_content_changed(report) {
        prefixes.push(NO_CONTENT_LIMITATION);
    }
    select_cannot_claim_base(&report.cannot_claim, &prefixes, &PASSED_BASE)
}

fn select_cannot_claim_base(prior: &[String], prefixes: &[&str], base: &[&str]) -> Vec<String> {
    let mut selected = Vec::with_capacity(prefixes.len() + base.len() + prior.len());
    for limitation in prefixes.iter().chain(base.iter()) {
        append_limitation_once(&mut selected, limitation);
    }
    for limitation in prior {
        if is_conditional_limitation(limitation) {
            append_limitation_once(&mut selected, limitation);
        }
    }
    selected
}

fn append_closed_step_limitations(step: StepId, claims: &mut Vec<String>, candidates: &[String]) {
    for limitation in candidates {
        if step_can_observe_limitation(step, limitation) {
            append_limitation_once(claims, limitation);
        }
    }
}

fn step_can_observe_limitation(step: StepId, limitation: &str) -> bool {
    match step {
        StepId::ThemeCheck => matches!(
            limitation,
            THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM
                | THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM
                | THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM
                | THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM
        ),
        StepId::Readback => matches!(
            limitation,
            GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM | TEMP_CLEANUP_CANNOT_CLAIM
        ),
        StepId::ArtifactLineageMerge => matches!(
            limitation,
            LINEAGE_TEMP_CLEANUP_LIMITATION | LINEAGE_ROLLBACK_LIMITATION
        ),
        StepId::DeployBranchSync | StepId::Artifact | StepId::Push => false,
    }
}

fn is_conditional_limitation(limitation: &str) -> bool {
    CONDITIONAL_LIMITATIONS.contains(&limitation)
}

fn append_limitation_once(claims: &mut Vec<String>, limitation: &str) {
    if !claims.iter().any(|claim| claim == limitation) {
        claims.push(limitation.to_owned());
    }
}

fn push_command_attempted(evidence: Option<&serde_json::Value>) -> bool {
    let attempted = evidence
        .and_then(|evidence| evidence.get("push_command_attempted"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let succeeded = evidence
        .and_then(|evidence| evidence.get("push_command_succeeded"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    attempted || succeeded
}

fn report_deploy_content_changed(report: &ExecutionReport) -> bool {
    report
        .steps
        .iter()
        .find(|step| step.id == StepId::Push)
        .and_then(|step| step.evidence.as_ref())
        .and_then(|evidence| evidence.get("deploy_content_changed"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn project_artifact_evidence(evidence: Option<&serde_json::Value>) -> serde_json::Value {
    let source = evidence.and_then(serde_json::Value::as_object);
    let mut projected = serde_json::Map::new();
    copy_if(
        source,
        &mut projected,
        "artifact_published",
        serde_json::Value::is_boolean,
    );
    copy_if(source, &mut projected, "artifact_root_sha256", |value| {
        value.as_str().is_some_and(canonical_hash)
    });
    copy_if(
        source,
        &mut projected,
        "deliverable",
        serde_json::Value::is_boolean,
    );
    copy_if(source, &mut projected, "evaluation_ref", |value| {
        value
            .as_str()
            .is_some_and(|value| !value.is_empty() && !value.chars().any(char::is_control))
    });
    copy_if(source, &mut projected, "evaluation_sha256", |value| {
        value.as_str().is_some_and(canonical_hash)
    });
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
    if !valid_projected_success_evidence(StepId::Artifact, &evidence, false)
        || !valid_artifact_failure_evidence_authority(&report.plan, &evidence)
    {
        let projection_error = ExecutionError::with_exit_code(
            "artifact returned an incomplete or invalid safe evidence projection",
            error.observed_exit_code(),
        );
        return step_validation_failure(
            report,
            index,
            adapter,
            source_before,
            StepId::Artifact,
            "structured-result",
            projection_error,
            ExecutionStatus::Failed,
            None,
        );
    }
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

fn valid_artifact_failure_evidence_authority(plan: &Plan, evidence: &serde_json::Value) -> bool {
    let Some(evidence) = evidence.as_object() else {
        return false;
    };
    let Some(reference) = evidence
        .get("evaluation_ref")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Some(evaluation_sha) = evidence
        .get("evaluation_sha256")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let segments = reference.split('/').collect::<Vec<_>>();
    segments.len() == 6
        && segments[0] == ".runtime"
        && segments[1] == "deploy-plan"
        && segments[2] == plan.store
        && segments[3] == plan.run_id
        && safe_runtime_segment(segments[3])
        && segments[4] == "evaluations"
        && segments[5] == format!("{evaluation_sha}.json")
        && canonical_hash(evaluation_sha)
}

fn safe_runtime_segment(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && trim_space(value) == value
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn step_precheck_failure<Adapter: ExecutionAdapter>(
    report: ExecutionReport,
    index: usize,
    adapter: &mut Adapter,
    source_before: &str,
    step: StepId,
    phase: &'static str,
    error: ExecutionError,
) -> ExecutionOutcome {
    step_validation_failure(
        report,
        index,
        adapter,
        source_before,
        step,
        phase,
        error,
        ExecutionStatus::Failed,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn step_post_result_failure<Adapter: ExecutionAdapter>(
    report: ExecutionReport,
    index: usize,
    adapter: &mut Adapter,
    source_before: &str,
    step: StepId,
    phase: &'static str,
    error: ExecutionError,
    status: ExecutionStatus,
    deployment_status: DeploymentStatus,
) -> ExecutionOutcome {
    step_validation_failure(
        report,
        index,
        adapter,
        source_before,
        step,
        phase,
        error,
        status,
        Some(deployment_status),
    )
}

#[allow(clippy::too_many_arguments)]
fn step_validation_failure<Adapter: ExecutionAdapter>(
    mut report: ExecutionReport,
    index: usize,
    adapter: &mut Adapter,
    source_before: &str,
    step: StepId,
    phase: &'static str,
    error: ExecutionError,
    status: ExecutionStatus,
    deployment_status: Option<DeploymentStatus>,
) -> ExecutionOutcome {
    let summary = format!("step {step} failed during {phase}");
    let mut evidence = serde_json::Map::new();
    if let Some(exit_status) = error.discovered_exit_code.filter(|status| *status > 0) {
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
    report.status = status;
    report.stop_reason = Some(format!("{step} failed during {phase}: {error}"));
    if let Some(deployment_status) = deployment_status {
        report.deployment_status = deployment_status;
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

fn step_projection_failure<Adapter: ExecutionAdapter>(
    report: ExecutionReport,
    index: usize,
    adapter: &mut Adapter,
    source_before: &str,
    step: StepId,
    phase: &'static str,
) -> ExecutionOutcome {
    step_projection_failure_with_exit_code(report, index, adapter, source_before, step, phase, None)
}

fn step_projection_failure_with_exit_code<Adapter: ExecutionAdapter>(
    mut report: ExecutionReport,
    index: usize,
    adapter: &mut Adapter,
    source_before: &str,
    step: StepId,
    phase: &'static str,
    observed_exit_code: Option<i32>,
) -> ExecutionOutcome {
    let error = ExecutionError::with_exit_code(
        format!("{step} returned an incomplete or invalid safe evidence projection"),
        observed_exit_code,
    );
    let evidence = serde_json::json!({
        "failure_phase": phase,
        "process_category": "validation",
    });
    report.status = if report.steps[index].remote_write
        || report.pushed_ref.is_some()
        || step == StepId::Readback
    {
        ExecutionStatus::Incomplete
    } else {
        ExecutionStatus::Failed
    };
    report.stop_reason = Some(format!("{step} failed during {phase}: {error}"));
    if report.deployment_status == DeploymentStatus::NotStarted && step != StepId::ThemeCheck {
        report.deployment_status = DeploymentStatus::Failed;
    }
    if step == StepId::Readback {
        report.cannot_claim =
            select_cannot_claim_base(&report.cannot_claim, &[], &PUSHED_READBACK_INCOMPLETE_BASE);
    }
    if step == StepId::ThemeCheck {
        report.theme_check_status = ThemeCheckStatus::Failed;
        if report.plan.theme_check_mode == ThemeCheckMode::Post
            && report.deployment_status == DeploymentStatus::ReadbackVerified
        {
            report.cannot_claim = post_theme_check_failure_cannot_claim(
                &report.cannot_claim,
                report_deploy_content_changed(&report),
            );
        }
    }
    report.steps[index].status = Some(StepStatus::Failed);
    report.steps[index].summary = format!("step {step} failed during {phase}");
    report.steps[index].evidence = Some(evidence);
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
        && match report.plan.theme_check_mode {
            ThemeCheckMode::None => report.theme_check_status == ThemeCheckStatus::NotRequested,
            ThemeCheckMode::Pre | ThemeCheckMode::Post => {
                report.theme_check_status == ThemeCheckStatus::Passed
            }
        }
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
    use crate::deploy::theme_check::ThemeCheckError;

    #[test]
    fn theme_check_authority_failure_has_closed_input_freeze_diagnostics() {
        let (result, error) = unavailable_theme_check_authority(
            "Theme Check requires a validated governed lineage result",
        );

        assert_eq!(
            result.evidence,
            Some(serde_json::json!({
                "failure_phase": "input-freeze",
                "process_category": "validation",
            }))
        );
        assert_eq!(
            result.summary,
            "step theme-check failed during input-freeze"
        );
        assert!(result.cannot_claim.is_empty());
        assert!(error.is_some());
    }

    #[test]
    fn theme_check_error_categories_map_to_the_closed_report_phases() {
        let cases = [
            ("snapshot-hash", "snapshot-materialization"),
            ("candidate-snapshot", "snapshot-materialization"),
            ("identity-version", "cli-identity"),
            ("text-process", "text-process"),
            ("text-limit", "text-process"),
            ("process-command", "text-process"),
            ("json-process", "json-process"),
            ("text-summary-marker", "text-parse"),
            ("json-decode", "json-parse"),
            ("consistency-count", "consistency"),
            ("ratchet", "ratchet"),
            ("config-read", "input-freeze"),
        ];

        for (category, expected) in cases {
            assert_eq!(theme_check_report_phase(category), expected, "{category}");
        }
    }

    #[test]
    fn theme_check_workflow_error_is_projected_at_the_system_adapter_boundary() {
        let (result, error) = project_theme_check_workflow_outcome(ThemeCheckWorkflowOutcome {
            summary: "untrusted workflow summary".to_owned(),
            evidence: None,
            cannot_claim: Vec::new(),
            error: Some(ThemeCheckError::new(
                "text-summary-marker",
                "synthetic safe parser failure",
            )),
        });

        assert_eq!(
            result.evidence,
            Some(serde_json::json!({
                "failure_phase": "text-parse",
                "process_category": "validation",
            }))
        );
        assert!(result.cannot_claim.is_empty());
        assert_eq!(
            error.expect("projected workflow error").to_string(),
            "synthetic safe parser failure"
        );
    }

    #[test]
    fn after_identity_failure_keeps_the_source_generic_error_and_empty_evidence() {
        let (result, error) = project_theme_check_workflow_outcome(ThemeCheckWorkflowOutcome {
            summary: "untrusted workflow summary".to_owned(),
            evidence: None,
            cannot_claim: Vec::new(),
            error: Some(ThemeCheckError::new(
                "identity-after",
                "Shopify CLI identity changed during Theme Check",
            )),
        });

        assert!(result.evidence.is_none());
        let error = error.expect("source-generic identity failure");
        assert_eq!(error.exit_code(), 1);
        assert_eq!(
            error.to_string(),
            "Shopify CLI identity changed during Theme Check"
        );
    }

    #[test]
    fn ratchet_success_projection_preserves_source_null_slices() {
        let hash = "a".repeat(64);
        let commit = "b".repeat(40);
        let evidence = serde_json::json!({
            "policy": "frozen-deploy-changed-file-ratchet-v1",
            "candidate_inspected_files": 1,
            "candidate_root_sha256": hash,
            "candidate_source": "governed_deploy_commit",
            "candidate_commit": commit,
            "config_sha256": "c".repeat(64),
            "config_source": "source-commit",
            "config_source_commit": "d".repeat(40),
            "shopify_cli_identity": {
                "executable_path": "/synthetic/bin/shopify",
                "executable_sha256": "e".repeat(64),
                "version_identity": "matched"
            },
            "candidate_text_status": "parsed",
            "candidate_json_status": "parsed",
            "baseline_commit": "f".repeat(40),
            "baseline_inspected_files": 1,
            "baseline_root_sha256": "1".repeat(64),
            "candidate_errors": 1,
            "baseline_errors": 1,
            "candidate_warnings": 0,
            "baseline_warnings": 0,
            "candidate_infos": 0,
            "baseline_infos": 0,
            "warning_delta": 0,
            "changed_files": null,
            "removed_files": null,
            "unchanged_mismatch_files": null,
            "blocking_errors": null,
            "baseline_text_status": "parsed",
            "baseline_json_status": "parsed"
        });

        let projected = project_theme_check_success_evidence(Some(&evidence));

        for field in [
            "changed_files",
            "removed_files",
            "unchanged_mismatch_files",
            "blocking_errors",
        ] {
            assert!(
                projected
                    .as_object()
                    .is_some_and(|object| object.contains_key(field)),
                "{field} must remain present"
            );
            assert!(projected[field].is_null(), "{field} must remain null");
        }
        assert!(valid_projected_success_evidence(
            StepId::ThemeCheck,
            &projected,
            true
        ));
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

    #[test]
    fn readback_failure_reducer_retains_typed_lineage_residue_once_in_first_occurrence_order() {
        let prior = vec![
            LINEAGE_TEMP_CLEANUP_LIMITATION.to_owned(),
            LINEAGE_ROLLBACK_LIMITATION.to_owned(),
            LINEAGE_TEMP_CLEANUP_LIMITATION.to_owned(),
        ];

        let claims = failed_readback_cannot_claim(None, &prior);

        assert_eq!(
            &claims[claims.len() - 2..],
            [LINEAGE_TEMP_CLEANUP_LIMITATION, LINEAGE_ROLLBACK_LIMITATION]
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
