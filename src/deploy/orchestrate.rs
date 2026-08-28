//! High-level deploy orchestration entrypoint.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;

use serde::Serialize;
use signal_hook::consts::signal::{SIGINT, SIGTERM};
use signal_hook::iterator::{Handle as SignalHandle, Signals};

use crate::project::resolve_project_store;

use super::connected::SystemConnectedGitRunner;
use super::encoding::{RuntimeTrace, encode_struct, encode_with_runtime};
use super::execution::{
    ExecutionProcessContext, ExecutionReport, ExecutionStatus, SystemExecutionAdapter,
    SystemExecutionProcessRunner, execute_with_adapter,
};
use super::options::{
    SourceClass, derive_scoped_feature_slug_with_git, parse_deploy_arguments, resolve_source_scope,
    validate_pre_registry,
};
use super::plan::{Plan, PlanOptions, ThemeCheckMode, build_plan, format_command};
use super::preflight::{
    ExecutionPreflightOptions, ExecutionPreflightPhase, prepare_execution_with_runners,
};
use super::runtime::{
    ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, Run, RunStatus, Sensitivity,
};
use super::source::{BeginRunOptions, begin_runtime, with_runtime_path_limitation};
use super::source_gate::{SourceBranchGateInspection, inspect_source_branch_gate_with_git};
use super::target::{RequestOptions, Resolution, SystemThemeListRunner, new_requested_target};

const REPORT_NAME: &str = "deploy.json";
const CAPABILITY: &str = "deploy";

trait ExecutionSignalRegistrar {
    type Guard;

    fn register(&mut self) -> Result<(ExecutionProcessContext, Self::Guard), DeployError>;
}

#[derive(Clone, Copy, Debug, Default)]
struct SystemExecutionSignalRegistrar;

struct SystemExecutionSignalGuard {
    handle: SignalHandle,
    listener: Option<std::thread::JoinHandle<()>>,
}

impl Drop for SystemExecutionSignalGuard {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

impl ExecutionSignalRegistrar for SystemExecutionSignalRegistrar {
    type Guard = SystemExecutionSignalGuard;

    fn register(&mut self) -> Result<(ExecutionProcessContext, Self::Guard), DeployError> {
        let mut signals = Signals::new([SIGINT, SIGTERM]).map_err(|_| {
            DeployError::new(
                "deploy-signal-registration-failed: unable to register SIGINT/SIGTERM cancellation; retry the deploy",
            )
        })?;
        let handle = signals.handle();
        let context = ExecutionProcessContext::background();
        let listener_context = context.clone();
        let listener = match std::thread::Builder::new()
            .name("deploy-signal-listener".to_owned())
            .spawn(move || {
                for _signal in signals.forever() {
                    listener_context.cancel();
                }
            }) {
            Ok(listener) => listener,
            Err(_) => {
                handle.close();
                return Err(DeployError::new(
                    "deploy-signal-registration-failed: unable to start the SIGINT/SIGTERM cancellation listener; retry the deploy",
                ));
            }
        };
        Ok((
            context,
            SystemExecutionSignalGuard {
                handle,
                listener: Some(listener),
            },
        ))
    }
}

fn with_registered_execution_context<Registrar, Execute, Output>(
    registrar: &mut Registrar,
    execute: Execute,
) -> Result<(Output, Registrar::Guard), DeployError>
where
    Registrar: ExecutionSignalRegistrar,
    Execute: FnOnce(ExecutionProcessContext) -> Output,
{
    let (context, guard) = registrar.register()?;
    Ok((execute(context), guard))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeployError {
    context: String,
    discovered_exit_code: Option<i32>,
}

impl DeployError {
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

    pub(crate) fn join(self, next: impl fmt::Display) -> Self {
        Self {
            context: format!("{}\n{}", self.context, next),
            discovered_exit_code: self.discovered_exit_code,
        }
    }

    fn join_error(self, next: Self) -> Self {
        Self {
            context: format!("{}\n{}", self.context, next.context),
            discovered_exit_code: self.discovered_exit_code.or(next.discovered_exit_code),
        }
    }

    pub const fn exit_code(&self) -> i32 {
        match self.discovered_exit_code {
            Some(code) if code > 0 => code,
            Some(_) | None => 1,
        }
    }

    pub(crate) const fn discovered_exit_code(&self) -> Option<i32> {
        self.discovered_exit_code
    }
}

impl fmt::Display for DeployError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for DeployError {}

#[derive(Debug)]
pub struct DeployOutput {
    pub plan: Plan,
    pub execution_report: Option<ExecutionReport>,
    pub trace: RuntimeTrace,
    pub machine_json: String,
    pub json_requested: bool,
    pub result_error: Option<DeployError>,
}

struct EarlyFailure<'a> {
    phase: EarlyFailurePhase,
    store: &'a str,
    source_class: &'a str,
    deploy_branch: &'a str,
    source_inspection: Option<&'a SourceBranchGateInspection>,
    target_resolution: Option<&'a Resolution>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EarlyFailurePhase {
    SourceBranchGate,
    TargetRequestValidation,
    TargetIdentityValidation,
    TargetConnectedBranchValidation,
    TargetResolution,
    LiveSourceGate,
    LiveTargetIdentityGate,
    LiveConfirmationGate,
    LiveThemeCheckGate,
    ConnectedRepositoryIdentity,
    DeployLineageParentResolution,
    PlanValidation,
}

impl EarlyFailurePhase {
    #[cfg(test)]
    const ALL: [Self; 12] = [
        Self::SourceBranchGate,
        Self::TargetRequestValidation,
        Self::TargetIdentityValidation,
        Self::TargetConnectedBranchValidation,
        Self::TargetResolution,
        Self::LiveSourceGate,
        Self::LiveTargetIdentityGate,
        Self::LiveConfirmationGate,
        Self::LiveThemeCheckGate,
        Self::ConnectedRepositoryIdentity,
        Self::DeployLineageParentResolution,
        Self::PlanValidation,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::SourceBranchGate => "source-branch-gate",
            Self::TargetRequestValidation => "target-request-validation",
            Self::TargetIdentityValidation => "target-identity-validation",
            Self::TargetConnectedBranchValidation => "target-connected-branch-validation",
            Self::TargetResolution => "target-resolution",
            Self::LiveSourceGate => "live-source-gate",
            Self::LiveTargetIdentityGate => "live-target-identity-gate",
            Self::LiveConfirmationGate => "live-confirmation-gate",
            Self::LiveThemeCheckGate => "live-theme-check-gate",
            Self::ConnectedRepositoryIdentity => "connected-repository-identity",
            Self::DeployLineageParentResolution => "deploy-lineage-parent-resolution",
            Self::PlanValidation => "plan-validation",
        }
    }

