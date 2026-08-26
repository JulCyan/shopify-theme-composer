//! High-level deploy orchestration entrypoint.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;

use serde::Serialize;

use crate::project::resolve_project_store;

use super::connected::SystemConnectedGitRunner;
use super::encoding::{RuntimeTrace, encode_struct, encode_with_runtime};
use super::options::{
    SourceClass, derive_scoped_feature_slug_with_git, parse_deploy_arguments, resolve_source_scope,
    validate_pre_registry,
};
use super::plan::{
    Plan, PlanOptions, Step, StepStatus, ThemeCheckMode, build_plan, format_command,
};
use super::preflight::{ExecutionPreflightOptions, prepare_execution_with_runners};
use super::runtime::{
    ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, Run, RunStatus, Sensitivity,
};
use super::source::{BeginRunOptions, begin_runtime, with_runtime_path_limitation};
use super::source_gate::{SourceBranchGateInspection, inspect_source_branch_gate_with_git};
use super::target::{RequestOptions, Resolution, SystemThemeListRunner, new_requested_target};

const REPORT_NAME: &str = "deploy.json";
const CAPABILITY: &str = "deploy";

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
            discovered_exit_code: exit_code.filter(|code| *code > 0),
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
            Some(code) => code,
            None => 1,
        }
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
    pub trace: RuntimeTrace,
    pub machine_json: String,
    pub json_requested: bool,
    pub finalization_error: Option<DeployError>,
}

struct EarlyFailure<'a> {
    phase: &'a str,
    store: &'a str,
    source_class: &'a str,
    deploy_branch: &'a str,
    source_inspection: Option<&'a SourceBranchGateInspection>,
    target_resolution: Option<&'a Resolution>,
}

pub fn run_deploy_arguments(arguments: Vec<OsString>) -> Result<DeployOutput, DeployError> {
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
                phase: "source-branch-gate",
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
                phase: "target-request-validation",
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
                        phase: error.phase(),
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
                            phase: "plan-validation",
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
                String::new(),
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
                    phase: "plan-validation",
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
        return Err(finish_execution_gap(&mut runtime, &selected.store.id, plan));
    }

    let (trace, finalization_error) = finish_runtime(
        &mut runtime,
        CAPABILITY,
        &selected.store.id,
        REPORT_NAME,
        &plan,
        None,
        runtime_claims,
    );
    let machine_json = encode_with_runtime(&plan, &trace).map_err(display_error)?;
    Ok(DeployOutput {
        plan,
        trace,
        machine_json,
        json_requested: options.json,
        finalization_error,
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

#[derive(Serialize)]
struct ExecutionGapReport {
    schema_version: i32,
    stage: &'static str,
    status: &'static str,
    deployment_status: &'static str,
    theme_check_status: &'static str,
    plan: Plan,
    source_commit_before: String,
    source_commit_after: String,
    steps: Vec<Step>,
    stop_reason: String,
    cannot_claim: Vec<String>,
}

fn finish_execution_gap(runtime: &mut Run, store: &str, plan: Plan) -> DeployError {
    let operation_error = DeployError::new(
        "deploy-execution-unavailable: deploy step execution is not implemented yet; no remote write was attempted",
    );
    let source_commit = runtime.source_commit().to_owned();
    let mut steps = plan.steps.clone();
    for step in &mut steps {
        step.status = Some(StepStatus::Skipped);
    }
    let cannot_claim = plan.cannot_claim.clone();
    let report = ExecutionGapReport {
        schema_version: 1,
        stage: "Shopify Theme Composer deploy execution",
        status: "failed",
        deployment_status: "not_started",
        theme_check_status: if plan.theme_check_mode == ThemeCheckMode::None {
            "not_requested"
        } else {
            "pending"
        },
        plan,
        source_commit_before: source_commit.clone(),
        source_commit_after: source_commit,
        steps,
        stop_reason: operation_error.to_string(),
        cannot_claim: cannot_claim.clone(),
    };
    let (_, finalization_error) = finish_runtime(
        runtime,
        CAPABILITY,
        store,
        REPORT_NAME,
        &report,
        Some(&operation_error),
        cannot_claim,
    );
    finalization_error.unwrap_or(operation_error)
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
        serde_json::Value::String(failure.phase.to_owned()),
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

pub(crate) fn finish_runtime(
    runtime: &mut Run,
    capability: &str,
    store: &str,
    report_name: &str,
    report: &impl Serialize,
    operation_error: Option<&DeployError>,
    cannot_claim: Vec<String>,
) -> (RuntimeTrace, Option<DeployError>) {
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
            result = Some(join_optional(result, error));
        }
    }
    if pre_failed {
        return (trace, result);
    }

    let report_path = format!("reports/{report_name}");
    let write_result = encode_struct(report)
        .map_err(display_error)
        .and_then(|body| {
            runtime
                .write_artifact(
                    &report_path,
                    ArtifactOptions {
                        role: ArtifactRole::Report,
                        evidence_eligibility: EvidenceEligibility::FeatureEvidence,
                        sensitivity: Sensitivity::Passed,
                        content_type: ContentType::ApplicationJson,
                    },
                    body.as_bytes(),
                )
                .map(|_| ())
                .map_err(display_error)
        });
    let mut write_or_post_failed = false;
    if let Err(error) = write_result {
        write_or_post_failed = true;
        result = Some(join_optional(result, error));
    }
    for validation in [
        runtime.validate_manifest_parity(),
        runtime.validate_artifacts(),
    ] {
        if let Err(error) = validation {
            write_or_post_failed = true;
            result = Some(join_optional(result, error));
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
        result = Some(join_optional(result, finish_error));
    }
    for validation in [
        runtime.validate_manifest_parity(),
        runtime.validate_artifacts(),
    ] {
        if let Err(error) = validation {
            result = Some(join_optional(result, error));
        }
    }
    (trace, result)
}

pub(crate) fn display_error(error: impl fmt::Display) -> DeployError {
    DeployError::new(error.to_string())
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
    use super::*;

    #[test]
    fn typed_join_uses_first_discoverable_positive_exit_code() {
        let generic = DeployError::new("generic creator failure");
        let coded_23 = DeployError::with_exit_code("first child failure", Some(23));
        let coded_17 = DeployError::with_exit_code("second child failure", Some(17));

        let joined = join_optional_error(Some(generic), coded_23);
        assert_eq!(joined.exit_code(), 23);
        let joined = join_optional_error(Some(joined), coded_17);
        assert_eq!(joined.exit_code(), 23);
        assert_eq!(
            join_optional(Some(joined), "finalizer failure").exit_code(),
            23
        );
    }
}
