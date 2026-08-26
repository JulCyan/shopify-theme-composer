//! High-level deploy orchestration entrypoint.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;

use serde::Serialize;

use crate::project::resolve_project_store;

use super::encoding::{RuntimeTrace, encode_struct, encode_with_runtime};
use super::options::{
    SourceClass, derive_scoped_feature_slug_with_git, parse_deploy_arguments, resolve_source_scope,
    validate_pre_registry,
};
use super::plan::{Plan, PlanOptions, ThemeCheckMode, build_plan, format_command};
use super::runtime::{
    ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, Run, RunStatus, Sensitivity,
};
use super::source::{BeginRunOptions, begin_runtime, with_runtime_path_limitation};
use super::source_gate::{SourceBranchGateInspection, inspect_source_branch_gate_with_git};
use super::target::{RequestOptions, new_requested_target};

const REPORT_NAME: &str = "deploy.json";
const CAPABILITY: &str = "deploy";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeployError {
    context: String,
    discovered_exit_code: Option<i32>,
}

impl DeployError {
    pub(crate) fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            discovered_exit_code: None,
        }
    }

    pub(crate) fn with_exit_code(context: impl Into<String>, exit_code: Option<i32>) -> Self {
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
            },
            &display_error(error),
            &runtime_claims,
        )
    })?;

    if !options.effective_dry_run {
        let failure = if options.target_theme_id.is_empty() && options.target_theme_name.is_empty()
        {
            Some((
                "target-identity-validation",
                "real deploy requires --target-theme-id or --target-theme-name",
            ))
        } else if options.target_connected_branch.is_empty() {
            Some((
                "target-connected-branch-validation",
                "real deploy requires --target-connected-branch",
            ))
        } else {
            Some((
                "target-resolution",
                "real deploy target resolution is not implemented in this slice",
            ))
        };
        if let Some((phase, context)) = failure {
            let operation_error = DeployError::new(context);
            return Err(finish_early_failure(
                &mut runtime,
                EarlyFailure {
                    phase,
                    store: &selected.store.id,
                    source_class: scope.source_class.as_str(),
                    deploy_branch: &scope.deploy_branch,
                    source_inspection: None,
                },
                &operation_error,
                &runtime_claims,
            ));
        }
    }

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
                },
                &operation_error,
                &runtime_claims,
            ));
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
        connected_root: options.connected_root,
        connected_origin: String::new(),
        connected_push_urls: Vec::new(),
        deploy_ref: String::new(),
        remote_write: false,
        requires_confirm: false,
        theme_check_mode,
        theme_check_config_path: options.theme_check_config.to_string_lossy().into_owned(),
        requested_target,
        target_resolution: None,
        target: None,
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
                },
                &operation_error,
                &runtime_claims,
            ));
        }
    };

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