    const fn from_preflight(value: ExecutionPreflightPhase) -> Self {
        match value {
            ExecutionPreflightPhase::TargetIdentityValidation => Self::TargetIdentityValidation,
            ExecutionPreflightPhase::TargetConnectedBranchValidation => {
                Self::TargetConnectedBranchValidation
            }
            ExecutionPreflightPhase::TargetResolution => Self::TargetResolution,
            ExecutionPreflightPhase::LiveSourceGate => Self::LiveSourceGate,
            ExecutionPreflightPhase::LiveTargetIdentityGate => Self::LiveTargetIdentityGate,
            ExecutionPreflightPhase::LiveConfirmationGate => Self::LiveConfirmationGate,
            ExecutionPreflightPhase::LiveThemeCheckGate => Self::LiveThemeCheckGate,
            ExecutionPreflightPhase::ConnectedRepositoryIdentity => {
                Self::ConnectedRepositoryIdentity
            }
            ExecutionPreflightPhase::DeployLineageParentResolution => {
                Self::DeployLineageParentResolution
            }
            ExecutionPreflightPhase::PlanValidation => Self::PlanValidation,
        }
    }
}

pub fn run_deploy_arguments(arguments: Vec<OsString>) -> Result<DeployOutput, DeployError> {
    let mut registrar = SystemExecutionSignalRegistrar;
    run_deploy_arguments_with_registrar(arguments, &mut registrar)
}

fn run_deploy_arguments_with_registrar<Registrar>(
    arguments: Vec<OsString>,
    registrar: &mut Registrar,
) -> Result<DeployOutput, DeployError>
where
    Registrar: ExecutionSignalRegistrar,
{
    let parsed = parse_deploy_arguments(arguments).map_err(display_error)?;
    let options = validate_pre_registry(parsed).map_err(display_error)?;
    let selected = resolve_project_store(&options.root, &options.store).map_err(display_error)?;

    let preliminary_branch = if matches!(
        options.source_class,
        SourceClass::Config | SourceClass::Release
    ) && options.feature_slug.is_empty()
    {
        let slug = derive_scoped_feature_slug_with_git(
            &options.root,
            options.source_class,
            OsStr::new("git"),
        )
        .map_err(display_error)?;
        Some(format!("{}/{}", options.source_class.as_str(), slug))
    } else {
        None
    };
    let scope = resolve_source_scope(&options, &selected.store.id, preliminary_branch.as_deref())
        .map_err(display_error)?;

    let begun = begin_runtime(BeginRunOptions {
        root: options.root.clone(),
        capability: CAPABILITY.to_owned(),
        store_id: selected.store.id.clone(),
        run_id: options.run_id.clone(),
        remote_write: !options.effective_dry_run,
    })
    .map_err(display_error)?;
    let mut runtime = begun.run;
    let runtime_claims = with_runtime_path_limitation(begun.provenance.cannot_claim);

    let source_inspection = inspect_source_branch_gate_with_git(
        &options.root,
        &scope.expected_source_branch,
        OsStr::new("git"),
    );
    if let Some(error) = source_inspection.error.as_ref() {
        let operation_error = DeployError::with_exit_code(error.to_string(), error.exit_status());
        return Err(finish_early_failure(
            &mut runtime,
            EarlyFailure {
                phase: EarlyFailurePhase::SourceBranchGate,
                store: &selected.store.id,
                source_class: scope.source_class.as_str(),
                deploy_branch: &scope.deploy_branch,
                source_inspection: Some(&source_inspection),
                target_resolution: None,
            },
            &operation_error,
            &runtime_claims,
        ));
    }

    let requested_target = new_requested_target(RequestOptions {
        store: selected.store.id.clone(),
        store_label: selected.store.label.clone(),
        shopify_store: selected.store.shopify_store.clone(),
        source_class: scope.source_class.as_str().to_owned(),
        deploy_branch: scope.deploy_branch.clone(),
        ops_purpose: options.ops_purpose.clone(),
        target_theme_id: options.target_theme_id.clone(),
        target_theme_name: options.target_theme_name.clone(),
        expected_role: String::new(),
        expected_connected_branch: if options.target_connected_branch.is_empty() {
            scope.deploy_branch.clone()
        } else {
            options.target_connected_branch.clone()
        },
    })
    .map_err(|error| {
        finish_early_failure(
            &mut runtime,
            EarlyFailure {
                phase: EarlyFailurePhase::TargetRequestValidation,
                store: &selected.store.id,
                source_class: scope.source_class.as_str(),
                deploy_branch: &scope.deploy_branch,
                source_inspection: None,
                target_resolution: None,
            },
            &display_error(error),
            &runtime_claims,
        )
    })?;

    let preparation = if options.effective_dry_run {
        None
    } else {
        let mut target_runner = SystemThemeListRunner;
        let mut connected_runner = SystemConnectedGitRunner;
        match prepare_execution_with_runners(
            ExecutionPreflightOptions {
                project_root: &options.root,
                connected_root: &options.connected_root,
                source_class: scope.source_class.as_str(),
                deploy_branch: &scope.deploy_branch,
                target_theme_id: &options.target_theme_id,
                target_theme_name: &options.target_theme_name,
                target_connected_branch: &options.target_connected_branch,
                confirm_live: &options.confirm_live,
                theme_check_mode: &options.theme_check_mode,
                theme_check_mode_explicit: options.theme_check_mode_explicit,
                requested_target: &requested_target,
            },
            &mut target_runner,
            &mut connected_runner,
        ) {
            Ok(prepared) => Some(prepared),
            Err(error) => {
                let operation_error =
                    DeployError::with_exit_code(error.to_string(), error.exit_code());
                return Err(finish_early_failure(
                    &mut runtime,
                    EarlyFailure {
                        phase: EarlyFailurePhase::from_preflight(error.phase_kind()),
                        store: &selected.store.id,
                        source_class: scope.source_class.as_str(),
                        deploy_branch: &scope.deploy_branch,
                        source_inspection: None,
                        target_resolution: error.target_resolution(),
                    },
                    &operation_error,
                    &runtime_claims,
                ));
            }
        }
    };

    let (
        theme_check_mode,
        connected_root,
        connected_origin,
        connected_push_urls,
        deploy_ref,
        target_resolution,
        target,
        remote_write,
    ) = match preparation {
        Some(prepared) => (
            prepared.theme_check_mode,
            prepared.connected.root,
            prepared.connected.identity.fetch_url,
            prepared.connected.identity.push_urls,
            prepared.connected.head,
            Some(prepared.target_resolution),
            Some(prepared.target),
            true,
        ),
        None => {
            let theme_check_mode = match ThemeCheckMode::parse(&options.theme_check_mode) {
                Ok(mode) => mode,
                Err(error) => {
                    let operation_error = display_error(error);
                    return Err(finish_early_failure(
                        &mut runtime,
                        EarlyFailure {
                            phase: EarlyFailurePhase::PlanValidation,
                            store: &selected.store.id,
                            source_class: scope.source_class.as_str(),
                            deploy_branch: &scope.deploy_branch,
                            source_inspection: None,
                            target_resolution: None,
                        },
                        &operation_error,
                        &runtime_claims,
                    ));
                }
            };
            (
                theme_check_mode,
                options.connected_root.clone(),
                Vec::new(),
                Vec::new(),
                String::new(),
                None,
                None,
                false,
            )
        }
    };
    let run_id = runtime.run_id().to_owned();
    let plan = match build_plan(PlanOptions {
        root: options.root.clone(),
        store: selected.store.id.clone(),
        source_class: scope.source_class.as_str().to_owned(),
        feature_slug: scope.feature_slug,
        feature_slug_source: scope.feature_slug_source.as_str().to_owned(),
        deploy_branch: scope.deploy_branch.clone(),
        dist_root: options.dist,
        connected_root,
        connected_origin,
        connected_push_urls,
        deploy_ref,
        remote_write,
        requires_confirm: remote_write,
        theme_check_mode,
        theme_check_config_path: options.theme_check_config.to_string_lossy().into_owned(),
        requested_target,
        target_resolution,
        target,
        source_branch_gate: Some(source_inspection.gate),
        run_id,
    }) {
        Ok(plan) => plan,
        Err(error) => {
            let operation_error = display_error(error);
            return Err(finish_early_failure(
                &mut runtime,
                EarlyFailure {
                    phase: EarlyFailurePhase::PlanValidation,
                    store: &selected.store.id,
                    source_class: scope.source_class.as_str(),
                    deploy_branch: &scope.deploy_branch,
                    source_inspection: None,
                    target_resolution: None,
                },
                &operation_error,
                &runtime_claims,
            ));
        }
    };

    if remote_write {
        return finish_execution_attempt(
            &mut runtime,
            &selected.store.id,
            plan,
            options.json,
            runtime_claims,
            registrar,
        );
    }

    let (trace, machine_json, result_error) = finalize_machine_output(
        &mut runtime,
        CAPABILITY,
        &selected.store.id,
        REPORT_NAME,
        &plan,
        None,
        runtime_claims,
    );
    Ok(DeployOutput {
        plan,
        execution_report: None,
        trace,
        machine_json,
        json_requested: options.json,
        result_error,
    })
}

pub fn render_dry_human(output: &DeployOutput) -> String {
    let mut rendered = format!(
        "deploy dry-run for {}: source_class={} deploy_branch={} remote_write=false\n",
        output.plan.store, output.plan.source_class, output.plan.deploy_branch
    );
    for step in &output.plan.steps {
        rendered.push_str(&format!(
            "- {}: {}\n",
            step.id,
            format_command(&step.command)
        ));
    }
    rendered.push_str(&format!("runtime run: {}\n", output.trace.run_root));
    rendered
}

pub fn render_execution_human(output: &DeployOutput) -> String {
    let Some(report) = output.execution_report.as_ref() else {
        return render_dry_human(output);
    };
    let status = match report.status {
        ExecutionStatus::Passed => "passed",
        ExecutionStatus::Failed => "failed",
        ExecutionStatus::Incomplete => "incomplete",
    };
    let mut rendered = format!(
        "deploy execution for {}: status={} deploy_branch={}\n",
        report.plan.store, status, report.plan.deploy_branch
    );
    if let Some(commit) = report.deploy_commit.as_deref() {
        rendered.push_str(&format!("deploy commit: {commit}\n"));
    }
    if let Some(pushed_ref) = report.pushed_ref.as_deref() {
        rendered.push_str(&format!("pushed ref: {pushed_ref}\n"));
    }
    rendered.push_str(&format!("runtime run: {}\n", output.trace.run_root));
    rendered
}

fn finish_execution_attempt<Registrar>(
    runtime: &mut Run,
    store: &str,
    plan: Plan,
    json_requested: bool,
    runtime_claims: Vec<String>,
    registrar: &mut Registrar,
) -> Result<DeployOutput, DeployError>
where
    Registrar: ExecutionSignalRegistrar,
{
    let (outcome, _signal_guard) = with_registered_execution_context(registrar, |context| {
        let mut adapter = SystemExecutionAdapter::with_runners_and_context(
            plan.project_root.clone(),
            SystemConnectedGitRunner,
            SystemExecutionProcessRunner,
            context,
        );
        execute_with_adapter(plan, &mut adapter)
    })?;
    let operation_error = outcome
        .error
        .as_ref()
        .map(|error| DeployError::with_exit_code(error.to_string(), error.observed_exit_code()));
    let cannot_claim = execution_finish_cannot_claim(&outcome.report.cannot_claim, runtime_claims);
    let (trace, machine_json, result_error) = finalize_machine_output(
        runtime,
        CAPABILITY,
        store,
        REPORT_NAME,
        &outcome.report,
        operation_error.as_ref(),
        cannot_claim,
    );
    let plan = outcome.report.plan.clone();
    Ok(DeployOutput {
        plan,
        execution_report: Some(outcome.report),
        trace,
        machine_json,
        json_requested,
        result_error,
    })
}

fn execution_finish_cannot_claim(
    report_claims: &[String],
    runtime_claims: Vec<String>,
) -> Vec<String> {
    if report_claims.is_empty() {
        runtime_claims
    } else {
        report_claims.to_vec()
    }
}

fn finish_early_failure(
    runtime: &mut Run,
    failure: EarlyFailure<'_>,
    operation_error: &DeployError,
    cannot_claim: &[String],
) -> DeployError {
    let mut report = BTreeMap::<String, serde_json::Value>::new();
    report.insert(
        "cannot_claim".to_owned(),
        serde_json::to_value(cannot_claim).unwrap_or(serde_json::Value::Null),
    );
    report.insert(
        "deploy_branch".to_owned(),
        serde_json::Value::String(failure.deploy_branch.to_owned()),
    );
    report.insert(
        "error".to_owned(),
        serde_json::Value::String(operation_error.to_string()),
    );
    report.insert(
        "phase".to_owned(),
        serde_json::Value::String(failure.phase.as_str().to_owned()),
    );
    if let Some(source_inspection) = failure.source_inspection {
        report.insert(
            "source_branch_gate".to_owned(),
            serde_json::to_value(&source_inspection.gate).unwrap_or(serde_json::Value::Null),
        );
    }
    if let Some(target_resolution) = failure.target_resolution {
        report.insert(
            "target_resolution".to_owned(),
            serde_json::to_value(target_resolution).unwrap_or(serde_json::Value::Null),
        );
    }
    report.insert(
        "source_class".to_owned(),
        serde_json::Value::String(failure.source_class.to_owned()),
    );
    report.insert(
        "status".to_owned(),
        serde_json::Value::String("failed".to_owned()),
    );
    report.insert(
        "store".to_owned(),
        serde_json::Value::String(failure.store.to_owned()),
    );
    let (_, finalization_error) = finish_runtime(
        runtime,
        CAPABILITY,
        failure.store,
        REPORT_NAME,
        &report,
        Some(operation_error),
        cannot_claim.to_vec(),
    );
    finalization_error.unwrap_or_else(|| operation_error.clone())
}

trait FinalizerRuntime {
    fn run_id(&self) -> &str;
    fn relative_path(&self) -> &str;
    fn validate_manifest_parity(&mut self) -> Result<(), DeployError>;
    fn validate_artifacts(&mut self) -> Result<(), DeployError>;
    fn write_report(&mut self, path: &str, body: &[u8]) -> Result<(), DeployError>;
    fn finish(
        &mut self,
        status: RunStatus,
        cannot_claim: Vec<String>,
        error: Option<String>,
    ) -> Result<(), DeployError>;
}

impl FinalizerRuntime for Run {
    fn run_id(&self) -> &str {
        Run::run_id(self)
    }

    fn relative_path(&self) -> &str {
        Run::relative_path(self)
    }

    fn validate_manifest_parity(&mut self) -> Result<(), DeployError> {
        Run::validate_manifest_parity(self).map_err(display_error)
    }

    fn validate_artifacts(&mut self) -> Result<(), DeployError> {
        Run::validate_artifacts(self).map_err(display_error)
    }

    fn write_report(&mut self, path: &str, body: &[u8]) -> Result<(), DeployError> {
        Run::write_artifact(
            self,
            path,
            ArtifactOptions {
                role: ArtifactRole::Report,
                evidence_eligibility: EvidenceEligibility::FeatureEvidence,
                sensitivity: Sensitivity::Passed,
                content_type: ContentType::ApplicationJson,
            },
            body,
        )
        .map(|_| ())
        .map_err(display_error)
    }

    fn finish(
        &mut self,
        status: RunStatus,
        cannot_claim: Vec<String>,
        error: Option<String>,
    ) -> Result<(), DeployError> {
        Run::finish(self, status, cannot_claim, error).map_err(display_error)
    }
}

pub(crate) fn finish_runtime(
    runtime: &mut Run,
    capability: &str,
    store: &str,
    report_name: &str,
    report: &impl Serialize,
    operation_error: Option<&DeployError>,
    cannot_claim: Vec<String>,
) -> (RuntimeTrace, Option<DeployError>) {
    finish_runtime_with(
        runtime,
        capability,
        store,
        report_name,
        operation_error,
        cannot_claim,
        || encode_struct(report).map_err(display_error),
    )
}

fn finish_runtime_with<R, Encode>(
    runtime: &mut R,
    capability: &str,
    store: &str,
    report_name: &str,
    operation_error: Option<&DeployError>,
    cannot_claim: Vec<String>,
    encode: Encode,
) -> (RuntimeTrace, Option<DeployError>)
where
    R: FinalizerRuntime,
    Encode: FnOnce() -> Result<String, DeployError>,
{
    let trace = RuntimeTrace {
        capability: capability.to_owned(),
        store: store.to_owned(),
        run_id: runtime.run_id().to_owned(),
        run_root: runtime.relative_path().to_owned(),
        manifest_path: format!("{}/run-manifest.json", runtime.relative_path()),
        report_path: format!("{}/reports/{report_name}", runtime.relative_path()),
    };
    let mut result = operation_error.cloned();

    let mut pre_failed = false;
    for validation in [
        runtime.validate_manifest_parity(),
        runtime.validate_artifacts(),
    ] {
        if let Err(error) = validation {
            pre_failed = true;
            result = Some(join_optional_error(result, error));
        }
    }
    if pre_failed {
        return (trace, result);
    }

    let report_path = format!("reports/{report_name}");
    let write_result =
        encode().and_then(|body| runtime.write_report(&report_path, body.as_bytes()));
    let mut write_or_post_failed = false;
    if let Err(error) = write_result {
        write_or_post_failed = true;
        result = Some(join_optional_error(result, error));
    }
    for validation in [
        runtime.validate_manifest_parity(),
        runtime.validate_artifacts(),
    ] {
        if let Err(error) = validation {
            write_or_post_failed = true;
            result = Some(join_optional_error(result, error));
        }
    }
    if write_or_post_failed {
        return (trace, result);
    }

    let status = if operation_error.is_some() {
        RunStatus::Failed
    } else {
        RunStatus::Succeeded
    };
    let error = operation_error.map(ToString::to_string);
    if let Err(finish_error) = runtime.finish(status, cannot_claim, error) {
        result = Some(join_optional_error(result, finish_error));
    }
    for validation in [
        runtime.validate_manifest_parity(),
        runtime.validate_artifacts(),
    ] {
        if let Err(error) = validation {
            result = Some(join_optional_error(result, error));
        }
    }
    (trace, result)
}

pub(crate) fn display_error(error: impl fmt::Display) -> DeployError {
    DeployError::new(error.to_string())
}

pub(crate) fn finalize_machine_output(
    runtime: &mut Run,
    capability: &str,
    store: &str,
    report_name: &str,
    report: &impl Serialize,
    operation_error: Option<&DeployError>,
    cannot_claim: Vec<String>,
) -> (RuntimeTrace, String, Option<DeployError>) {
    finalize_machine_output_with(
        || {
            finish_runtime(
                runtime,
                capability,
                store,
                report_name,
                report,
                operation_error,
                cannot_claim,
            )
        },
        |trace| encode_with_runtime(report, trace).map_err(display_error),
    )
}

fn finalize_machine_output_with<Finalize, Encode>(
    finalize: Finalize,
    encode: Encode,
) -> (RuntimeTrace, String, Option<DeployError>)
where
    Finalize: FnOnce() -> (RuntimeTrace, Option<DeployError>),
    Encode: FnOnce(&RuntimeTrace) -> Result<String, DeployError>,
{
    let (trace, result_error) = finalize();
    let (machine_json, result_error) =
        encode_after_finalization_with(result_error, || encode(&trace));
    (trace, machine_json, result_error)
}

fn encode_after_finalization_with<Encode>(
    result_error: Option<DeployError>,
    encode: Encode,
) -> (String, Option<DeployError>)
where
    Encode: FnOnce() -> Result<String, DeployError>,
{
    match encode() {
        Ok(machine_json) => (machine_json, result_error),
        Err(error) => (
            String::new(),
            Some(join_optional_error(result_error, error)),
        ),
    }
}

pub(crate) fn join_optional(existing: Option<DeployError>, next: impl fmt::Display) -> DeployError {
    let next = next.to_string();
    match existing {
        Some(error) => error.join(next),
        None => DeployError::new(next),
    }
}

pub(crate) fn join_optional_error(existing: Option<DeployError>, next: DeployError) -> DeployError {
    match existing {
        Some(error) => error.join_error(next),
        None => next,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;
    use std::path::PathBuf;
    use std::process::Command;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::deploy::runtime::{
        RunOptions, RuntimeClock, RuntimeError, RuntimeInstant, RuntimeManifestWriter,
    };

    struct FakeSignalRegistrar {
        calls: Rc<RefCell<Vec<&'static str>>>,
        cancel_before_handoff: bool,
        fail_registration: bool,
    }

    struct FakeSignalGuard {
        calls: Rc<RefCell<Vec<&'static str>>>,
    }

    impl Drop for FakeSignalGuard {
        fn drop(&mut self) {
            self.calls.borrow_mut().push("drop");
        }
    }

    impl ExecutionSignalRegistrar for FakeSignalRegistrar {
        type Guard = FakeSignalGuard;

        fn register(&mut self) -> Result<(ExecutionProcessContext, Self::Guard), DeployError> {
            self.calls.borrow_mut().push("register");
            if self.fail_registration {
                return Err(DeployError::new("synthetic signal registration failure"));
            }
            let context = ExecutionProcessContext::background();
            if self.cancel_before_handoff {
                context.cancel();
            }
            Ok((
                context,
                FakeSignalGuard {
                    calls: Rc::clone(&self.calls),
                },
            ))
        }
    }

    fn fake_signal_registrar(calls: Rc<RefCell<Vec<&'static str>>>) -> FakeSignalRegistrar {
        FakeSignalRegistrar {
            calls,
            cancel_before_handoff: false,
            fail_registration: false,
        }
    }

    #[test]
    fn execution_context_registration_precedes_handoff_and_guard_outlives_execution() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut registrar = fake_signal_registrar(Rc::clone(&calls));
        registrar.cancel_before_handoff = true;
        let execute_calls = Rc::clone(&calls);

        let (value, guard) = with_registered_execution_context(&mut registrar, move |context| {
            execute_calls.borrow_mut().push("execute");
            assert!(context.is_cancelled());
            17
        })
        .expect("register synthetic execution context");

        assert_eq!(value, 17);
        assert_eq!(*calls.borrow(), ["register", "execute"]);
        drop(guard);
        assert_eq!(*calls.borrow(), ["register", "execute", "drop"]);
    }

    #[test]
    fn registration_failure_prevents_executor_handoff() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut registrar = fake_signal_registrar(Rc::clone(&calls));
        registrar.fail_registration = true;
        let execute_calls = Rc::clone(&calls);

        let result = with_registered_execution_context(&mut registrar, move |_| {
            execute_calls.borrow_mut().push("execute");
        });

        assert!(result.is_err());
        assert_eq!(*calls.borrow(), ["register"]);
    }

    #[test]
    fn pre_plan_failure_and_successful_dry_plan_never_register_execution_signals() {
        let early_calls = Rc::new(RefCell::new(Vec::new()));
        let mut early = fake_signal_registrar(Rc::clone(&early_calls));
        let error =
            run_deploy_arguments_with_registrar(vec![OsString::from("--store")], &mut early)
                .expect_err("missing scalar value stops before Plan");
        assert!(error.to_string().contains("flag needs an argument"));
        assert!(early_calls.borrow().is_empty());

        let temporary = tempfile::tempdir().expect("create dry signal fixture");
        let root = temporary.path().join("project");
        let remote = temporary.path().join("remote.git");
        fs::create_dir(&root).expect("create dry project root");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/minimal-project/stores-config.yaml"),
            root.join("stores-config.yaml"),
        )
        .expect("copy neutral store registry");
        fs::write(root.join(".gitignore"), b".runtime/\ndist/\n")
            .expect("write dry fixture ignores");
        git_success(
            None,
            &["init", "--bare", remote.to_str().expect("UTF-8 remote")],
        );
        git_success(
            None,
            &["init", "-b", "main", root.to_str().expect("UTF-8 project")],
        );
        git_success(Some(&root), &["config", "user.name", "Synthetic User"]);
        git_success(
            Some(&root),
            &["config", "user.email", "synthetic@example.invalid"],
        );
        git_success(Some(&root), &["add", "."]);
        git_success(Some(&root), &["commit", "-m", "fixture"]);
        git_success(
            Some(&root),
            &[
                "remote",
                "add",
                "origin",
                remote.to_str().expect("UTF-8 remote"),
            ],
        );
        git_success(Some(&root), &["push", "-u", "origin", "main"]);

        let dry_calls = Rc::new(RefCell::new(Vec::new()));
        let mut dry = fake_signal_registrar(Rc::clone(&dry_calls));
        let output = run_deploy_arguments_with_registrar(
            vec![
                OsString::from("--root"),
                root.into_os_string(),
                OsString::from("--store"),
                OsString::from("alpha-store"),
                OsString::from("--source-class"),
                OsString::from("main"),
                OsString::from("--run-id"),
                OsString::from("signal-dry"),
                OsString::from("--dry-run"),
                OsString::from("--json"),
            ],
            &mut dry,
        )
        .expect("successful dry deploy Plan");
        assert!(!output.plan.remote_write);
        assert!(output.execution_report.is_none());
        assert!(dry_calls.borrow().is_empty());
    }

    fn git_success(root: Option<&Path>, arguments: &[&str]) {
        let mut command = Command::new("git");
        if let Some(root) = root {
            command.arg("-C").arg(root);
        }
        let output = command
            .args(arguments)
            .output()
            .expect("start local fixture Git");
        assert!(
            output.status.success(),
            "fixture Git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn early_failure_phase_domain_is_closed_and_exact() {
        assert_eq!(
            EarlyFailurePhase::ALL.map(EarlyFailurePhase::as_str),
            [
                "source-branch-gate",
                "target-request-validation",
                "target-identity-validation",
                "target-connected-branch-validation",
                "target-resolution",
                "live-source-gate",
                "live-target-identity-gate",
                "live-confirmation-gate",
                "live-theme-check-gate",
                "connected-repository-identity",
                "deploy-lineage-parent-resolution",
                "plan-validation",
            ]
        );
    }

    #[test]
    fn error_tree_uses_the_first_exit_code_implementer_in_depth_first_join_order() {
        let generic = DeployError::new("generic creator failure");
        let coded_23 = DeployError::with_exit_code("first child failure", Some(23));
        let coded_17 = DeployError::with_exit_code("second child failure", Some(17));

        let joined = join_optional_error(Some(generic), coded_23);
        assert_eq!(joined.exit_code(), 23);
        let joined = join_optional_error(Some(joined), coded_17.clone());
        assert_eq!(joined.exit_code(), 23);
        assert_eq!(
            join_optional(Some(joined), "finalizer failure").exit_code(),
            23
        );

        let nonpositive = DeployError::with_exit_code("nonpositive child", Some(0));
        let later_positive = DeployError::with_exit_code("later child", Some(23));
        let joined = join_optional_error(Some(nonpositive), later_positive);
        assert_eq!(joined.exit_code(), 1);

        let negative = DeployError::with_exit_code("negative child", Some(-1));
        let joined = join_optional_error(Some(negative), coded_17);
        assert_eq!(joined.exit_code(), 1);

        let wrapped_without_source = DeployError::new("typed target boundary");
        assert_eq!(wrapped_without_source.exit_code(), 1);
    }

    #[derive(Default)]
    struct FakeFinalizerRuntime {
        calls: Rc<RefCell<Vec<String>>>,
        failures: BTreeSet<String>,
        coded_failures: BTreeMap<String, i32>,
        manifest_calls: usize,
        artifact_calls: usize,
        finish_status: Option<RunStatus>,
        finish_cannot_claim: Option<Vec<String>>,
        finish_error: Option<String>,
    }

    impl FakeFinalizerRuntime {
        fn new(calls: Rc<RefCell<Vec<String>>>, failures: &[&str]) -> Self {
            Self {
                calls,
                failures: failures.iter().map(|value| (*value).to_owned()).collect(),
                ..Self::default()
            }
        }

        fn record(&self, call: String) -> Result<(), DeployError> {
            self.calls.borrow_mut().push(call.clone());
            if let Some(code) = self.coded_failures.get(&call) {
                Err(DeployError::with_exit_code(
                    format!("{call} coded failure"),
                    Some(*code),
                ))
            } else if self.failures.contains(&call) {
                Err(DeployError::new(format!("{call} injected failure")))
            } else {
                Ok(())
            }
        }
    }

    impl FinalizerRuntime for FakeFinalizerRuntime {
        fn run_id(&self) -> &str {
            "finalizer-run"
        }

        fn relative_path(&self) -> &str {
            ".runtime/deploy/alpha-store/finalizer-run"
        }

        fn validate_manifest_parity(&mut self) -> Result<(), DeployError> {
            self.manifest_calls += 1;
            self.record(format!("manifest-{}", self.manifest_calls))
        }

        fn validate_artifacts(&mut self) -> Result<(), DeployError> {
            self.artifact_calls += 1;
            self.record(format!("artifacts-{}", self.artifact_calls))
        }

        fn write_report(&mut self, path: &str, body: &[u8]) -> Result<(), DeployError> {
            assert_eq!(path, "reports/deploy.json");
            assert_eq!(body, b"{}\n");
            self.record("write".to_owned())
        }

        fn finish(
            &mut self,
            status: RunStatus,
            cannot_claim: Vec<String>,
            error: Option<String>,
        ) -> Result<(), DeployError> {
            self.finish_status = Some(status);
            self.finish_cannot_claim = Some(cannot_claim);
            self.finish_error = error;
            self.record("finish".to_owned())
        }
    }

    fn exercise_finalizer(
        failures: &[&str],
        operation_error: Option<&DeployError>,
    ) -> (Vec<String>, FakeFinalizerRuntime, Option<DeployError>) {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = FakeFinalizerRuntime::new(Rc::clone(&calls), failures);
        let encode_calls = Rc::clone(&calls);
        let marshal_fails = failures.contains(&"marshal");
        let (_, result) = finish_runtime_with(
            &mut runtime,
            "deploy",
            "alpha-store",
            "deploy.json",
            operation_error,
            vec!["fixture limitation".to_owned()],
            move || {
                encode_calls.borrow_mut().push("marshal".to_owned());
                if marshal_fails {
                    Err(DeployError::new("marshal injected failure"))
                } else {
                    Ok("{}\n".to_owned())
                }
            },
        );
        let calls = calls.borrow().clone();
        (calls, runtime, result)
    }

    #[test]
    fn finalizer_runs_the_exact_success_sequence_and_operation_error_does_not_short_circuit() {
        let operation_error = DeployError::with_exit_code("operation failed", Some(23));
        let (calls, runtime, result) = exercise_finalizer(&[], Some(&operation_error));

        assert_eq!(
            calls,
            [
                "manifest-1",
                "artifacts-1",
                "marshal",
                "write",
                "manifest-2",
                "artifacts-2",
                "finish",
                "manifest-3",
                "artifacts-3",
            ]
        );
        assert_eq!(runtime.finish_status, Some(RunStatus::Failed));
        assert_eq!(
            runtime.finish_cannot_claim,
            Some(vec!["fixture limitation".to_owned()])
        );
        assert_eq!(runtime.finish_error.as_deref(), Some("operation failed"));
        assert_eq!(result.expect("operation result").exit_code(), 23);
    }

    #[test]
    fn executor_finish_uses_report_vector_or_runtime_fallback_without_union() {
        let runtime = vec![
            "Shopify remote state was not read back by this local run".to_owned(),
            "runtime path preflight does not bind subsequent directory creation or mutation to the validated root".to_owned(),
        ];
        let report = vec![
            "Shopify theme publish has not been executed".to_owned(),
            "runtime path preflight does not bind subsequent directory creation or mutation to the validated root".to_owned(),
        ];

        assert_eq!(
            execution_finish_cannot_claim(&report, runtime.clone()),
            report
        );
        assert_eq!(execution_finish_cannot_claim(&[], runtime.clone()), runtime);
    }

    #[test]
    fn finalizer_short_circuits_only_at_the_frozen_integrity_gates() {
        let cases = [
            ("manifest-1", vec!["manifest-1", "artifacts-1"]),
            ("artifacts-1", vec!["manifest-1", "artifacts-1"]),
            (
                "marshal",
                vec![
                    "manifest-1",
                    "artifacts-1",
                    "marshal",
                    "manifest-2",
                    "artifacts-2",
                ],
            ),
            (
                "write",
                vec![
                    "manifest-1",
                    "artifacts-1",
                    "marshal",
                    "write",
                    "manifest-2",
                    "artifacts-2",
                ],
            ),
            (
                "manifest-2",
                vec![
                    "manifest-1",
                    "artifacts-1",
                    "marshal",
                    "write",
                    "manifest-2",
                    "artifacts-2",
                ],
            ),
            (
                "artifacts-2",
                vec![
                    "manifest-1",
                    "artifacts-1",
                    "marshal",
                    "write",
                    "manifest-2",
                    "artifacts-2",
                ],
            ),
        ];

        for (failure, expected) in cases {
            let (calls, runtime, result) = exercise_finalizer(&[failure], None);
            assert_eq!(calls, expected, "failure point {failure}");
            assert_eq!(runtime.finish_status, None, "failure point {failure}");
            assert!(result.is_some(), "failure point {failure}");
        }
    }

    #[test]
    fn finish_and_final_validation_errors_never_skip_both_final_validations() {
        for failure in ["finish", "manifest-3", "artifacts-3"] {
            let (calls, runtime, result) = exercise_finalizer(&[failure], None);
            assert_eq!(
                calls,
                [
                    "manifest-1",
                    "artifacts-1",
                    "marshal",
                    "write",
                    "manifest-2",
                    "artifacts-2",
                    "finish",
                    "manifest-3",
                    "artifacts-3",
                ],
                "failure point {failure}"
            );
            assert_eq!(runtime.finish_status, Some(RunStatus::Succeeded));
            assert!(result.is_some(), "failure point {failure}");
        }
    }

    #[test]
    fn machine_encoding_is_attempted_after_finalizer_failure_without_preempting_its_exit_tree() {
        let attempted = Rc::new(RefCell::new(false));
        let marker = Rc::clone(&attempted);
        let finalizer_error = DeployError::with_exit_code("operation then finalizer", Some(23));
        let (machine_json, result_error) =
            encode_after_finalization_with(Some(finalizer_error), move || {
                *marker.borrow_mut() = true;
                Err(DeployError::with_exit_code("encoding failed", Some(17)))
            });

        assert!(*attempted.borrow());
        assert!(machine_json.is_empty());
        assert_eq!(result_error.expect("joined result").exit_code(), 23);
    }

    #[test]
    fn finalizer_join_preserves_a_later_code_only_when_no_earlier_implementer_exists() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = FakeFinalizerRuntime::new(Rc::clone(&calls), &[]);
        runtime.coded_failures.insert("finish".to_owned(), 17);
        let generic_operation = DeployError::new("generic operation failure");
        let (_, result) = finish_runtime_with(
            &mut runtime,
            "deploy",
            "alpha-store",
            "deploy.json",
            Some(&generic_operation),
            Vec::new(),
            || Ok("{}\n".to_owned()),
        );
        assert_eq!(result.expect("joined finalizer error").exit_code(), 17);

        let mut runtime = FakeFinalizerRuntime::new(Rc::new(RefCell::new(Vec::new())), &[]);
        runtime.coded_failures.insert("finish".to_owned(), 17);
        let nonpositive_operation = DeployError::with_exit_code("cancelled operation", Some(0));
        let (_, result) = finish_runtime_with(
            &mut runtime,
            "deploy",
            "alpha-store",
            "deploy.json",
            Some(&nonpositive_operation),
            Vec::new(),
            || Ok("{}\n".to_owned()),
        );
        assert_eq!(
            result.expect("first nonpositive implementer").exit_code(),
            1
        );
    }

    fn runtime_options(root: PathBuf, run_id: &str) -> RunOptions {
        RunOptions {
            root,
            capability: "deploy".to_owned(),
            store_id: "alpha-store".to_owned(),
            run_id: run_id.to_owned(),
            source_commit: "a".repeat(40),
            source_worktree_dirty: false,
            source_detached: false,
            remote_write: false,
        }
    }

    fn runtime_project() -> (tempfile::TempDir, PathBuf) {
        let temporary = tempfile::tempdir().expect("create runtime finalizer fixture");
        let root = temporary.path().join("project");
        fs::create_dir(&root).expect("create runtime project root");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/minimal-project/stores-config.yaml"),
            root.join("stores-config.yaml"),
        )
        .expect("copy neutral store registry");
        (temporary, root)
    }

    #[test]
    fn early_failure_body_and_finish_share_each_exact_provenance_vector() {
        const REMOTE: &str = "Shopify remote state was not read back by this local run";
        const UNAVAILABLE: &str =
            "source commit unavailable because the project root is not a Git worktree";
        const DIRTY: &str = "source worktree was dirty when the runtime run began";
        const DETACHED: &str = "source HEAD was detached when the runtime run began";
        const RUNTIME_ROOT: &str = "runtime path preflight does not bind subsequent directory creation or mutation to the validated root";

        for (run_id, selected) in [
            ("early-clean", vec![REMOTE, RUNTIME_ROOT]),
            ("early-dirty", vec![REMOTE, DIRTY, RUNTIME_ROOT]),
            ("early-detached", vec![REMOTE, DETACHED, RUNTIME_ROOT]),
            (
                "early-dirty-detached",
                vec![REMOTE, DIRTY, DETACHED, RUNTIME_ROOT],
            ),
            (
                "early-unavailable",
                vec![REMOTE, UNAVAILABLE, DIRTY, DETACHED, RUNTIME_ROOT],
            ),
        ] {
            let (_temporary, root) = runtime_project();
            let mut runtime =
                Run::create(runtime_options(root, run_id)).expect("create early runtime");
            let selected = selected.into_iter().map(str::to_owned).collect::<Vec<_>>();
            let operation_error = DeployError::new("synthetic early failure");

            let returned = finish_early_failure(
                &mut runtime,
                EarlyFailure {
                    phase: EarlyFailurePhase::PlanValidation,
                    store: "alpha-store",
                    source_class: "main",
                    deploy_branch: "deploy/main/store/default",
                    source_inspection: None,
                    target_resolution: None,
                },
                &operation_error,
                &selected,
            );

            assert_eq!(
                returned.to_string(),
                operation_error.to_string(),
                "{run_id}"
            );
            let report: serde_json::Value = serde_json::from_slice(
                &fs::read(runtime.path().join("reports/deploy.json")).expect("read early report"),
            )
            .expect("decode early report");
            let manifest: serde_json::Value = serde_json::from_slice(
                &fs::read(runtime.manifest_path()).expect("read early manifest"),
            )
            .expect("decode early manifest");
            assert_eq!(
                report["cannot_claim"],
                serde_json::json!(selected),
                "{run_id}"
            );
            assert_eq!(manifest["cannot_claim"], report["cannot_claim"], "{run_id}");
            assert_eq!(manifest["status"], "failed", "{run_id}");
        }
    }

    #[test]
    fn real_finalizer_precheck_and_write_failure_residue_remain_nonterminal() {
        let (_temporary, root) = runtime_project();
        let mut precheck = Run::create(runtime_options(root.clone(), "precheck-residue"))
            .expect("create precheck runtime");
        fs::write(precheck.manifest_path(), b"{}\n").expect("corrupt disk manifest");
        let (_, error) = finish_runtime(
            &mut precheck,
            "deploy",
            "alpha-store",
            "deploy.json",
            &serde_json::json!({"status": "failed"}),
            None,
            Vec::new(),
        );
        assert!(error.is_some());
        assert_eq!(precheck.status(), "planned");
        assert!(!precheck.path().join("reports/deploy.json").exists());

        let mut collision = Run::create(runtime_options(root, "write-residue"))
            .expect("create write-collision runtime");
        fs::create_dir(collision.path().join("reports")).expect("create report directory");
        fs::write(collision.path().join("reports/deploy.json"), b"occupant\n")
            .expect("write report collision");
        let (_, error) = finish_runtime(
            &mut collision,
            "deploy",
            "alpha-store",
            "deploy.json",
            &serde_json::json!({"status": "failed"}),
            None,
            Vec::new(),
        );
        assert!(error.is_some());
        assert_eq!(collision.status(), "planned");
        assert!(collision.artifacts().is_empty());
        assert_eq!(
            fs::read(collision.path().join("reports/deploy.json")).expect("read occupant"),
            b"occupant\n"
        );
    }

    struct FailAtFinishClock {
        calls: usize,
    }

    impl RuntimeClock for FailAtFinishClock {
        fn now(&mut self) -> Result<RuntimeInstant, String> {
            self.calls += 1;
            if self.calls == 1 {
                RuntimeInstant::from_unix(1_700_000_000, 0)
            } else {
                Err("synthetic finish clock failure".to_owned())
            }
        }
    }

    #[test]
    fn real_finish_failure_keeps_registered_report_and_nonterminal_manifest() {
        let (_temporary, root) = runtime_project();
        let mut runtime = Run::create_with_clock(
            runtime_options(root, "finish-residue"),
            Box::new(FailAtFinishClock { calls: 0 }),
        )
        .expect("create finish-failure runtime");
        let (_, error) = finish_runtime(
            &mut runtime,
            "deploy",
            "alpha-store",
            "deploy.json",
            &serde_json::json!({"status": "passed"}),
            None,
            vec!["fixture limitation".to_owned()],
        );

        assert!(
            error
                .as_ref()
                .is_some_and(|error| error.to_string().contains("finish clock failure"))
        );
        assert_eq!(runtime.status(), "executing");
        assert_eq!(runtime.artifacts().len(), 1);
        assert_eq!(runtime.artifacts()[0].path(), "reports/deploy.json");
        assert!(runtime.path().join("reports/deploy.json").is_file());
        let disk: serde_json::Value = serde_json::from_slice(
            &fs::read(runtime.manifest_path()).expect("read nonterminal manifest"),
        )
        .expect("decode nonterminal manifest");
        assert_eq!(disk["status"], "executing");
        assert_eq!(disk["artifacts"].as_array().unwrap().len(), 1);
    }

    struct FixedClock;

    impl RuntimeClock for FixedClock {
        fn now(&mut self) -> Result<RuntimeInstant, String> {
            RuntimeInstant::from_unix(1_700_000_000, 0)
        }
    }

    struct FailNthManifestWriter {
        calls: Arc<AtomicUsize>,
        fail_at: usize,
    }

    impl RuntimeManifestWriter for FailNthManifestWriter {
        fn write(&self, target: &Path, bytes: &[u8]) -> Result<(), RuntimeError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call == self.fail_at {
                return Err(RuntimeError::new("synthetic finish manifest write failure"));
            }
            fs::write(target, bytes)
                .map_err(|error| RuntimeError::new(format!("fixture manifest write: {error}")))
        }
    }

    #[test]
    fn real_finish_manifest_write_failure_keeps_terminal_memory_and_old_executing_disk() {
        let (_temporary, root) = runtime_project();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut runtime = Run::create_with_clock_and_manifest_writer(
            runtime_options(root, "finish-write-residue"),
            Box::new(FixedClock),
            Box::new(FailNthManifestWriter {
                calls: Arc::clone(&calls),
                fail_at: 3,
            }),
        )
        .expect("create manifest-write fixture runtime");

        let (_, error) = finish_runtime(
            &mut runtime,
            "deploy",
            "alpha-store",
            "deploy.json",
            &serde_json::json!({"status": "passed"}),
            None,
            vec!["fixture limitation".to_owned()],
        );

        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(
            error
                .as_ref()
                .is_some_and(|error| error.to_string().contains("manifest write failure"))
        );
        assert_eq!(runtime.status(), "succeeded");
        assert_eq!(runtime.artifacts().len(), 1);
        assert!(runtime.path().join("reports/deploy.json").is_file());
        let disk: serde_json::Value = serde_json::from_slice(
            &fs::read(runtime.manifest_path()).expect("read old disk manifest"),
        )
        .expect("decode old disk manifest");
        assert_eq!(disk["status"], "executing");
        assert!(disk["completed_at"].is_null());
        assert_eq!(disk["artifacts"].as_array().unwrap().len(), 1);
    }

    #[derive(Clone, Copy)]
    enum ArtifactMutationGate {
        Post,
        Final,
    }

    struct RealRuntimeArtifactMutation {
        run: Run,
        artifact_validation_calls: usize,
        gate: ArtifactMutationGate,
    }

    impl RealRuntimeArtifactMutation {
        fn should_mutate(&self) -> bool {
            matches!(
                (self.gate, self.artifact_validation_calls),
                (ArtifactMutationGate::Post, 2) | (ArtifactMutationGate::Final, 3)
            )
        }
    }

    impl FinalizerRuntime for RealRuntimeArtifactMutation {
        fn run_id(&self) -> &str {
            self.run.run_id()
        }

        fn relative_path(&self) -> &str {
            self.run.relative_path()
        }

        fn validate_manifest_parity(&mut self) -> Result<(), DeployError> {
            self.run.validate_manifest_parity().map_err(display_error)
        }

        fn validate_artifacts(&mut self) -> Result<(), DeployError> {
            self.artifact_validation_calls += 1;
            if self.should_mutate() {
                fs::write(self.run.path().join("reports/deploy.json"), b"mutated\n")
                    .expect("mutate registered report");
            }
            self.run.validate_artifacts().map_err(display_error)
        }

        fn write_report(&mut self, path: &str, body: &[u8]) -> Result<(), DeployError> {
            self.run
                .write_artifact(
                    path,
                    ArtifactOptions {
                        role: ArtifactRole::Report,
                        evidence_eligibility: EvidenceEligibility::FeatureEvidence,
                        sensitivity: Sensitivity::Passed,
                        content_type: ContentType::ApplicationJson,
                    },
                    body,
                )
                .map(|_| ())
                .map_err(display_error)
        }

        fn finish(
            &mut self,
            status: RunStatus,
            cannot_claim: Vec<String>,
            error: Option<String>,
        ) -> Result<(), DeployError> {
            self.run
                .finish(status, cannot_claim, error)
                .map_err(display_error)
        }
    }

    #[test]
    fn real_post_and_final_integrity_failures_leave_the_frozen_filesystem_residue() {
        for (gate, run_id, expected_status) in [
            (ArtifactMutationGate::Post, "post-residue", "executing"),
            (ArtifactMutationGate::Final, "final-residue", "succeeded"),
        ] {
            let (_temporary, root) = runtime_project();
            let run = Run::create(runtime_options(root, run_id)).expect("create residue runtime");
            let mut runtime = RealRuntimeArtifactMutation {
                run,
                artifact_validation_calls: 0,
                gate,
            };

            let (_, error) = finish_runtime_with(
                &mut runtime,
                "deploy",
                "alpha-store",
                "deploy.json",
                None,
                vec!["fixture limitation".to_owned()],
                || Ok("{}\n".to_owned()),
            );

            assert!(
                error
                    .as_ref()
                    .is_some_and(|error| error.to_string().contains("artifact identity mismatch")),
                "gate {run_id}"
            );
            assert_eq!(runtime.run.status(), expected_status, "gate {run_id}");
            assert_eq!(runtime.run.artifacts().len(), 1, "gate {run_id}");
            let disk: serde_json::Value = serde_json::from_slice(
                &fs::read(runtime.run.manifest_path()).expect("read residue manifest"),
            )
            .expect("decode residue manifest");
            assert_eq!(disk["status"], expected_status, "gate {run_id}");
            assert_eq!(disk["artifacts"].as_array().unwrap().len(), 1);
            assert_eq!(
                fs::read(runtime.run.path().join("reports/deploy.json"))
                    .expect("read mutated report"),
                b"mutated\n"
            );
        }
    }
}
