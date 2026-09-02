//! Governed local artifact lineage and direct-command orchestration.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::composition::tree::{TreeKind, freeze_tree};

use super::artifact::{DeployArtifactReport, read_evidence, validate_report};
use super::encoding::RuntimeTrace;
use super::options::{
    DeployOptionError, ParsedFlagToken, bool_value, parse_flag_token, scalar_value, string_value,
};
use super::orchestrate::{DeployError, display_error, finalize_machine_output};
use super::runtime::{Run, replace_lone_surrogate_escapes};
use super::source::{BeginRunOptions, begin_runtime, with_runtime_path_limitation};
use super::sync::SyncProcessContext;
use super::unicode15::{equal_fold_ascii_key, is_space, trim_space};

pub const STAGE: &str = "Shopify Theme Composer deploy lineage";
const CAPABILITY: &str = "deploy-lineage";
const REPORT_NAME: &str = "deploy-lineage.json";
const LINEAGE_TEMP_CLEANUP_LIMITATION: &str =
    "lineage temporary-index cleanup outcome is not observable";
const LINEAGE_ROLLBACK_LIMITATION: &str =
    "lineage failure does not prove local Git state was rolled back";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineageArguments {
    pub root: PathBuf,
    pub store: String,
    pub dist: PathBuf,
    pub connected_root: PathBuf,
    pub expected_branch: String,
    pub artifact_evidence: PathBuf,
    pub expected_parent: String,
    pub readback_base: String,
    pub run_id: String,
    pub json: bool,
}

impl Default for LineageArguments {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            store: String::new(),
            dist: PathBuf::new(),
            connected_root: PathBuf::new(),
            expected_branch: String::new(),
            artifact_evidence: PathBuf::new(),
            expected_parent: String::new(),
            readback_base: String::new(),
            run_id: String::new(),
            json: false,
        }
    }
}

pub fn parse_deploy_lineage_arguments(
    arguments: Vec<OsString>,
) -> Result<LineageArguments, DeployOptionError> {
    let arguments = arguments
        .into_iter()
        .filter(|argument| argument != OsStr::new("--"))
        .collect::<Vec<_>>();
    let mut parsed = LineageArguments::default();
    let mut index = 0usize;
    while index < arguments.len() {
        let token = parse_flag_token(&arguments[index])?;
        let ParsedFlagToken::Flag { name, inline_value } = token else {
            break;
        };
        index += 1;
        match name.as_str() {
            "root" => {
                parsed.root =
                    PathBuf::from(scalar_value(&arguments, &mut index, inline_value, "root")?)
            }
            "store" => {
                parsed.store = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "store")?,
                    "store",
                )?
            }
            "dist" => {
                parsed.dist =
                    PathBuf::from(scalar_value(&arguments, &mut index, inline_value, "dist")?)
            }
            "connected-root" => {
                parsed.connected_root = PathBuf::from(scalar_value(
                    &arguments,
                    &mut index,
                    inline_value,
                    "connected-root",
                )?)
            }
            "expected-branch" => {
                parsed.expected_branch = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "expected-branch")?,
                    "expected-branch",
                )?
            }
            "artifact-evidence" => {
                parsed.artifact_evidence = PathBuf::from(scalar_value(
                    &arguments,
                    &mut index,
                    inline_value,
                    "artifact-evidence",
                )?)
            }
            "expected-parent" => {
                parsed.expected_parent = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "expected-parent")?,
                    "expected-parent",
                )?
            }
            "readback-base" => {
                parsed.readback_base = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "readback-base")?,
                    "readback-base",
                )?
            }
            "run-id" => {
                parsed.run_id = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "run-id")?,
                    "run-id",
                )?
            }
            "json" => parsed.json = bool_value(inline_value, "json")?,
            _ => {
                return Err(DeployOptionError::new(format!(
                    "flag provided but not defined: -{name}"
                )));
            }
        }
    }
    for (missing, value_is_empty) in [
        ("--store", parsed.store.is_empty()),
        ("--dist", parsed.dist.as_os_str().is_empty()),
        (
            "--connected-root",
            parsed.connected_root.as_os_str().is_empty(),
        ),
        ("--expected-branch", parsed.expected_branch.is_empty()),
        (
            "--artifact-evidence",
            parsed.artifact_evidence.as_os_str().is_empty(),
        ),
        ("--expected-parent", parsed.expected_parent.is_empty()),
        ("--run-id", parsed.run_id.is_empty()),
    ] {
        if value_is_empty {
            return Err(DeployOptionError::new(format!("{missing} is required")));
        }
    }
    Ok(parsed)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LineageOutcome {
    Merged,
    Reused,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineageOptions {
    pub store: String,
    pub source_root: PathBuf,
    pub dist_root: PathBuf,
    pub connected_root: PathBuf,
    pub expected_branch: String,
    pub expected_parent: String,
    pub readback_base: String,
    pub source_commit: String,
    pub artifact_root_sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LineageReport {
    pub stage: String,
    pub store: String,
    pub dist_root: String,
    pub connected_root: String,
    pub expected_branch: String,
    pub current_branch: String,
    pub parent_commit: String,
    pub readback_base: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_commit: Option<String>,
    pub artifact_root_sha256: String,
    pub source_commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<LineageOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lineage_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deploy_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_paths_withheld: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readback_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readback_paths_withheld: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continue_command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abort_command: Option<Vec<String>>,
    pub remote_write: bool,
    pub cannot_claim: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl LineageReport {
    pub fn early(arguments: &LineageArguments) -> Self {
        Self::empty(
            safe_store_projection(&arguments.store),
            arguments.dist.to_string_lossy().into_owned(),
            arguments.connected_root.to_string_lossy().into_owned(),
            arguments.expected_branch.clone(),
            safe_sha_projection(&arguments.expected_parent),
            safe_sha_projection(&arguments.readback_base),
            String::new(),
            String::new(),
            None,
        )
    }

    pub fn for_run(options: &LineageOptions) -> Self {
        let readback_base = if options.readback_base.is_empty() {
            options.expected_parent.clone()
        } else {
            options.readback_base.clone()
        };
        Self::empty(
            safe_store_projection(&options.store),
            options.dist_root.to_string_lossy().into_owned(),
            options.connected_root.to_string_lossy().into_owned(),
            options.expected_branch.clone(),
            safe_sha_projection(&options.expected_parent),
            safe_sha_projection(&readback_base),
            safe_sha256_projection(&options.artifact_root_sha256),
            safe_sha_projection(&options.source_commit),
            Some(vec![
                "local Git lineage does not prove a remote push".to_owned(),
                "Shopify Connector readback has not been executed".to_owned(),
                "Shopify theme publish has not been executed".to_owned(),
                "all configured store rollouts have not been completed".to_owned(),
            ]),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn empty(
        store: String,
        dist_root: String,
        connected_root: String,
        expected_branch: String,
        parent_commit: String,
        readback_base: String,
        artifact_root_sha256: String,
        source_commit: String,
        cannot_claim: Option<Vec<String>>,
    ) -> Self {
        Self {
            stage: STAGE.to_owned(),
            store,
            dist_root,
            connected_root,
            expected_branch,
            current_branch: String::new(),
            parent_commit,
            readback_base,
            artifact_commit: None,
            artifact_root_sha256,
            source_commit,
            outcome: None,
            lineage_commit: None,
            deploy_commit: None,
            merge_command: None,
            conflict_paths: None,
            conflict_paths_withheld: None,
            readback_paths: None,
            readback_paths_withheld: None,
            continue_command: None,
            abort_command: None,
            remote_write: false,
            cannot_claim,
            error: None,
        }
    }
}

impl<'de> Deserialize<'de> for LineageReport {
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        struct LineageReportVisitor;

        impl<'de> Visitor<'de> for LineageReportVisitor {
            type Value = LineageReport;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a deploy lineage report object")
            }

            fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
            where
                Access: MapAccess<'de>,
            {
                let mut report = LineageReport {
                    stage: String::new(),
                    store: String::new(),
                    dist_root: String::new(),
                    connected_root: String::new(),
                    expected_branch: String::new(),
                    current_branch: String::new(),
                    parent_commit: String::new(),
                    readback_base: String::new(),
                    artifact_commit: None,
                    artifact_root_sha256: String::new(),
                    source_commit: String::new(),
                    outcome: None,
                    lineage_commit: None,
                    deploy_commit: None,
                    merge_command: None,
                    conflict_paths: None,
                    conflict_paths_withheld: None,
                    readback_paths: None,
                    readback_paths_withheld: None,
                    continue_command: None,
                    abort_command: None,
                    remote_write: false,
                    cannot_claim: None,
                    error: None,
                };
                while let Some(key) = access.next_key::<String>()? {
                    if equal_fold_ascii_key(&key, "stage") {
                        assign_null_noop(&mut report.stage, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "store") {
                        assign_null_noop(&mut report.store, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "dist_root") {
                        assign_null_noop(&mut report.dist_root, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "connected_root") {
                        assign_null_noop(&mut report.connected_root, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "expected_branch") {
                        assign_null_noop(&mut report.expected_branch, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "current_branch") {
                        assign_null_noop(&mut report.current_branch, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "parent_commit") {
                        assign_null_noop(&mut report.parent_commit, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "readback_base") {
                        assign_null_noop(&mut report.readback_base, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "artifact_commit") {
                        assign_optional_string_null_noop(&mut report.artifact_commit, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "artifact_root_sha256") {
                        assign_null_noop(&mut report.artifact_root_sha256, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "source_commit") {
                        assign_null_noop(&mut report.source_commit, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "outcome") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.outcome = Some(match value.as_str() {
                                "merged" => LineageOutcome::Merged,
                                "reused" => LineageOutcome::Reused,
                                _ => return Err(de::Error::custom("lineage outcome is invalid")),
                            });
                        }
                    } else if equal_fold_ascii_key(&key, "lineage_commit") {
                        assign_optional_string_null_noop(&mut report.lineage_commit, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "deploy_commit") {
                        assign_optional_string_null_noop(&mut report.deploy_commit, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "merge_command") {
                        report.merge_command = access.next_value::<Option<Vec<String>>>()?;
                    } else if equal_fold_ascii_key(&key, "conflict_paths") {
                        report.conflict_paths = access.next_value::<Option<Vec<String>>>()?;
                    } else if equal_fold_ascii_key(&key, "conflict_paths_withheld") {
                        assign_optional_bool_null_noop(
                            &mut report.conflict_paths_withheld,
                            &mut access,
                        )?;
                    } else if equal_fold_ascii_key(&key, "readback_paths") {
                        report.readback_paths = access.next_value::<Option<Vec<String>>>()?;
                    } else if equal_fold_ascii_key(&key, "readback_paths_withheld") {
                        assign_optional_bool_null_noop(
                            &mut report.readback_paths_withheld,
                            &mut access,
                        )?;
                    } else if equal_fold_ascii_key(&key, "continue_command") {
                        report.continue_command = access.next_value::<Option<Vec<String>>>()?;
                    } else if equal_fold_ascii_key(&key, "abort_command") {
                        report.abort_command = access.next_value::<Option<Vec<String>>>()?;
                    } else if equal_fold_ascii_key(&key, "remote_write") {
                        assign_null_noop(&mut report.remote_write, &mut access)?;
                    } else if equal_fold_ascii_key(&key, "cannot_claim") {
                        report.cannot_claim = access.next_value::<Option<Vec<String>>>()?;
                    } else if equal_fold_ascii_key(&key, "error") {
                        assign_optional_string_null_noop(&mut report.error, &mut access)?;
                    } else {
                        return Err(de::Error::unknown_field(
                            &key,
                            &[
                                "stage",
                                "store",
                                "dist_root",
                                "connected_root",
                                "expected_branch",
                                "current_branch",
                                "parent_commit",
                                "readback_base",
                                "artifact_commit",
                                "artifact_root_sha256",
                                "source_commit",
                                "outcome",
                                "lineage_commit",
                                "deploy_commit",
                                "merge_command",
                                "conflict_paths",
                                "conflict_paths_withheld",
                                "readback_paths",
                                "readback_paths_withheld",
                                "continue_command",
                                "abort_command",
                                "remote_write",
                                "cannot_claim",
                                "error",
                            ],
                        ));
                    }
                }
                Ok(report)
            }
        }

        deserializer.deserialize_map(LineageReportVisitor)
    }
}

struct NullNoop<Value>(Option<Value>);

impl<'de, Value> Deserialize<'de> for NullNoop<Value>
where
    Value: Deserialize<'de>,
{
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        Option::<Value>::deserialize(deserializer).map(Self)
    }
}

fn assign_null_noop<'de, Value, Access>(
    target: &mut Value,
    access: &mut Access,
) -> Result<(), Access::Error>
where
    Value: Deserialize<'de>,
    Access: MapAccess<'de>,
{
    if let Some(value) = access.next_value::<NullNoop<Value>>()?.0 {
        *target = value;
    }
    Ok(())
}

fn assign_optional_string_null_noop<'de, Access>(
    target: &mut Option<String>,
    access: &mut Access,
) -> Result<(), Access::Error>
where
    Access: MapAccess<'de>,
{
    if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
        *target = Some(value);
    }
    Ok(())
}

fn assign_optional_bool_null_noop<'de, Access>(
    target: &mut Option<bool>,
    access: &mut Access,
) -> Result<(), Access::Error>
where
    Access: MapAccess<'de>,
{
    if let Some(value) = access.next_value::<NullNoop<bool>>()?.0 {
        *target = Some(value);
    }
    Ok(())
}

fn safe_store_projection(value: &str) -> String {
    if safe_segment(value) {
        value.to_owned()
    } else {
        String::new()
    }
}

fn safe_sha_projection(value: &str) -> String {
    if full_sha(value) {
        value.to_owned()
    } else {
        String::new()
    }
}

fn safe_sha256_projection(value: &str) -> String {
    if full_sha256(value) {
        value.to_owned()
    } else {
        String::new()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeployArtifactEvidence {
    pub output_root: String,
    pub artifact_root_sha256: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DeployPlanRunState {
    pub status: String,
    pub source_commit: String,
    pub source_worktree_dirty: bool,
    pub source_detached: bool,
}

#[derive(Clone, Debug)]
pub struct LineageRunResult {
    pub report: LineageReport,
    pub error: Option<DeployError>,
}

impl LineageRunResult {
    pub fn success(report: LineageReport) -> Self {
        Self {
            report,
            error: None,
        }
    }

    pub fn failure(mut report: LineageReport, error: DeployError) -> Self {
        report.error = Some(error.to_string());
        Self {
            report,
            error: Some(error),
        }
    }
}

pub trait DirectLineageBoundary {
    fn read_evidence(
        &mut self,
        root: &Path,
        store: &str,
        evidence_path: &Path,
    ) -> Result<DeployArtifactEvidence, DeployError>;

    fn validate_report(
        &mut self,
        root: &Path,
        evidence: &DeployArtifactEvidence,
    ) -> Result<(), DeployError>;

    fn load_deploy_plan_run(
        &mut self,
        root: &Path,
        store: &str,
        run_id: &str,
    ) -> Result<DeployPlanRunState, DeployError>;

    fn run_lineage(&mut self, options: LineageOptions) -> LineageRunResult;
}

pub fn execute_direct_lineage(
    arguments: &LineageArguments,
    boundary: &mut impl DirectLineageBoundary,
) -> LineageRunResult {
    let early_report = LineageReport::early(arguments);
    let evidence = boundary.read_evidence(
        &arguments.root,
        &arguments.store,
        &arguments.artifact_evidence,
    );
    let mut operation_error = evidence.as_ref().err().cloned();
    if let Ok(evidence) = evidence.as_ref()
        && let Err(error) = boundary.validate_report(&arguments.root, evidence)
    {
        operation_error = Some(error);
    }

    let loaded =
        boundary.load_deploy_plan_run(&arguments.root, &arguments.store, &arguments.run_id);
    if operation_error.is_none()
        && let Err(error) = loaded.as_ref()
    {
        operation_error = Some(error.clone());
    }

    if operation_error.is_none()
        && let Ok(state) = loaded.as_ref()
        && (state.status != "succeeded" || state.source_worktree_dirty || state.source_detached)
    {
        operation_error = Some(DeployError::new(
            "deploy artifact runtime is not succeeded, clean, and attached",
        ));
    }

    if operation_error.is_none() {
        let evidence = evidence
            .as_ref()
            .expect("evidence is present after its gate");
        let reported = rooted_absolute(&arguments.root, Path::new(&evidence.output_root));
        let requested = rooted_absolute(&arguments.root, &arguments.dist);
        if reported.is_err() || requested.is_err() || reported.ok() != requested.ok() {
            operation_error = Some(DeployError::new(
                "deploy artifact output root does not match requested dist",
            ));
        }
    }

    if let Some(error) = operation_error {
        return LineageRunResult::failure(early_report, error);
    }

    let evidence = evidence.expect("evidence is present after its gate");
    let state = loaded.expect("runtime is present after its gate");
    let dist_root = rooted_absolute(&arguments.root, &arguments.dist)
        .expect("dist root was resolved by the parity gate");
    boundary.run_lineage(LineageOptions {
        store: arguments.store.clone(),
        source_root: arguments.root.clone(),
        dist_root,
        connected_root: arguments.connected_root.clone(),
        expected_branch: arguments.expected_branch.clone(),
        expected_parent: arguments.expected_parent.clone(),
        readback_base: arguments.readback_base.clone(),
        source_commit: state.source_commit,
        artifact_root_sha256: evidence.artifact_root_sha256,
    })
}

#[derive(Debug)]
pub struct DeployLineageOutput {
    pub report: LineageReport,
    pub trace: RuntimeTrace,
    pub machine_json: String,
    pub json_requested: bool,
    pub result_error: Option<DeployError>,
}

#[derive(Default)]
struct ProductionDirectLineageBoundary {
    report: Option<DeployArtifactReport>,
}

impl DirectLineageBoundary for ProductionDirectLineageBoundary {
    fn read_evidence(
        &mut self,
        root: &Path,
        store: &str,
        evidence_path: &Path,
    ) -> Result<DeployArtifactEvidence, DeployError> {
        let report = read_evidence(root, store, evidence_path)?;
        let evidence = DeployArtifactEvidence {
            output_root: report.output_root.clone(),
            artifact_root_sha256: report.artifact_root_sha256.clone(),
        };
        self.report = Some(report);
        Ok(evidence)
    }

    fn validate_report(
        &mut self,
        root: &Path,
        evidence: &DeployArtifactEvidence,
    ) -> Result<(), DeployError> {
        let report = self
            .report
            .as_ref()
            .ok_or_else(|| DeployError::new("deploy artifact evidence report is unavailable"))?;
        if report.output_root != evidence.output_root
            || report.artifact_root_sha256 != evidence.artifact_root_sha256
        {
            return Err(DeployError::new(
                "deploy artifact evidence projection changed before validation",
            ));
        }
        validate_report(root, report)
    }

    fn load_deploy_plan_run(
        &mut self,
        root: &Path,
        store: &str,
        run_id: &str,
    ) -> Result<DeployPlanRunState, DeployError> {
        let run = Run::load(root, "deploy-plan", store, run_id).map_err(display_error)?;
        Ok(DeployPlanRunState {
            status: run.status().to_owned(),
            source_commit: run.source_commit().to_owned(),
            source_worktree_dirty: run.source_worktree_dirty(),
            source_detached: run.source_detached(),
        })
    }

    fn run_lineage(&mut self, options: LineageOptions) -> LineageRunResult {
        run_lineage(options)
    }
}

pub fn run_deploy_lineage_arguments(
    arguments: Vec<OsString>,
) -> Result<DeployLineageOutput, DeployError> {
    let arguments = parse_deploy_lineage_arguments(arguments).map_err(display_error)?;
    let begun = begin_runtime(BeginRunOptions {
        root: arguments.root.clone(),
        capability: CAPABILITY.to_owned(),
        store_id: arguments.store.clone(),
        run_id: arguments.run_id.clone(),
        remote_write: false,
    })
    .map_err(display_error)?;
    let mut runtime = begun.run;
    let runtime_claims = with_runtime_path_limitation(begun.provenance.cannot_claim);
    let mut boundary = ProductionDirectLineageBoundary::default();
    let operation = execute_direct_lineage(&arguments, &mut boundary);
    let cannot_claim = lineage_finish_cannot_claim(runtime_claims, &operation.report);
    let (trace, machine_json, result_error) = finalize_machine_output(
        &mut runtime,
        CAPABILITY,
        &arguments.store,
        REPORT_NAME,
        &operation.report,
        operation.error.as_ref(),
        cannot_claim,
    );
    Ok(DeployLineageOutput {
        report: operation.report,
        trace,
        machine_json,
        json_requested: arguments.json,
        result_error,
    })
}

pub fn render_deploy_lineage_human(output: &DeployLineageOutput) -> String {
    format!(
        "deploy lineage for {}: outcome={} artifact_commit={} deploy_commit={} remote_write=false\nruntime run: {}\n",
        output.report.store,
        output.report.outcome.map_or("", |outcome| match outcome {
            LineageOutcome::Merged => "merged",
            LineageOutcome::Reused => "reused",
        }),
        output.report.artifact_commit.as_deref().unwrap_or_default(),
        output.report.deploy_commit.as_deref().unwrap_or_default(),
        output.trace.run_root,
    )
}

fn rooted_absolute(root: &Path, path: &Path) -> Result<PathBuf, std::io::Error> {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let candidate = if candidate.is_absolute() {
        candidate
    } else {
        std::env::current_dir()?.join(candidate)
    };
    Ok(lexically_clean(candidate))
}

fn lexically_clean(path: PathBuf) -> PathBuf {
    let mut cleaned = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                cleaned.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                cleaned.push(component.as_os_str());
            }
        }
    }
    cleaned
}

const ARTIFACT_NAMESPACE: &str = "Shopify-Theme-Composer-Artifact-";
const ARTIFACT_VERSION_KEY: &str = "Shopify-Theme-Composer-Artifact-Lineage-Version";
const ARTIFACT_STORE_KEY: &str = "Shopify-Theme-Composer-Artifact-Store";
const ARTIFACT_SOURCE_KEY: &str = "Shopify-Theme-Composer-Artifact-Source";
const ARTIFACT_ROOT_KEY: &str = "Shopify-Theme-Composer-Artifact-Root-SHA256";
const ARTIFACT_KEYS: &[&str] = &[
    ARTIFACT_VERSION_KEY,
    ARTIFACT_STORE_KEY,
    ARTIFACT_SOURCE_KEY,
    ARTIFACT_ROOT_KEY,
];

const DEPLOY_NAMESPACE: &str = "Shopify-Theme-Composer-Deploy-Lineage-";
const DEPLOY_VERSION_KEY: &str = "Shopify-Theme-Composer-Deploy-Lineage-Version";
const DEPLOY_STORE_KEY: &str = "Shopify-Theme-Composer-Deploy-Lineage-Store";
const DEPLOY_BRANCH_KEY: &str = "Shopify-Theme-Composer-Deploy-Lineage-Branch";
const DEPLOY_ARTIFACT_KEY: &str = "Shopify-Theme-Composer-Deploy-Lineage-Artifact";
const DEPLOY_ROOT_KEY: &str = "Shopify-Theme-Composer-Deploy-Lineage-Artifact-Root-SHA256";
const DEPLOY_SOURCE_KEY: &str = "Shopify-Theme-Composer-Deploy-Lineage-Source";
const DEPLOY_BOOTSTRAP_KEY: &str = "Shopify-Theme-Composer-Deploy-Lineage-Bootstrap";
const DEPLOY_KEYS: &[&str] = &[
    DEPLOY_VERSION_KEY,
    DEPLOY_STORE_KEY,
    DEPLOY_BRANCH_KEY,
    DEPLOY_ARTIFACT_KEY,
    DEPLOY_ROOT_KEY,
    DEPLOY_SOURCE_KEY,
    DEPLOY_BOOTSTRAP_KEY,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GitFamily {
    Output,
    CombinedOutput,
}

#[derive(Clone, Debug)]
struct GitCall {
    root: PathBuf,
    arguments: Vec<OsString>,
    environment: Vec<OsString>,
    stdin: Option<Vec<u8>>,
    family: GitFamily,
    context: Option<SyncProcessContext>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct GitProcessError {
    context: &'static str,
    exit_code: Option<i32>,
    captured_output: Vec<u8>,
}

impl GitProcessError {
    fn start() -> Self {
        Self {
            context: "Git process start failed",
            exit_code: None,
            captured_output: Vec::new(),
        }
    }

    fn exit(exit_code: Option<i32>, captured_output: Vec<u8>) -> Self {
        Self {
            context: "Git process failed",
            exit_code,
            captured_output,
        }
    }

    fn cancelled() -> Self {
        Self {
            context: "Git process cancelled",
            exit_code: None,
            captured_output: Vec::new(),
        }
    }
}

impl fmt::Display for GitProcessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.exit_code {
            Some(code) => write!(formatter, "{} with status {code}", self.context),
            None => formatter.write_str(self.context),
        }
    }
}

trait GitRunner {
    fn run(&mut self, call: GitCall) -> Result<Vec<u8>, GitProcessError>;
}

#[derive(Default)]
struct SystemGitRunner;

impl GitRunner for SystemGitRunner {
    fn run(&mut self, call: GitCall) -> Result<Vec<u8>, GitProcessError> {
        if call
            .context
            .as_ref()
            .is_some_and(SyncProcessContext::is_cancelled)
        {
            return Err(GitProcessError::cancelled());
        }
        let mut command = Command::new("git");
        command.arg("-C").arg(&call.root).args(&call.arguments);
        command.env_clear();
        for entry in &call.environment {
            if let Some((key, value)) = split_environment_entry(entry) {
                command.env(key, value);
            }
        }
        if call.stdin.is_some() {
            command.stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        match call.family {
            GitFamily::Output => {
                if let Some(context) = call.context.as_ref() {
                    return run_system_git_output_with_context(command, call.stdin, context, false);
                }
                command.stdout(Stdio::piped()).stderr(Stdio::piped());
                let mut child = command.spawn().map_err(|_| GitProcessError::start())?;
                let stdin_writer = start_stdin_writer(&mut child, call.stdin)?;
                let output = child
                    .wait_with_output()
                    .map_err(|_| GitProcessError::start())?;
                finish_stdin_writer(stdin_writer)?;
                if output.status.success() {
                    Ok(output.stdout)
                } else {
                    let mut captured = output.stdout;
                    captured.extend_from_slice(&output.stderr);
                    Err(GitProcessError::exit(output.status.code(), captured))
                }
            }
            GitFamily::CombinedOutput => {
                run_system_git_combined(command, call.stdin, call.context.as_ref())
            }
        }
    }
}

fn run_system_git_output_with_context(
    mut command: Command,
    input: Option<Vec<u8>>,
    context: &SyncProcessContext,
    include_stderr_on_success: bool,
) -> Result<Vec<u8>, GitProcessError> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|_| GitProcessError::start())?;
    let stdin_writer = start_stdin_writer(&mut child, input)?;
    let mut stdout = child.stdout.take().ok_or_else(GitProcessError::start)?;
    let mut stderr = child.stderr.take().ok_or_else(GitProcessError::start)?;
    let stdout_reader = std::thread::spawn(move || {
        let mut captured = Vec::new();
        stdout.read_to_end(&mut captured).map(|_| captured)
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut captured = Vec::new();
        stderr.read_to_end(&mut captured).map(|_| captured)
    });
    let status = wait_system_git_child(&mut child, context);
    let stdin_result = finish_stdin_writer(stdin_writer);
    let stdout = finish_capture_reader(stdout_reader);
    let stderr = finish_capture_reader(stderr_reader);
    let status = status?;
    stdin_result?;
    let mut captured = stdout?;
    let stderr = stderr?;
    if include_stderr_on_success || !status.success() {
        captured.extend_from_slice(&stderr);
    }
    if status.success() {
        Ok(captured)
    } else {
        Err(GitProcessError::exit(status.code(), captured))
    }
}

fn finish_capture_reader(
    reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>,
) -> Result<Vec<u8>, GitProcessError> {
    reader
        .join()
        .map_err(|_| GitProcessError::start())?
        .map_err(|_| GitProcessError::start())
}

fn wait_system_git_child(
    child: &mut std::process::Child,
    context: &SyncProcessContext,
) -> Result<std::process::ExitStatus, GitProcessError> {
    loop {
        if context.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(GitProcessError::cancelled());
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(_) => return Err(GitProcessError::start()),
        }
    }
}

type StdinWriter = Option<std::thread::JoinHandle<std::io::Result<()>>>;

fn start_stdin_writer(
    child: &mut std::process::Child,
    input: Option<Vec<u8>>,
) -> Result<StdinWriter, GitProcessError> {
    let Some(input) = input else {
        return Ok(None);
    };
    let mut stdin = child.stdin.take().ok_or_else(GitProcessError::start)?;
    Ok(Some(std::thread::spawn(move || stdin.write_all(&input))))
}

fn finish_stdin_writer(writer: StdinWriter) -> Result<(), GitProcessError> {
    match writer {
        Some(writer) => writer
            .join()
            .map_err(|_| GitProcessError::start())?
            .map_err(|_| GitProcessError::start()),
        None => Ok(()),
    }
}

#[cfg(unix)]
fn run_system_git_combined(
    mut command: Command,
    input: Option<Vec<u8>>,
    context: Option<&SyncProcessContext>,
) -> Result<Vec<u8>, GitProcessError> {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let (mut reader, stdout_writer) = UnixStream::pair().map_err(|_| GitProcessError::start())?;
    let stderr_writer = stdout_writer
        .try_clone()
        .map_err(|_| GitProcessError::start())?;
    let stdout_writer: OwnedFd = stdout_writer.into();
    let stderr_writer: OwnedFd = stderr_writer.into();
    command
        .stdout(Stdio::from(stdout_writer))
        .stderr(Stdio::from(stderr_writer));
    let mut child = command.spawn().map_err(|_| GitProcessError::start())?;
    drop(command);
    let stdin_writer = start_stdin_writer(&mut child, input)?;
    let reader = std::thread::spawn(move || {
        let mut captured = Vec::new();
        reader.read_to_end(&mut captured).map(|_| captured)
    });
    let status = match context {
        Some(context) => wait_system_git_child(&mut child, context),
        None => child.wait().map_err(|_| GitProcessError::start()),
    };
    let stdin_result = finish_stdin_writer(stdin_writer);
    let captured = reader
        .join()
        .map_err(|_| GitProcessError::start())?
        .map_err(|_| GitProcessError::start())?;
    let status = status?;
    stdin_result?;
    if status.success() {
        Ok(captured)
    } else {
        Err(GitProcessError::exit(status.code(), captured))
    }
}

#[cfg(not(unix))]
fn run_system_git_combined(
    mut command: Command,
    input: Option<Vec<u8>>,
    context: Option<&SyncProcessContext>,
) -> Result<Vec<u8>, GitProcessError> {
    if let Some(context) = context {
        return run_system_git_output_with_context(command, input, context, true);
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|_| GitProcessError::start())?;
    let stdin_writer = start_stdin_writer(&mut child, input)?;
    let output = child
        .wait_with_output()
        .map_err(|_| GitProcessError::start())?;
    finish_stdin_writer(stdin_writer)?;
    let mut captured = output.stdout;
    captured.extend_from_slice(&output.stderr);
    if output.status.success() {
        Ok(captured)
    } else {
        Err(GitProcessError::exit(output.status.code(), captured))
    }
}

struct GitSession<Runner> {
    runner: Runner,
    parent_environment: Vec<OsString>,
    context: Option<SyncProcessContext>,
}

impl<Runner> GitSession<Runner> {
    fn new(runner: Runner, parent_environment: Vec<OsString>) -> Self {
        Self {
            runner,
            parent_environment,
            context: None,
        }
    }

    fn with_context(
        runner: Runner,
        parent_environment: Vec<OsString>,
        context: &SyncProcessContext,
    ) -> Self {
        Self {
            runner,
            parent_environment,
            context: Some(context.clone()),
        }
    }
}

fn run_git_output<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    arguments: impl IntoIterator<Item = OsString>,
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>, DeployError> {
    session
        .runner
        .run(GitCall {
            root: root.to_path_buf(),
            arguments: arguments.into_iter().collect(),
            environment: session.parent_environment.clone(),
            stdin: stdin.map(<[u8]>::to_vec),
            family: GitFamily::Output,
            context: session.context.clone(),
        })
        .map_err(|error| DeployError::with_exit_code(error.to_string(), error.exit_code))
}

fn run_git_output_with_environment<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    arguments: impl IntoIterator<Item = OsString>,
    environment: Vec<OsString>,
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>, DeployError> {
    session
        .runner
        .run(GitCall {
            root: root.to_path_buf(),
            arguments: arguments.into_iter().collect(),
            environment,
            stdin: stdin.map(<[u8]>::to_vec),
            family: GitFamily::Output,
            context: session.context.clone(),
        })
        .map_err(|error| DeployError::with_exit_code(error.to_string(), error.exit_code))
}

fn run_git_combined<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<Vec<u8>, DeployError> {
    let mut environment = session.parent_environment.clone();
    environment.extend([
        OsString::from("GIT_MERGE_AUTOEDIT=no"),
        OsString::from("GIT_EDITOR=true"),
        OsString::from("GIT_SEQUENCE_EDITOR=true"),
    ]);
    session
        .runner
        .run(GitCall {
            root: root.to_path_buf(),
            arguments: arguments.into_iter().collect(),
            environment,
            stdin: None,
            family: GitFamily::CombinedOutput,
            context: session.context.clone(),
        })
        .map_err(|error| DeployError::with_exit_code(error.to_string(), error.exit_code))
}

fn run_git_workflow_combined<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<Vec<u8>, DeployError> {
    session
        .runner
        .run(GitCall {
            root: root.to_path_buf(),
            arguments: arguments.into_iter().collect(),
            environment: session.parent_environment.clone(),
            stdin: None,
            family: GitFamily::CombinedOutput,
            context: session.context.clone(),
        })
        .map_err(|error| DeployError::with_exit_code(error.to_string(), error.exit_code))
}

fn run_git_workflow_combined_with_input<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    arguments: impl IntoIterator<Item = OsString>,
    input: &[u8],
) -> Result<Vec<u8>, DeployError> {
    session
        .runner
        .run(GitCall {
            root: root.to_path_buf(),
            arguments: arguments.into_iter().collect(),
            environment: session.parent_environment.clone(),
            stdin: Some(input.to_vec()),
            family: GitFamily::CombinedOutput,
            context: session.context.clone(),
        })
        .map_err(|error| DeployError::with_exit_code(error.to_string(), error.exit_code))
}

fn parent_environment() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(key, value)| join_environment_entry(&key, &value))
        .collect()
}

#[cfg(unix)]
fn join_environment_entry(key: &OsStr, value: &OsStr) -> OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let mut joined = key.as_bytes().to_vec();
    joined.push(b'=');
    joined.extend_from_slice(value.as_bytes());
    OsString::from_vec(joined)
}

#[cfg(not(unix))]
fn join_environment_entry(key: &OsStr, value: &OsStr) -> OsString {
    OsString::from(format!(
        "{}={}",
        key.to_string_lossy(),
        value.to_string_lossy()
    ))
}

#[cfg(unix)]
fn split_environment_entry(entry: &OsStr) -> Option<(OsString, OsString)> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let bytes = entry.as_bytes();
    let separator = bytes.iter().position(|byte| *byte == b'=')?;
    Some((
        OsString::from_vec(bytes[..separator].to_vec()),
        OsString::from_vec(bytes[separator + 1..].to_vec()),
    ))
}

#[cfg(not(unix))]
fn split_environment_entry(entry: &OsStr) -> Option<(OsString, OsString)> {
    let entry = entry.to_string_lossy();
    let (key, value) = entry.split_once('=')?;
    Some((OsString::from(key), OsString::from(value)))
}

#[derive(Debug)]
struct ParsedTrailers {
    values: HashMap<String, String>,
    declared: bool,
}

fn parse_namespaced_trailers<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    message: &[u8],
    namespace: &str,
    known: &[&str],
) -> Result<ParsedTrailers, DeployError> {
    let output = run_git_output(
        session,
        root,
        [
            OsString::from("interpret-trailers"),
            OsString::from("--parse"),
        ],
        Some(message),
    )?;
    let output = String::from_utf8_lossy(&output);
    let mut values = HashMap::new();
    let mut declared = false;
    for raw in trim_space(&output).split('\n') {
        if raw.is_empty() {
            continue;
        }
        let Some((key, value)) = raw.split_once(':') else {
            continue;
        };
        let key = trim_space(key);
        let value = trim_space(value);
        if !key.starts_with(namespace) {
            continue;
        }
        declared = true;
        if !known.contains(&key) {
            return Err(DeployError::new(
                "governed lineage trailer key is unsupported",
            ));
        }
        if values.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(DeployError::new(
                "governed lineage trailer key is duplicated",
            ));
        }
    }
    if declared
        && known
            .iter()
            .any(|key| values.get(*key).is_none_or(String::is_empty))
    {
        return Err(DeployError::new(
            "governed lineage trailer key is missing or empty",
        ));
    }
    Ok(ParsedTrailers { values, declared })
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RawThemeFile {
    path: Vec<u8>,
    bytes: Vec<u8>,
    mode: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct InspectedThemeTree {
    files: Vec<RawThemeFile>,
    tree: String,
    root_sha256: String,
}

fn read_theme_files_from_commit<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    commit: &str,
) -> Result<InspectedThemeTree, DeployError> {
    if !full_sha(commit) {
        return Err(DeployError::new("theme commit identity is invalid"));
    }
    let listing = run_git_output(
        session,
        root,
        [
            OsString::from("ls-tree"),
            OsString::from("-r"),
            OsString::from("-z"),
            OsString::from("--full-tree"),
            OsString::from(commit),
        ],
        None,
    )?;
    let mut files = Vec::new();
    for record in listing
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let Some(separator) = record.iter().position(|byte| *byte == b'\t') else {
            return Err(DeployError::new("Git theme tree record is invalid"));
        };
        let metadata = std::str::from_utf8(&record[..separator])
            .map_err(|_| DeployError::new("Git theme tree metadata is invalid"))?;
        let fields = unicode_fields(metadata);
        if fields.len() != 3
            || fields[1] != "blob"
            || !matches!(fields[0], "100644" | "100755")
            || !full_sha(fields[2])
        {
            return Err(DeployError::new("Git theme tree metadata is invalid"));
        }
        let path = record[separator + 1..].to_vec();
        if !canonical_raw_theme_path(&path) {
            return Err(DeployError::new("Git theme path is noncanonical"));
        }
        let bytes = run_git_output(
            session,
            root,
            [
                OsString::from("cat-file"),
                OsString::from("blob"),
                OsString::from(fields[2]),
            ],
            None,
        )?;
        files.push(RawThemeFile {
            path,
            bytes,
            mode: if fields[0] == "100755" {
                0o100755
            } else {
                0o100644
            },
        });
    }
    if files.is_empty() {
        return Err(DeployError::new("Git theme tree is empty"));
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    validate_theme_json_files(&files)?;
    let root_sha256 = raw_theme_root_hash(&files)?;
    let tree_output = run_git_output(
        session,
        root,
        [
            OsString::from("rev-parse"),
            OsString::from(format!("{commit}^{{tree}}")),
        ],
        None,
    )?;
    let tree = trim_go_output(&tree_output);
    if !full_sha(&tree) {
        return Err(DeployError::new("Git theme tree identity is invalid"));
    }
    Ok(InspectedThemeTree {
        files,
        tree,
        root_sha256,
    })
}

fn unicode_fields(value: &str) -> Vec<&str> {
    value
        .split(is_space)
        .filter(|field| !field.is_empty())
        .collect()
}

fn trim_go_output(value: &[u8]) -> String {
    trim_space(&String::from_utf8_lossy(value)).to_owned()
}

fn full_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn full_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && trim_space(value) == value
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn canonical_raw_theme_path(path: &[u8]) -> bool {
    if path.is_empty() || path.starts_with(b"/") {
        return false;
    }
    let segments = path.split(|byte| *byte == b'/').collect::<Vec<_>>();
    if segments.len() < 2
        || segments
            .iter()
            .any(|segment| segment.is_empty() || *segment == b"." || *segment == b"..")
    {
        return false;
    }
    matches!(
        segments[0],
        b"assets"
            | b"blocks"
            | b"config"
            | b"layout"
            | b"locales"
            | b"sections"
            | b"snippets"
            | b"templates"
    )
}

fn validate_theme_json_files(files: &[RawThemeFile]) -> Result<(), DeployError> {
    for file in files {
        if raw_extension_equal_fold_json(&file.path) {
            validate_strict_json(&file.bytes)?;
        }
    }
    Ok(())
}

fn raw_extension_equal_fold_json(path: &[u8]) -> bool {
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
    let Some(dot) = name.iter().rposition(|byte| *byte == b'.') else {
        return false;
    };
    let Ok(extension) = std::str::from_utf8(&name[dot + 1..]) else {
        return false;
    };
    equal_fold_ascii_key(extension, "json")
}

fn validate_strict_json(bytes: &[u8]) -> Result<(), DeployError> {
    let body = strict_json_body(bytes)?;
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    StrictJsonSeed
        .deserialize(&mut deserializer)
        .and_then(|()| deserializer.end())
        .map_err(|_| DeployError::new("theme JSON is invalid"))
}

fn strict_json_body(bytes: &[u8]) -> Result<&[u8], DeployError> {
    const HYPHEN_MARKER: &[u8] = b"------------------------------------------------------------";
    const GENERATED_MARKER: &[u8] = b"IMPORTANT: The contents of this file are auto-generated.";

    let trimmed = trim_leading_json_whitespace(bytes);
    if !trimmed.starts_with(b"/*") {
        return Ok(bytes);
    }
    let end = trimmed
        .windows(2)
        .position(|window| window == b"*/")
        .ok_or_else(|| DeployError::new("theme JSON is invalid"))?;
    let header = &trimmed[..end + 2];
    if !contains_bytes(header, HYPHEN_MARKER) || !contains_bytes(header, GENERATED_MARKER) {
        return Err(DeployError::new("theme JSON is invalid"));
    }
    Ok(trim_leading_json_whitespace(&trimmed[end + 2..]))
}

fn trim_leading_json_whitespace(mut bytes: &[u8]) -> &[u8] {
    while bytes
        .first()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
    {
        bytes = &bytes[1..];
    }
    bytes
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

struct StrictJsonSeed;

impl<'de> DeserializeSeed<'de> for StrictJsonSeed {
    type Value = ();

    fn deserialize<DeserializerType>(
        self,
        deserializer: DeserializerType,
    ) -> Result<Self::Value, DeserializerType::Error>
    where
        DeserializerType: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictJsonVisitor)
    }
}

struct StrictJsonVisitor;

impl<'de> Visitor<'de> for StrictJsonVisitor {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a strict JSON value")
    }

    fn visit_bool<ErrorType>(self, _value: bool) -> Result<Self::Value, ErrorType> {
        Ok(())
    }

    fn visit_i64<ErrorType>(self, _value: i64) -> Result<Self::Value, ErrorType> {
        Ok(())
    }

    fn visit_u64<ErrorType>(self, _value: u64) -> Result<Self::Value, ErrorType> {
        Ok(())
    }

    fn visit_f64<ErrorType>(self, _value: f64) -> Result<Self::Value, ErrorType> {
        Ok(())
    }

    fn visit_str<ErrorType>(self, _value: &str) -> Result<Self::Value, ErrorType> {
        Ok(())
    }

    fn visit_none<ErrorType>(self) -> Result<Self::Value, ErrorType> {
        Ok(())
    }

    fn visit_unit<ErrorType>(self) -> Result<Self::Value, ErrorType> {
        Ok(())
    }

    fn visit_seq<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
    where
        Access: SeqAccess<'de>,
    {
        while access.next_element_seed(StrictJsonSeed)?.is_some() {}
        Ok(())
    }

    fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
    where
        Access: MapAccess<'de>,
    {
        let mut keys = HashSet::new();
        while let Some(key) = access.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(de::Error::custom("duplicate JSON object key"));
            }
            access.next_value_seed(StrictJsonSeed)?;
        }
        Ok(())
    }
}

fn raw_theme_root_hash(files: &[RawThemeFile]) -> Result<String, DeployError> {
    if files.is_empty() {
        return Err(DeployError::new("theme tree is empty"));
    }
    let mut seen = HashSet::<Vec<u8>>::new();
    let mut stream = Sha256::new();
    stream.update(b"theme-tree-sha256-v2\n");
    for file in files {
        if !canonical_raw_theme_path(&file.path)
            || !matches!(file.mode, 0o100644 | 0o100755)
            || !seen.insert(file.path.clone())
        {
            return Err(DeployError::new("theme tree entry is invalid"));
        }
        for separator in file
            .path
            .iter()
            .enumerate()
            .filter_map(|(index, byte)| (*byte == b'/').then_some(index))
        {
            if seen.contains(&file.path[..separator]) {
                return Err(DeployError::new("theme tree path prefix collides"));
            }
        }
        let digest = Sha256::digest(&file.bytes);
        stream.update(&file.path);
        stream.update(b"\0");
        stream.update(format!("{:o}", file.mode).as_bytes());
        stream.update(b"\0");
        stream.update(format!("{digest:x}").as_bytes());
        stream.update(b"\n");
    }
    Ok(format!("{:x}", stream.finalize()))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineageArtifact {
    pub commit: String,
    pub parent: Option<String>,
    pub tree: String,
    pub store: String,
    pub source: String,
    pub root_sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeployMerge {
    pub commit: String,
    pub first_parent: String,
    pub artifact: LineageArtifact,
    pub store: String,
    pub branch: String,
    pub source: String,
    pub bootstrap: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineageConsumerOptions {
    pub root: PathBuf,
    pub connected_root: PathBuf,
    pub store: String,
    pub run_id: String,
    pub dist_root: PathBuf,
    pub expected_branch: String,
    pub expected_parent: String,
    pub readback_base: String,
    pub source_commit: String,
    pub artifact_root_sha256: String,
}

pub trait LineageGovernanceBoundary {
    fn inspect_deploy_merge(
        &mut self,
        root: &Path,
        commit: &str,
    ) -> Result<Option<DeployMerge>, DeployError>;

    fn commit_parents(&mut self, root: &Path, commit: &str) -> Result<Vec<String>, DeployError>;

    fn first_parent_history(&mut self, root: &Path, head: &str)
    -> Result<Vec<String>, DeployError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LineageConsumerFailurePhase {
    RuntimeReportLoad,
    ReportDecode,
    ReportBinding,
    GovernedCommitValidation,
    ReadbackPathAuthority,
}

impl LineageConsumerFailurePhase {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::RuntimeReportLoad => "runtime-report-load",
            Self::ReportDecode => "report-decode",
            Self::ReportBinding => "report-binding",
            Self::GovernedCommitValidation => "governed-commit-validation",
            Self::ReadbackPathAuthority => "readback-path-authority",
        }
    }
}

pub(crate) struct LineageConsumerFailure {
    phase: LineageConsumerFailurePhase,
    error: DeployError,
}

impl LineageConsumerFailure {
    fn new(phase: LineageConsumerFailurePhase, error: DeployError) -> Self {
        Self { phase, error }
    }

    pub(crate) const fn phase(&self) -> LineageConsumerFailurePhase {
        self.phase
    }

    fn into_error(self) -> DeployError {
        self.error
    }
}

pub fn read_lineage_runtime_report(
    root: &Path,
    store: &str,
    run_id: &str,
) -> Result<LineageReport, DeployError> {
    read_lineage_runtime_report_with_hook(root, store, run_id, |_| {})
}

fn read_lineage_runtime_report_with_hook(
    root: &Path,
    store: &str,
    run_id: &str,
    after_artifact_validation: impl FnOnce(&Path),
) -> Result<LineageReport, DeployError> {
    read_lineage_runtime_report_staged_with_hook(root, store, run_id, after_artifact_validation)
        .map_err(LineageConsumerFailure::into_error)
}

pub(crate) fn read_lineage_runtime_report_staged(
    root: &Path,
    store: &str,
    run_id: &str,
) -> Result<LineageReport, LineageConsumerFailure> {
    read_lineage_runtime_report_staged_with_hook(root, store, run_id, |_| {})
}

fn read_lineage_runtime_report_staged_with_hook(
    root: &Path,
    store: &str,
    run_id: &str,
    after_artifact_validation: impl FnOnce(&Path),
) -> Result<LineageReport, LineageConsumerFailure> {
    let load = LineageConsumerFailurePhase::RuntimeReportLoad;
    let run = Run::load(root, CAPABILITY, store, run_id)
        .map_err(display_error)
        .map_err(|error| LineageConsumerFailure::new(load, error))?;
    if run.status() != "succeeded" || run.source_worktree_dirty() || run.source_detached() {
        return Err(LineageConsumerFailure::new(
            load,
            DeployError::new("deploy lineage runtime is not succeeded, clean, and attached"),
        ));
    }
    run.validate_artifacts()
        .map_err(display_error)
        .map_err(|error| LineageConsumerFailure::new(load, error))?;

    let report_path = format!("reports/{REPORT_NAME}");
    let report = run
        .artifacts()
        .iter()
        .find(|artifact| artifact.path() == report_path)
        .ok_or_else(|| {
            LineageConsumerFailure::new(
                load,
                DeployError::new("deploy lineage runtime report is not registered"),
            )
        })?;
    if report.role() != "report"
        || report.evidence_eligibility() != "feature-evidence"
        || report.sensitivity() != "passed"
        || report.content_type() != "application/json"
        || !full_sha256(report.sha256())
        || report.size_bytes() < 0
    {
        return Err(LineageConsumerFailure::new(
            load,
            DeployError::new("deploy lineage runtime report metadata is invalid"),
        ));
    }
    let final_report_path = run.path().join(&report_path);
    after_artifact_validation(&final_report_path);
    let bytes = fs::read(final_report_path).map_err(|_| {
        LineageConsumerFailure::new(load, DeployError::new("read deploy lineage runtime report"))
    })?;
    decode_lineage_report(&bytes).map_err(|error| {
        LineageConsumerFailure::new(LineageConsumerFailurePhase::ReportDecode, error)
    })
}

fn decode_lineage_report(bytes: &[u8]) -> Result<LineageReport, DeployError> {
    let decoded = String::from_utf8_lossy(bytes);
    let decoded = replace_lone_surrogate_escapes(&decoded);
    let mut deserializer = serde_json::Deserializer::from_str(&decoded);
    let report = LineageReport::deserialize(&mut deserializer)
        .map_err(|_| DeployError::new("decode deploy lineage runtime report"))?;
    deserializer
        .end()
        .map_err(|_| DeployError::new("decode deploy lineage runtime report"))?;
    Ok(report)
}

pub fn consume_lineage_runtime_report(
    options: &LineageConsumerOptions,
) -> Result<LineageReport, DeployError> {
    consume_lineage_runtime_report_staged(options).map_err(LineageConsumerFailure::into_error)
}

pub(crate) fn consume_lineage_runtime_report_staged(
    options: &LineageConsumerOptions,
) -> Result<LineageReport, LineageConsumerFailure> {
    let report =
        read_lineage_runtime_report_staged(&options.root, &options.store, &options.run_id)?;
    let mut boundary = SystemLineageGovernanceBoundary::default();
    validate_lineage_report_staged(options, report, &mut boundary)
}

pub fn validate_lineage_report(
    options: &LineageConsumerOptions,
    report: LineageReport,
    boundary: &mut impl LineageGovernanceBoundary,
) -> Result<LineageReport, DeployError> {
    validate_lineage_report_staged(options, report, boundary)
        .map_err(LineageConsumerFailure::into_error)
}

fn validate_lineage_report_staged(
    options: &LineageConsumerOptions,
    report: LineageReport,
    boundary: &mut impl LineageGovernanceBoundary,
) -> Result<LineageReport, LineageConsumerFailure> {
    let binding = LineageConsumerFailurePhase::ReportBinding;
    let governed = LineageConsumerFailurePhase::GovernedCommitValidation;
    let paths_phase = LineageConsumerFailurePhase::ReadbackPathAuthority;
    validate_lineage_consumer_options(options)
        .map_err(|error| LineageConsumerFailure::new(binding, error))?;
    let expected_dist = rooted_absolute(&options.root, &options.dist_root)
        .map_err(|_| DeployError::new("resolve expected lineage dist root"))
        .map_err(|error| LineageConsumerFailure::new(binding, error))?;
    let reported_dist = rooted_absolute(&options.root, Path::new(&report.dist_root))
        .map_err(|_| DeployError::new("resolve reported lineage dist root"))
        .map_err(|error| LineageConsumerFailure::new(binding, error))?;
    if report.store != options.store
        || reported_dist != expected_dist
        || report.current_branch != options.expected_branch
        || report.remote_write
        || report.artifact_root_sha256 != options.artifact_root_sha256
        || report.parent_commit != options.expected_parent
        || report.readback_base != options.readback_base
        || report.source_commit != options.source_commit
    {
        return Err(LineageConsumerFailure::new(
            binding,
            DeployError::new("deploy lineage report does not match the frozen workflow authority"),
        ));
    }

    let artifact_commit = report
        .artifact_commit
        .as_deref()
        .filter(|value| full_sha(value))
        .ok_or_else(|| {
            LineageConsumerFailure::new(
                binding,
                DeployError::new("deploy lineage artifact commit is invalid"),
            )
        })?;
    let lineage_commit = report
        .lineage_commit
        .as_deref()
        .filter(|value| full_sha(value))
        .ok_or_else(|| {
            LineageConsumerFailure::new(
                binding,
                DeployError::new("deploy lineage commit is invalid"),
            )
        })?;
    let deploy_commit = report
        .deploy_commit
        .as_deref()
        .filter(|value| full_sha(value))
        .ok_or_else(|| {
            LineageConsumerFailure::new(
                binding,
                DeployError::new("deploy lineage deploy commit is invalid"),
            )
        })?;
    let outcome = report.outcome.ok_or_else(|| {
        LineageConsumerFailure::new(
            binding,
            DeployError::new("deploy lineage outcome is absent"),
        )
    })?;

    let inspected = boundary
        .inspect_deploy_merge(&options.connected_root, lineage_commit)
        .map_err(|error| LineageConsumerFailure::new(governed, error))?
        .ok_or_else(|| {
            LineageConsumerFailure::new(
                governed,
                DeployError::new("deploy lineage commit is not governed"),
            )
        })?;
    if inspected.commit != lineage_commit
        || inspected.artifact.commit != artifact_commit
        || inspected.artifact.store != options.store
        || inspected.artifact.source != options.source_commit
        || inspected.artifact.root_sha256 != options.artifact_root_sha256
        || inspected.store != options.store
        || inspected.branch != options.expected_branch
        || inspected.source != options.source_commit
        || inspected.bootstrap
    {
        return Err(LineageConsumerFailure::new(
            governed,
            DeployError::new(
                "governed deploy lineage does not match the frozen workflow authority",
            ),
        ));
    }
    let parents = boundary
        .commit_parents(&options.connected_root, lineage_commit)
        .map_err(|error| LineageConsumerFailure::new(governed, error))?;
    if parents
        != [
            inspected.first_parent.clone(),
            inspected.artifact.commit.clone(),
        ]
    {
        return Err(LineageConsumerFailure::new(
            governed,
            DeployError::new("governed deploy lineage parent identities are invalid"),
        ));
    }

    match outcome {
        LineageOutcome::Merged => {
            if deploy_commit != lineage_commit || inspected.first_parent != options.expected_parent
            {
                return Err(LineageConsumerFailure::new(
                    governed,
                    DeployError::new("merged deploy lineage does not match its frozen parent"),
                ));
            }
        }
        LineageOutcome::Reused => {
            if deploy_commit != options.expected_parent {
                return Err(LineageConsumerFailure::new(
                    governed,
                    DeployError::new(
                        "reused deploy lineage does not preserve the frozen deploy parent",
                    ),
                ));
            }
            let history = boundary
                .first_parent_history(&options.connected_root, deploy_commit)
                .map_err(|error| LineageConsumerFailure::new(governed, error))?;
            if !history.iter().any(|commit| commit == lineage_commit) {
                return Err(LineageConsumerFailure::new(
                    governed,
                    DeployError::new(
                        "reused deploy lineage is absent from deploy first-parent history",
                    ),
                ));
            }
        }
    }

    let paths = report
        .readback_paths
        .as_ref()
        .filter(|paths| !paths.is_empty())
        .ok_or_else(|| {
            LineageConsumerFailure::new(
                paths_phase,
                DeployError::new("deploy lineage readback paths are empty"),
            )
        })?;
    if report.readback_paths_withheld == Some(true)
        || paths
            .iter()
            .any(|path| project_safe_theme_path(path.as_bytes()).as_deref() != Some(path.as_str()))
    {
        return Err(LineageConsumerFailure::new(
            paths_phase,
            DeployError::new("deploy lineage readback path authority is unsafe or incomplete"),
        ));
    }
    Ok(report)
}

fn validate_lineage_consumer_options(options: &LineageConsumerOptions) -> Result<(), DeployError> {
    if !safe_segment(&options.store)
        || trim_space(&options.expected_branch).is_empty()
        || !full_sha(&options.expected_parent)
        || !full_sha(&options.readback_base)
        || !full_sha(&options.source_commit)
        || !full_sha256(&options.artifact_root_sha256)
    {
        return Err(DeployError::new(
            "deploy lineage consumer authority is invalid",
        ));
    }
    Ok(())
}

struct SystemLineageGovernanceBoundary {
    session: GitSession<SystemGitRunner>,
}

pub(crate) struct WorkflowGitSession {
    session: GitSession<SystemGitRunner>,
}

impl Default for WorkflowGitSession {
    fn default() -> Self {
        Self {
            session: GitSession::new(SystemGitRunner, parent_environment()),
        }
    }
}

impl WorkflowGitSession {
    pub(crate) fn with_context(context: &SyncProcessContext) -> Self {
        Self {
            session: GitSession::with_context(SystemGitRunner, parent_environment(), context),
        }
    }

    pub(crate) fn run_combined(
        &mut self,
        root: &Path,
        arguments: impl IntoIterator<Item = OsString>,
    ) -> Result<Vec<u8>, DeployError> {
        run_git_workflow_combined(&mut self.session, root, arguments)
    }

    pub(crate) fn run_combined_with_input(
        &mut self,
        root: &Path,
        arguments: impl IntoIterator<Item = OsString>,
        input: &[u8],
    ) -> Result<Vec<u8>, DeployError> {
        run_git_workflow_combined_with_input(&mut self.session, root, arguments, input)
    }
}

impl Default for SystemLineageGovernanceBoundary {
    fn default() -> Self {
        Self {
            session: GitSession::new(SystemGitRunner, parent_environment()),
        }
    }
}

impl LineageGovernanceBoundary for SystemLineageGovernanceBoundary {
    fn inspect_deploy_merge(
        &mut self,
        root: &Path,
        commit: &str,
    ) -> Result<Option<DeployMerge>, DeployError> {
        let mut inspector = Inspector::new(root, &mut self.session);
        let (lineage, _declared) = inspector.inspect_deploy_merge(commit)?;
        Ok(lineage)
    }

    fn commit_parents(&mut self, root: &Path, commit: &str) -> Result<Vec<String>, DeployError> {
        commit_parents(&mut self.session, root, commit)
    }

    fn first_parent_history(
        &mut self,
        root: &Path,
        head: &str,
    ) -> Result<Vec<String>, DeployError> {
        if !full_sha(head) {
            return Err(DeployError::new(
                "deploy first-parent history identity is invalid",
            ));
        }
        let output = run_git_workflow_combined(
            &mut self.session,
            root,
            [
                OsString::from("rev-list"),
                OsString::from("--first-parent"),
                OsString::from(head),
            ],
        )?;
        let output = trim_go_output(&output);
        let commits = unicode_fields(&output)
            .into_iter()
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        if commits.iter().any(|commit| !full_sha(commit)) {
            return Err(DeployError::new(
                "deploy first-parent history identity is invalid",
            ));
        }
        Ok(commits)
    }
}

#[derive(Clone)]
struct CachedArtifact {
    artifact: Option<LineageArtifact>,
    declared: bool,
    error: Option<DeployError>,
}

struct Inspector<'session, Runner> {
    root: PathBuf,
    session: &'session mut GitSession<Runner>,
    artifacts: HashMap<String, CachedArtifact>,
}

pub(crate) struct ReusableLineageInspector {
    root: PathBuf,
    session: GitSession<SystemGitRunner>,
    artifacts: HashMap<String, CachedArtifact>,
}

impl ReusableLineageInspector {
    pub(crate) fn new_with_context(root: &Path, context: &SyncProcessContext) -> Self {
        Self {
            root: root.to_path_buf(),
            session: GitSession::with_context(SystemGitRunner, parent_environment(), context),
            artifacts: HashMap::new(),
        }
    }

    pub(crate) fn inspect_deploy_merge(
        &mut self,
        commit: &str,
    ) -> Result<Option<DeployMerge>, DeployError> {
        let mut inspector = Inspector {
            root: self.root.clone(),
            session: &mut self.session,
            artifacts: std::mem::take(&mut self.artifacts),
        };
        let result = inspector.inspect_deploy_merge(commit);
        self.artifacts = inspector.artifacts;
        result.map(|(lineage, _declared)| lineage)
    }
}

impl<'session, Runner: GitRunner> Inspector<'session, Runner> {
    fn new(root: &Path, session: &'session mut GitSession<Runner>) -> Self {
        Self {
            root: root.to_path_buf(),
            session,
            artifacts: HashMap::new(),
        }
    }

    fn inspect_artifact(
        &mut self,
        commit: &str,
    ) -> Result<(Option<LineageArtifact>, bool), DeployError> {
        if let Some(cached) = self.artifacts.get(commit) {
            if let Some(error) = cached.error.clone() {
                return Err(error);
            }
            return Ok((cached.artifact.clone(), cached.declared));
        }
        let result = self.inspect_artifact_uncached(commit);
        let cached = match &result {
            Ok((artifact, declared)) => CachedArtifact {
                artifact: artifact.clone(),
                declared: *declared,
                error: None,
            },
            Err(error) => CachedArtifact {
                artifact: None,
                declared: true,
                error: Some(error.clone()),
            },
        };
        self.artifacts.insert(commit.to_owned(), cached);
        result
    }

    fn inspect_artifact_uncached(
        &mut self,
        commit: &str,
    ) -> Result<(Option<LineageArtifact>, bool), DeployError> {
        if !full_sha(commit) {
            return Err(DeployError::new("artifact commit identity is invalid"));
        }
        let message = run_git_output(
            self.session,
            &self.root,
            [
                OsString::from("show"),
                OsString::from("-s"),
                OsString::from("--format=%B"),
                OsString::from(commit),
            ],
            None,
        )?;
        let trailers = parse_namespaced_trailers(
            self.session,
            &self.root,
            &message,
            ARTIFACT_NAMESPACE,
            ARTIFACT_KEYS,
        )?;
        if !trailers.declared {
            return Ok((None, false));
        }
        if trailers.values[ARTIFACT_VERSION_KEY] != "1" {
            return Err(DeployError::new("artifact lineage version is unsupported"));
        }
        let store = trailers.values[ARTIFACT_STORE_KEY].clone();
        let source = trailers.values[ARTIFACT_SOURCE_KEY].clone();
        let root_sha256 = trailers.values[ARTIFACT_ROOT_KEY].clone();
        if !safe_segment(&store) || !full_sha(&source) || !full_sha256(&root_sha256) {
            return Err(DeployError::new("artifact lineage identity is invalid"));
        }
        let parents = commit_parents(self.session, &self.root, commit)?;
        if parents.len() > 1 {
            return Err(DeployError::new("artifact lineage has too many parents"));
        }
        let parent = parents.first().cloned();
        if let Some(parent) = parent.as_deref() {
            let (previous, declared) = self.inspect_artifact(parent)?;
            let previous = previous
                .filter(|_| declared)
                .ok_or_else(|| DeployError::new("artifact lineage parent is not governed"))?;
            if previous.store != store {
                return Err(DeployError::new(
                    "artifact lineage parent has a different store",
                ));
            }
        }
        let tree = read_theme_files_from_commit(self.session, &self.root, commit)?;
        if tree.root_sha256 != root_sha256 {
            return Err(DeployError::new(
                "artifact lineage root hash does not match its tree",
            ));
        }
        Ok((
            Some(LineageArtifact {
                commit: commit.to_owned(),
                parent,
                tree: tree.tree,
                store,
                source,
                root_sha256,
            }),
            true,
        ))
    }

    fn inspect_deploy_merge(
        &mut self,
        commit: &str,
    ) -> Result<(Option<DeployMerge>, bool), DeployError> {
        if !full_sha(commit) {
            return Err(DeployError::new(
                "deploy lineage commit identity is invalid",
            ));
        }
        let message = run_git_output(
            self.session,
            &self.root,
            [
                OsString::from("show"),
                OsString::from("-s"),
                OsString::from("--format=%B"),
                OsString::from(commit),
            ],
            None,
        )?;
        let trailers = parse_namespaced_trailers(
            self.session,
            &self.root,
            &message,
            DEPLOY_NAMESPACE,
            DEPLOY_KEYS,
        )?;
        if !trailers.declared {
            return Ok((None, false));
        }
        if trailers.values[DEPLOY_VERSION_KEY] != "1" {
            return Err(DeployError::new("deploy lineage version is unsupported"));
        }
        let parents = commit_parents(self.session, &self.root, commit)?;
        if parents.len() != 2 {
            return Err(DeployError::new(
                "deploy lineage must have exactly two parents",
            ));
        }
        let artifact_commit = trailers.values[DEPLOY_ARTIFACT_KEY].clone();
        if !full_sha(&artifact_commit) || parents[1] != artifact_commit {
            return Err(DeployError::new(
                "deploy lineage artifact parent is invalid",
            ));
        }
        let (artifact, artifact_declared) = self.inspect_artifact(&artifact_commit)?;
        let artifact = artifact
            .filter(|_| artifact_declared)
            .ok_or_else(|| DeployError::new("deploy lineage artifact is not governed"))?;
        let store = trailers.values[DEPLOY_STORE_KEY].clone();
        let branch = trailers.values[DEPLOY_BRANCH_KEY].clone();
        let source = trailers.values[DEPLOY_SOURCE_KEY].clone();
        let root_sha256 = trailers.values[DEPLOY_ROOT_KEY].clone();
        if !safe_segment(&store)
            || trim_space(&branch).is_empty()
            || !full_sha(&source)
            || !full_sha256(&root_sha256)
        {
            return Err(DeployError::new("deploy lineage identity is invalid"));
        }
        if artifact.store != store
            || artifact.source != source
            || artifact.root_sha256 != root_sha256
        {
            return Err(DeployError::new(
                "deploy lineage does not match its artifact",
            ));
        }
        let bootstrap = match trailers.values[DEPLOY_BOOTSTRAP_KEY].as_str() {
            "true" => true,
            "false" => false,
            _ => {
                return Err(DeployError::new(
                    "deploy lineage bootstrap value is invalid",
                ));
            }
        };
        let _tree = read_theme_files_from_commit(self.session, &self.root, commit)?;
        Ok((
            Some(DeployMerge {
                commit: commit.to_owned(),
                first_parent: parents[0].clone(),
                artifact,
                store,
                branch,
                source,
                bootstrap,
            }),
            true,
        ))
    }
}

fn commit_parents<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    commit: &str,
) -> Result<Vec<String>, DeployError> {
    let output = run_git_output(
        session,
        root,
        [
            OsString::from("show"),
            OsString::from("-s"),
            OsString::from("--format=%P"),
            OsString::from(commit),
        ],
        None,
    )?;
    let output = trim_go_output(&output);
    let parents = unicode_fields(&output)
        .into_iter()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    if parents.iter().any(|parent| !full_sha(parent)) {
        return Err(DeployError::new("Git commit parent identity is invalid"));
    }
    Ok(parents)
}

fn find_latest_deploy_merge<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    store: &str,
    head: &str,
) -> Result<Option<DeployMerge>, DeployError> {
    if !full_sha(head) {
        return Err(DeployError::new("deploy lineage head identity is invalid"));
    }
    let output = run_git_output(
        session,
        root,
        [
            OsString::from("rev-list"),
            OsString::from("--first-parent"),
            OsString::from(head),
        ],
        None,
    )?;
    let output = trim_go_output(&output);
    let commits = unicode_fields(&output);
    if commits.iter().any(|commit| !full_sha(commit)) {
        return Err(DeployError::new(
            "deploy lineage history identity is invalid",
        ));
    }
    let mut inspector = Inspector::new(root, session);
    for commit in commits {
        let (lineage, declared) = inspector.inspect_deploy_merge(commit)?;
        if !declared {
            continue;
        }
        let lineage = lineage.ok_or_else(|| DeployError::new("declared lineage is absent"))?;
        if lineage.store != store {
            return Err(DeployError::new(
                "latest governed lineage belongs to a different store",
            ));
        }
        return Ok(Some(lineage));
    }
    Ok(None)
}

pub fn inspect_lineage_artifact(
    root: &Path,
    commit: &str,
) -> Result<Option<LineageArtifact>, DeployError> {
    let mut session = GitSession::new(SystemGitRunner, parent_environment());
    let mut inspector = Inspector::new(root, &mut session);
    let (artifact, _declared) = inspector.inspect_artifact(commit)?;
    Ok(artifact)
}

pub fn inspect_lineage_deploy_merge(
    root: &Path,
    commit: &str,
) -> Result<Option<DeployMerge>, DeployError> {
    let mut session = GitSession::new(SystemGitRunner, parent_environment());
    let mut inspector = Inspector::new(root, &mut session);
    let (lineage, _declared) = inspector.inspect_deploy_merge(commit)?;
    Ok(lineage)
}

pub fn find_latest_lineage_deploy_merge(
    root: &Path,
    store: &str,
    head: &str,
) -> Result<Option<DeployMerge>, DeployError> {
    let mut session = GitSession::new(SystemGitRunner, parent_environment());
    find_latest_deploy_merge(&mut session, root, store, head)
}

pub fn run_lineage(options: LineageOptions) -> LineageRunResult {
    let mut session = GitSession::new(SystemGitRunner, parent_environment());
    run_lineage_with_session(options, &mut session)
}

fn run_lineage_with_session<Runner: GitRunner>(
    options: LineageOptions,
    session: &mut GitSession<Runner>,
) -> LineageRunResult {
    let mut report = LineageReport::for_run(&options);
    let mut mutation = LineageMutation::default();
    macro_rules! fail {
        ($error:expr) => {{
            append_lineage_failure_claims(&mut report, &mutation);
            return LineageRunResult::failure(report, $error);
        }};
    }

    if !safe_segment(&options.store) {
        fail!(DeployError::new("store must be a safe path segment"));
    }
    if trim_space(&options.expected_branch).is_empty() {
        fail!(DeployError::new("expected branch is required"));
    }
    if !full_sha(&options.expected_parent) {
        fail!(DeployError::new("expected parent commit is invalid"));
    }
    let readback_base = if options.readback_base.is_empty() {
        options.expected_parent.clone()
    } else {
        options.readback_base.clone()
    };
    if !full_sha(&readback_base) {
        fail!(DeployError::new("readback base commit is invalid"));
    }
    if !full_sha(&options.source_commit) {
        fail!(DeployError::new("source commit is invalid"));
    }
    if !full_sha256(&options.artifact_root_sha256) {
        fail!(DeployError::new("artifact root SHA-256 is invalid"));
    }
    let dist_root = match rooted_absolute(Path::new("."), &options.dist_root) {
        Ok(root) => root,
        Err(_) => fail!(DeployError::new("resolve dist root")),
    };
    let connected_root = match rooted_absolute(Path::new("."), &options.connected_root) {
        Ok(root) => root,
        Err(_) => fail!(DeployError::new("resolve connected root")),
    };
    if trim_space(&options.source_root.to_string_lossy()).is_empty() {
        fail!(DeployError::new("source root is required"));
    }
    let source_root = match rooted_absolute(Path::new("."), &options.source_root) {
        Ok(root) => root,
        Err(_) => fail!(DeployError::new("resolve source root")),
    };
    let dist_tree = match freeze_dist_tree(&dist_root) {
        Ok(tree) => tree,
        Err(error) => fail!(error),
    };
    if dist_tree.root_sha256 != options.artifact_root_sha256 {
        fail!(DeployError::new(
            "artifact root SHA-256 does not match the dist theme tree",
        ));
    }
    if let Err(error) = require_connected_ready(
        session,
        &connected_root,
        &options.expected_branch,
        &options.expected_parent,
    ) {
        fail!(error);
    }
    if let Err(error) = run_git_combined(
        session,
        &connected_root,
        [
            OsString::from("merge-base"),
            OsString::from("--is-ancestor"),
            OsString::from(&readback_base),
            OsString::from(&options.expected_parent),
        ],
    ) {
        fail!(DeployError::with_exit_code(
            "readback base is not an ancestor of the expected parent",
            Some(error.exit_code()),
        ));
    }
    report.current_branch = options.expected_branch.clone();

    let mut previous = match find_latest_deploy_merge(
        session,
        &connected_root,
        &options.store,
        &options.expected_parent,
    ) {
        Ok(previous) => previous,
        Err(error) => fail!(error),
    };
    if readback_base != options.expected_parent {
        let remote = match find_latest_deploy_merge(
            session,
            &connected_root,
            &options.store,
            &readback_base,
        ) {
            Ok(previous) => previous,
            Err(error) => fail!(error),
        };
        previous = match select_latest_deploy_merge(session, &connected_root, previous, remote) {
            Ok(previous) => previous,
            Err(error) => fail!(error),
        };
    }
    let Some(previous) = previous else {
        fail!(DeployError::new(
            "governed deploy lineage is missing; automatic bootstrap is forbidden",
        ));
    };

    if previous.artifact.root_sha256 == dist_tree.root_sha256 {
        report.outcome = Some(LineageOutcome::Reused);
        report.artifact_commit = Some(previous.artifact.commit.clone());
        report.lineage_commit = Some(previous.commit.clone());
        report.deploy_commit = Some(options.expected_parent.clone());
        match select_readback_paths(
            session,
            &connected_root,
            &readback_base,
            &options.expected_parent,
            &previous,
        ) {
            Ok(paths) => report.readback_paths = Some(paths),
            Err(failure) => {
                report.readback_paths =
                    (!failure.safe_paths.is_empty()).then_some(failure.safe_paths);
                report.readback_paths_withheld = failure.withheld.then_some(true);
                fail!(failure.error);
            }
        }
        return LineageRunResult::success(report);
    }

    let artifact_parent = previous.artifact.commit.clone();
    let artifact_commit = match create_artifact_commit(
        session,
        &source_root,
        &connected_root,
        &dist_tree.files,
        Some(&artifact_parent),
        &options.store,
        &options.source_commit,
        &dist_tree.root_sha256,
        &mut mutation,
    ) {
        Ok(commit) => commit,
        Err(error) => fail!(error),
    };
    report.artifact_commit = Some(artifact_commit.clone());
    let artifact = {
        let mut inspector = Inspector::new(&connected_root, session);
        match inspector.inspect_artifact(&artifact_commit) {
            Ok((Some(artifact), true)) => artifact,
            Ok(_) => fail!(DeployError::new("created artifact commit is not governed")),
            Err(error) => fail!(error),
        }
    };
    if artifact.parent.as_deref() != Some(artifact_parent.as_str())
        || artifact.store != options.store
        || artifact.source != options.source_commit
        || artifact.root_sha256 != dist_tree.root_sha256
    {
        fail!(DeployError::new(
            "created artifact commit does not match requested lineage identity",
        ));
    }
    if let Err(error) = require_connected_ready(
        session,
        &connected_root,
        &options.expected_branch,
        &options.expected_parent,
    ) {
        fail!(error);
    }

    let message = deploy_merge_message(
        &options.store,
        &options.expected_branch,
        &artifact_commit,
        &dist_tree.root_sha256,
        &options.source_commit,
    );
    let merge_arguments = vec![
        OsString::from("merge"),
        OsString::from("--no-ff"),
        OsString::from("--no-commit"),
        OsString::from("--no-edit"),
        OsString::from("--no-gpg-sign"),
        OsString::from("-m"),
        OsString::from(&message),
        OsString::from(&artifact_commit),
    ];
    report.merge_command = Some(
        [
            vec![
                "git".to_owned(),
                "-C".to_owned(),
                connected_root.to_string_lossy().into_owned(),
            ],
            merge_arguments
                .iter()
                .map(|value| value.to_string_lossy().into_owned())
                .collect(),
        ]
        .concat(),
    );
    mutation.local_git_state_may_have_changed = true;
    if let Err(error) = run_git_combined(session, &connected_root, merge_arguments) {
        match conflict_paths(session, &connected_root) {
            Ok(paths) => {
                report.conflict_paths = (!paths.safe_paths.is_empty()).then_some(paths.safe_paths);
                report.conflict_paths_withheld = paths.withheld.then_some(true);
            }
            Err(conflict_error) => fail!(error.join(conflict_error)),
        }
        report.continue_command = Some(manual_merge_command(&connected_root, "--continue"));
        report.abort_command = Some(manual_merge_command(&connected_root, "--abort"));
        fail!(error);
    }

    let candidate_tree =
        match git_trimmed_output(session, &connected_root, [OsString::from("write-tree")]) {
            Ok(tree) if full_sha(&tree) => tree,
            Ok(_) => fail!(DeployError::new("candidate merge tree identity is invalid")),
            Err(error) => fail!(error),
        };
    if let Err(error) = read_theme_files_from_commit(session, &connected_root, &candidate_tree) {
        report.continue_command = Some(manual_merge_command(&connected_root, "--continue"));
        report.abort_command = Some(manual_merge_command(&connected_root, "--abort"));
        fail!(error);
    }
    if let Err(error) = run_git_combined(
        session,
        &connected_root,
        [
            OsString::from("commit"),
            OsString::from("--no-edit"),
            OsString::from("--no-gpg-sign"),
        ],
    ) {
        report.continue_command = Some(manual_merge_command(&connected_root, "--continue"));
        report.abort_command = Some(manual_merge_command(&connected_root, "--abort"));
        fail!(error);
    }
    let merge_commit = match git_trimmed_output(
        session,
        &connected_root,
        [OsString::from("rev-parse"), OsString::from("HEAD")],
    ) {
        Ok(commit) if full_sha(&commit) => commit,
        Ok(_) => fail!(DeployError::new(
            "created deploy commit identity is invalid"
        )),
        Err(error) => fail!(error),
    };
    let parents = match commit_parents(session, &connected_root, &merge_commit) {
        Ok(parents) => parents,
        Err(error) => fail!(error),
    };
    if parents != [options.expected_parent.clone(), artifact_commit.clone()] {
        fail!(DeployError::new(
            "created deploy commit parents are invalid"
        ));
    }
    let merge_tree = match git_trimmed_output(
        session,
        &connected_root,
        [
            OsString::from("rev-parse"),
            OsString::from(format!("{merge_commit}^{{tree}}")),
        ],
    ) {
        Ok(tree) if full_sha(&tree) => tree,
        Ok(_) => fail!(DeployError::new("created deploy tree identity is invalid")),
        Err(error) => fail!(error),
    };
    if merge_tree != candidate_tree {
        fail!(DeployError::new(
            "created deploy commit tree does not match the candidate tree",
        ));
    }
    let validated = {
        let mut inspector = Inspector::new(&connected_root, session);
        match inspector.inspect_deploy_merge(&merge_commit) {
            Ok((Some(lineage), true)) => lineage,
            Ok(_) => fail!(DeployError::new("created deploy commit is not governed")),
            Err(error) => fail!(error),
        }
    };
    if validated.first_parent != options.expected_parent
        || validated.artifact.commit != artifact_commit
        || validated.bootstrap
    {
        fail!(DeployError::new(
            "created deploy lineage does not match requested identity",
        ));
    }
    let merge_base = match git_trimmed_output(
        session,
        &connected_root,
        [
            OsString::from("merge-base"),
            OsString::from(&artifact_parent),
            OsString::from(&artifact_commit),
        ],
    ) {
        Ok(base) if full_sha(&base) => base,
        Ok(_) => fail!(DeployError::new("artifact ancestry identity is invalid")),
        Err(error) => fail!(error),
    };
    if merge_base != artifact_parent {
        fail!(DeployError::new("artifact lineage ancestry is invalid"));
    }
    report.outcome = Some(LineageOutcome::Merged);
    report.lineage_commit = Some(merge_commit.clone());
    report.deploy_commit = Some(merge_commit.clone());
    match select_readback_paths(
        session,
        &connected_root,
        &readback_base,
        &merge_commit,
        &validated,
    ) {
        Ok(paths) => report.readback_paths = Some(paths),
        Err(failure) => {
            report.readback_paths = (!failure.safe_paths.is_empty()).then_some(failure.safe_paths);
            report.readback_paths_withheld = failure.withheld.then_some(true);
            fail!(failure.error);
        }
    }
    LineageRunResult::success(report)
}

#[derive(Default)]
struct LineageMutation {
    temporary_index_cleanup_unobserved: bool,
    local_git_state_may_have_changed: bool,
}

fn append_lineage_failure_claims(report: &mut LineageReport, mutation: &LineageMutation) {
    let claims = report.cannot_claim.get_or_insert_default();
    for (observed, claim) in [
        (
            mutation.temporary_index_cleanup_unobserved,
            LINEAGE_TEMP_CLEANUP_LIMITATION,
        ),
        (
            mutation.local_git_state_may_have_changed,
            LINEAGE_ROLLBACK_LIMITATION,
        ),
    ] {
        if observed && !claims.iter().any(|existing| existing == claim) {
            claims.push(claim.to_owned());
        }
    }
}

fn lineage_finish_cannot_claim(
    mut runtime_claims: Vec<String>,
    report: &LineageReport,
) -> Vec<String> {
    if let Some(report_claims) = report.cannot_claim.as_deref() {
        for limitation in report_claims {
            if matches!(
                limitation.as_str(),
                LINEAGE_TEMP_CLEANUP_LIMITATION | LINEAGE_ROLLBACK_LIMITATION
            ) && !runtime_claims.iter().any(|existing| existing == limitation)
            {
                runtime_claims.push(limitation.clone());
            }
        }
    }
    runtime_claims
}

fn freeze_dist_tree(root: &Path) -> Result<InspectedThemeTree, DeployError> {
    let frozen = freeze_tree(root, TreeKind::Source)
        .map_err(|_| DeployError::new("inspect dist theme tree"))?;
    let mut files = frozen
        .files
        .into_iter()
        .map(|file| RawThemeFile {
            path: file.path.into_bytes(),
            bytes: file.bytes,
            mode: file.mode,
        })
        .collect::<Vec<_>>();
    files.sort_by(|left, right| left.path.cmp(&right.path));
    validate_theme_json_files(&files)?;
    let root_sha256 = raw_theme_root_hash(&files)?;
    Ok(InspectedThemeTree {
        files,
        tree: String::new(),
        root_sha256,
    })
}

fn require_connected_ready<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    branch: &str,
    parent: &str,
) -> Result<(), DeployError> {
    let inside = git_trimmed_output(
        session,
        root,
        [
            OsString::from("rev-parse"),
            OsString::from("--is-inside-work-tree"),
        ],
    )
    .map_err(|error| {
        DeployError::with_exit_code(
            "connected root is not a Git worktree",
            Some(error.exit_code()),
        )
    })?;
    if inside != "true" {
        return Err(DeployError::new("connected root is not a Git worktree"));
    }
    let current = git_trimmed_output(
        session,
        root,
        [OsString::from("branch"), OsString::from("--show-current")],
    )?;
    if current != branch {
        return Err(DeployError::new(
            "connected branch does not match expected branch",
        ));
    }
    let head = git_trimmed_output(
        session,
        root,
        [OsString::from("rev-parse"), OsString::from("HEAD")],
    )?;
    if !full_sha(&head) || head != parent {
        return Err(DeployError::new(
            "connected HEAD does not match expected parent",
        ));
    }
    let status = git_trimmed_output(
        session,
        root,
        [
            OsString::from("status"),
            OsString::from("--porcelain"),
            OsString::from("--untracked-files=all"),
        ],
    )?;
    if !status.is_empty() {
        return Err(DeployError::new("connected worktree is dirty"));
    }
    let merge_head = session.runner.run(GitCall {
        root: root.to_path_buf(),
        arguments: vec![
            OsString::from("rev-parse"),
            OsString::from("-q"),
            OsString::from("--verify"),
            OsString::from("MERGE_HEAD"),
        ],
        environment: session.parent_environment.clone(),
        stdin: None,
        family: GitFamily::Output,
        context: session.context.clone(),
    });
    if merge_head.is_ok() {
        return Err(DeployError::new("connected worktree has an active merge"));
    }
    read_theme_files_from_commit(session, root, parent)
        .map(|_| ())
        .map_err(|error| {
            DeployError::with_exit_code(
                "connected parent theme tree is invalid",
                Some(error.exit_code()),
            )
        })
}

fn git_trimmed_output<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<String, DeployError> {
    run_git_output(session, root, arguments, None).map(|output| trim_go_output(&output))
}

fn select_latest_deploy_merge<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    local: Option<DeployMerge>,
    remote: Option<DeployMerge>,
) -> Result<Option<DeployMerge>, DeployError> {
    let Some(local) = local else {
        return if remote.is_some() {
            Err(DeployError::new(
                "remote readback base contains hidden governed lineage",
            ))
        } else {
            Ok(None)
        };
    };
    let Some(remote) = remote else {
        return Ok(Some(local));
    };
    if local.artifact.commit == remote.artifact.commit {
        return Ok(Some(local));
    }
    let merge_base = git_trimmed_output(
        session,
        root,
        [
            OsString::from("merge-base"),
            OsString::from(&local.artifact.commit),
            OsString::from(&remote.artifact.commit),
        ],
    )?;
    if !full_sha(&merge_base) {
        return Err(DeployError::new("artifact lineage merge-base is invalid"));
    }
    if merge_base == remote.artifact.commit {
        Ok(Some(local))
    } else if merge_base == local.artifact.commit {
        Err(DeployError::new(
            "remote readback base contains newer governed artifact lineage",
        ))
    } else {
        Err(DeployError::new("governed artifact lineage has diverged"))
    }
}

#[allow(clippy::too_many_arguments)]
fn create_artifact_commit<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    source_root: &Path,
    connected_root: &Path,
    files: &[RawThemeFile],
    parent: Option<&str>,
    store: &str,
    source: &str,
    root_sha256: &str,
    mutation: &mut LineageMutation,
) -> Result<String, DeployError> {
    let (index_path, index_file) = create_temporary_index()?;
    mutation.temporary_index_cleanup_unobserved = true;
    drop(index_file);
    fs::remove_file(&index_path)
        .map_err(|_| DeployError::new("remove initialized temporary Git index"))?;
    let _cleanup = TemporaryIndexCleanup(index_path.clone());
    let mut index_environment = session.parent_environment.clone();
    index_environment.push(join_environment_entry(
        OsStr::new("GIT_INDEX_FILE"),
        index_path.as_os_str(),
    ));
    run_git_output_with_environment(
        session,
        connected_root,
        [OsString::from("read-tree"), OsString::from("--empty")],
        index_environment.clone(),
        None,
    )?;
    for file in files {
        let blob = run_git_output_with_environment(
            session,
            connected_root,
            [
                OsString::from("hash-object"),
                OsString::from("-w"),
                OsString::from("--stdin"),
            ],
            index_environment.clone(),
            Some(&file.bytes),
        )?;
        mutation.local_git_state_may_have_changed = true;
        let blob = trim_go_output(&blob);
        if !full_sha(&blob) {
            return Err(DeployError::new(
                "created artifact blob identity is invalid",
            ));
        }
        let path = std::str::from_utf8(&file.path)
            .map_err(|_| DeployError::new("dist artifact path is not UTF-8"))?;
        let cache_info = format!("{:o},{blob},{path}", file.mode);
        run_git_output_with_environment(
            session,
            connected_root,
            [
                OsString::from("update-index"),
                OsString::from("--add"),
                OsString::from("--cacheinfo"),
                OsString::from(cache_info),
            ],
            index_environment.clone(),
            None,
        )?;
    }
    let tree_output = run_git_output_with_environment(
        session,
        connected_root,
        [OsString::from("write-tree")],
        index_environment,
        None,
    )?;
    let tree = trim_go_output(&tree_output);
    let epoch = git_trimmed_output(
        session,
        source_root,
        [
            OsString::from("show"),
            OsString::from("-s"),
            OsString::from("--format=%ct"),
            OsString::from(source),
        ],
    )?;
    if epoch.is_empty() || !epoch.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(DeployError::new("source commit epoch is invalid"));
    }
    if !full_sha(&tree) {
        return Err(DeployError::new(
            "created artifact tree identity is invalid",
        ));
    }
    let mut arguments = vec![OsString::from("commit-tree"), OsString::from(&tree)];
    if let Some(parent) = parent {
        arguments.extend([OsString::from("-p"), OsString::from(parent)]);
    }
    let date = format!("@{epoch} +0000");
    let environment = environment_with_artifact_identity(&session.parent_environment, &date);
    let commit = run_git_output_with_environment(
        session,
        connected_root,
        arguments,
        environment,
        Some(artifact_commit_message(store, source, root_sha256).as_bytes()),
    )?;
    let commit = trim_go_output(&commit);
    if !full_sha(&commit) {
        return Err(DeployError::new(
            "created artifact commit identity is invalid",
        ));
    }
    Ok(commit)
}

fn create_temporary_index() -> Result<(PathBuf, fs::File), DeployError> {
    let directory = std::env::temp_dir();
    for _ in 0..128 {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random)
            .map_err(|_| DeployError::new("generate temporary Git index identity"))?;
        let path = directory.join(format!("shopify-theme-composer-index-{}", hex(&random)));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(DeployError::new("create temporary Git index")),
        }
    }
    Err(DeployError::new(
        "create temporary Git index exhausted collision attempts",
    ))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

struct TemporaryIndexCleanup(PathBuf);

impl Drop for TemporaryIndexCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn environment_with_artifact_identity(base: &[OsString], date: &str) -> Vec<OsString> {
    const KEYS: [&str; 6] = [
        "GIT_AUTHOR_DATE",
        "GIT_AUTHOR_EMAIL",
        "GIT_AUTHOR_NAME",
        "GIT_COMMITTER_DATE",
        "GIT_COMMITTER_EMAIL",
        "GIT_COMMITTER_NAME",
    ];
    let mut environment = base
        .iter()
        .filter(|entry| {
            split_environment_entry(entry)
                .is_none_or(|(key, _)| !KEYS.iter().any(|candidate| key == OsStr::new(candidate)))
        })
        .cloned()
        .collect::<Vec<_>>();
    for key in KEYS {
        let value = match key {
            "GIT_AUTHOR_DATE" | "GIT_COMMITTER_DATE" => date,
            "GIT_AUTHOR_EMAIL" | "GIT_COMMITTER_EMAIL" => "shopify-theme-composer.invalid",
            "GIT_AUTHOR_NAME" | "GIT_COMMITTER_NAME" => "shopify-theme-composer[bot]",
            _ => unreachable!("closed artifact identity environment"),
        };
        environment.push(join_environment_entry(OsStr::new(key), OsStr::new(value)));
    }
    environment
}

fn artifact_commit_message(store: &str, source: &str, root_sha256: &str) -> String {
    format!(
        "build(artifact): materialize {store} theme\n\n{ARTIFACT_VERSION_KEY}: 1\n{ARTIFACT_STORE_KEY}: {store}\n{ARTIFACT_SOURCE_KEY}: {source}\n{ARTIFACT_ROOT_KEY}: {root_sha256}\n"
    )
}

fn deploy_merge_message(
    store: &str,
    branch: &str,
    artifact: &str,
    root_sha256: &str,
    source: &str,
) -> String {
    format!(
        "chore(deploy): merge {store} artifact lineage\n\n{DEPLOY_VERSION_KEY}: 1\n{DEPLOY_STORE_KEY}: {store}\n{DEPLOY_BRANCH_KEY}: {branch}\n{DEPLOY_ARTIFACT_KEY}: {artifact}\n{DEPLOY_ROOT_KEY}: {root_sha256}\n{DEPLOY_SOURCE_KEY}: {source}\n{DEPLOY_BOOTSTRAP_KEY}: false\n"
    )
}

fn manual_merge_command(root: &Path, action: &str) -> Vec<String> {
    vec![
        "git".to_owned(),
        "-C".to_owned(),
        root.to_string_lossy().into_owned(),
        "merge".to_owned(),
        action.to_owned(),
    ]
}

#[derive(Debug)]
struct SafePaths {
    safe_paths: Vec<String>,
    withheld: bool,
}

fn conflict_paths<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
) -> Result<SafePaths, DeployError> {
    let output = run_git_output(
        session,
        root,
        [
            OsString::from("diff"),
            OsString::from("--name-only"),
            OsString::from("--diff-filter=U"),
            OsString::from("-z"),
        ],
        None,
    )?;
    Ok(project_safe_paths(&split_nul_paths(&output)))
}

#[derive(Debug)]
struct ReadbackFailure {
    safe_paths: Vec<String>,
    withheld: bool,
    error: DeployError,
}

fn select_readback_paths<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    readback_base: &str,
    deploy_commit: &str,
    lineage: &DeployMerge,
) -> Result<Vec<String>, ReadbackFailure> {
    let mut pairs = vec![
        (readback_base, deploy_commit),
        (lineage.first_parent.as_str(), lineage.commit.as_str()),
    ];
    if let Some(parent) = lineage.artifact.parent.as_deref() {
        pairs.push((parent, lineage.artifact.commit.as_str()));
    }
    let mut unique = BTreeSet::new();
    for (from, to) in pairs {
        if from.is_empty() || to.is_empty() || from == to {
            continue;
        }
        let paths =
            changed_paths_between(session, root, from, to).map_err(|error| ReadbackFailure {
                safe_paths: Vec::new(),
                withheld: false,
                error,
            })?;
        unique.extend(paths);
    }
    if unique.is_empty() {
        let tree = read_theme_files_from_commit(session, root, deploy_commit).map_err(|error| {
            ReadbackFailure {
                safe_paths: Vec::new(),
                withheld: false,
                error,
            }
        })?;
        let selected = tree
            .files
            .iter()
            .find(|file| file.path == b"layout/theme.liquid")
            .unwrap_or(&tree.files[0]);
        unique.insert(selected.path.clone());
    }
    let raw = unique.into_iter().collect::<Vec<_>>();
    let projected = project_safe_paths(&raw);
    if projected.withheld {
        Err(ReadbackFailure {
            safe_paths: projected.safe_paths,
            withheld: true,
            error: DeployError::new("noncanonical-readback-path"),
        })
    } else if projected.safe_paths.is_empty() {
        Err(ReadbackFailure {
            safe_paths: Vec::new(),
            withheld: false,
            error: DeployError::new("readback path set is empty"),
        })
    } else {
        Ok(projected.safe_paths)
    }
}

fn changed_paths_between<Runner: GitRunner>(
    session: &mut GitSession<Runner>,
    root: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<Vec<u8>>, DeployError> {
    if !full_sha(from) || !full_sha(to) {
        return Err(DeployError::new("readback diff identity is invalid"));
    }
    run_git_output(
        session,
        root,
        [
            OsString::from("diff"),
            OsString::from("--no-renames"),
            OsString::from("--name-only"),
            OsString::from("-z"),
            OsString::from(from),
            OsString::from(to),
            OsString::from("--"),
        ],
        None,
    )
    .map(|output| split_nul_paths(&output))
}

fn split_nul_paths(output: &[u8]) -> Vec<Vec<u8>> {
    output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

fn project_safe_paths(paths: &[Vec<u8>]) -> SafePaths {
    let mut safe = Vec::new();
    let mut withheld = false;
    for path in paths {
        let Some(path) = project_safe_theme_path(path) else {
            withheld = true;
            continue;
        };
        safe.push(path);
    }
    safe.sort();
    safe.dedup();
    SafePaths {
        safe_paths: safe,
        withheld,
    }
}

pub(crate) fn project_safe_theme_path(path: &[u8]) -> Option<String> {
    if !canonical_raw_theme_path(path)
        || path
            .iter()
            .any(|byte| *byte == b'\\' || byte.is_ascii_control())
    {
        return None;
    }
    let text = std::str::from_utf8(path).ok()?;
    for segment in text.split('/') {
        let lower = segment.to_ascii_lowercase();
        if segment.starts_with('.')
            || matches!(
                lower.as_str(),
                "node_modules" | "cache" | "tmp" | "logs" | "log"
            )
        {
            return None;
        }
    }
    Some(text.to_owned())
}

#[cfg(test)]
mod inspector_contract_tests {
    use std::collections::VecDeque;
    use std::fs;

    use sha2::{Digest, Sha256};

    use super::*;

    const PARENT: &str = "1111111111111111111111111111111111111111";
    const ARTIFACT: &str = "2222222222222222222222222222222222222222";
    const SOURCE: &str = "3333333333333333333333333333333333333333";
    const DEPLOY: &str = "4444444444444444444444444444444444444444";
    const OLDER: &str = "5555555555555555555555555555555555555555";
    const TREE: &str = "6666666666666666666666666666666666666666";
    const BLOB_A: &str = "7777777777777777777777777777777777777777";
    const BLOB_B: &str = "8888888888888888888888888888888888888888";

    #[derive(Default)]
    struct FakeGitRunner {
        results: VecDeque<Result<Vec<u8>, GitProcessError>>,
        calls: Vec<GitCall>,
    }

    impl FakeGitRunner {
        fn from_outputs(outputs: impl IntoIterator<Item = Vec<u8>>) -> Self {
            Self {
                results: outputs.into_iter().map(Ok).collect(),
                calls: Vec::new(),
            }
        }

        fn from_results(
            results: impl IntoIterator<Item = Result<Vec<u8>, GitProcessError>>,
        ) -> Self {
            Self {
                results: results.into_iter().collect(),
                calls: Vec::new(),
            }
        }
    }

    impl GitRunner for FakeGitRunner {
        fn run(&mut self, call: GitCall) -> Result<Vec<u8>, GitProcessError> {
            self.calls.push(call);
            self.results
                .pop_front()
                .expect("fake Git result for every call")
        }
    }

    fn argument_bytes(call: &GitCall) -> Vec<Vec<u8>> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            call.arguments
                .iter()
                .map(|value| value.as_os_str().as_bytes().to_vec())
                .collect()
        }
        #[cfg(not(unix))]
        {
            call.arguments
                .iter()
                .map(|value| value.to_string_lossy().as_bytes().to_vec())
                .collect()
        }
    }

    fn artifact_trailers(store: &str, root_hash: &str) -> Vec<u8> {
        format!(
            "{ARTIFACT_VERSION_KEY}: 1\n{ARTIFACT_STORE_KEY}: {store}\n{ARTIFACT_SOURCE_KEY}: {SOURCE}\n{ARTIFACT_ROOT_KEY}: {root_hash}\n"
        )
        .into_bytes()
    }

    fn deploy_trailers(store: &str, root_hash: &str) -> Vec<u8> {
        format!(
            "{DEPLOY_VERSION_KEY}: 1\n{DEPLOY_STORE_KEY}: {store}\n{DEPLOY_BRANCH_KEY}: deploy/dev/{store}\n{DEPLOY_ARTIFACT_KEY}: {ARTIFACT}\n{DEPLOY_ROOT_KEY}: {root_hash}\n{DEPLOY_SOURCE_KEY}: {SOURCE}\n{DEPLOY_BOOTSTRAP_KEY}: false\n"
        )
        .into_bytes()
    }

    fn raw_root_hash(files: &[(&[u8], u32, &[u8])]) -> String {
        let mut ordered = files.to_vec();
        ordered.sort_by(|left, right| left.0.cmp(right.0));
        let mut stream = Sha256::new();
        stream.update(b"theme-tree-sha256-v2\n");
        for (path, mode, body) in ordered {
            let digest = Sha256::digest(body);
            stream.update(path);
            stream.update(b"\0");
            stream.update(format!("{mode:o}").as_bytes());
            stream.update(b"\0");
            stream.update(format!("{digest:x}").as_bytes());
            stream.update(b"\n");
        }
        format!("{:x}", stream.finalize())
    }

    fn test_lineage() -> DeployMerge {
        DeployMerge {
            commit: DEPLOY.to_owned(),
            first_parent: PARENT.to_owned(),
            artifact: LineageArtifact {
                commit: ARTIFACT.to_owned(),
                parent: Some(OLDER.to_owned()),
                tree: TREE.to_owned(),
                store: "alpha-store".to_owned(),
                source: SOURCE.to_owned(),
                root_sha256: "a".repeat(64),
            },
            store: "alpha-store".to_owned(),
            branch: "deploy/dev/alpha-store".to_owned(),
            source: SOURCE.to_owned(),
            bootstrap: false,
        }
    }

    fn lineage_options(root: &Path, root_hash: &str) -> LineageOptions {
        LineageOptions {
            store: "alpha-store".to_owned(),
            source_root: root.join("source"),
            dist_root: root.join("dist"),
            connected_root: root.join("connected"),
            expected_branch: "deploy/dev/alpha-store".to_owned(),
            expected_parent: PARENT.to_owned(),
            readback_base: PARENT.to_owned(),
            source_commit: SOURCE.to_owned(),
            artifact_root_sha256: root_hash.to_owned(),
        }
    }

    #[test]
    fn lineage_runtime_claims_append_only_closed_report_limitations_in_first_order() {
        let mut report = LineageReport::for_run(&lineage_options(
            Path::new("/synthetic/project"),
            &"a".repeat(64),
        ));
        report.cannot_claim = Some(vec![
            "untrusted report limitation".to_owned(),
            LINEAGE_ROLLBACK_LIMITATION.to_owned(),
            LINEAGE_TEMP_CLEANUP_LIMITATION.to_owned(),
            LINEAGE_ROLLBACK_LIMITATION.to_owned(),
        ]);

        assert_eq!(
            lineage_finish_cannot_claim(
                vec![
                    "runtime provenance base".to_owned(),
                    "runtime safety suffix".to_owned(),
                ],
                &report,
            ),
            [
                "runtime provenance base",
                "runtime safety suffix",
                LINEAGE_ROLLBACK_LIMITATION,
                LINEAGE_TEMP_CLEANUP_LIMITATION,
            ]
        );
    }

    #[test]
    fn trailer_parser_uses_git_interpret_trailers_then_enforces_namespace_schema() {
        let parsed = artifact_trailers("alpha-store", &"a".repeat(64));
        let mut session = GitSession::new(
            FakeGitRunner::from_outputs([parsed]),
            vec![OsString::from("SYNTHETIC_PARENT=kept")],
        );
        let message = b"synthetic message bytes\n";
        let result = parse_namespaced_trailers(
            &mut session,
            Path::new("/synthetic/repository"),
            message,
            ARTIFACT_NAMESPACE,
            ARTIFACT_KEYS,
        )
        .expect("parse governed artifact trailers");
        assert!(result.declared);
        assert_eq!(result.values[ARTIFACT_STORE_KEY], "alpha-store");
        assert_eq!(session.runner.calls.len(), 1);
        assert_eq!(
            argument_bytes(&session.runner.calls[0]),
            [b"interpret-trailers".to_vec(), b"--parse".to_vec()]
        );
        assert_eq!(
            session.runner.calls[0].stdin.as_deref(),
            Some(message.as_slice())
        );
        assert_eq!(session.runner.calls[0].family, GitFamily::Output);

        for malformed in [
            format!(
                "{ARTIFACT_VERSION_KEY}: 1\n{ARTIFACT_STORE_KEY}: alpha-store\n{ARTIFACT_STORE_KEY}: beta-store\n{ARTIFACT_SOURCE_KEY}: {SOURCE}\n{ARTIFACT_ROOT_KEY}: {}\n",
                "a".repeat(64)
            ),
            format!(
                "{ARTIFACT_VERSION_KEY}: 1\n{ARTIFACT_STORE_KEY}: alpha-store\n{ARTIFACT_SOURCE_KEY}: {SOURCE}\n{ARTIFACT_ROOT_KEY}: {}\n{ARTIFACT_NAMESPACE}Unknown: value\n",
                "a".repeat(64)
            ),
            format!(
                "{ARTIFACT_VERSION_KEY}: 1\n{ARTIFACT_STORE_KEY}: alpha-store\n{ARTIFACT_SOURCE_KEY}: {SOURCE}\n"
            ),
        ] {
            let mut session = GitSession::new(
                FakeGitRunner::from_outputs([malformed.into_bytes()]),
                Vec::new(),
            );
            assert!(
                parse_namespaced_trailers(
                    &mut session,
                    Path::new("/synthetic/repository"),
                    message,
                    ARTIFACT_NAMESPACE,
                    ARTIFACT_KEYS,
                )
                .is_err()
            );
        }
    }

    #[test]
    fn theme_tree_preserves_raw_paths_cat_file_record_order_and_hashes_raw_sort_order() {
        let body_a = b"raw-path".as_slice();
        let body_b = b"theme-body".as_slice();
        let mut listing = format!("100644 blob {BLOB_A}\tassets/").into_bytes();
        listing.extend_from_slice(b"\xff.bin\0");
        listing
            .extend_from_slice(format!("100755 blob {BLOB_B}\tlayout/theme.liquid\0").as_bytes());
        let mut session = GitSession::new(
            FakeGitRunner::from_outputs([
                listing,
                body_a.to_vec(),
                body_b.to_vec(),
                format!("{TREE}\n").into_bytes(),
            ]),
            Vec::new(),
        );

        let inspected =
            read_theme_files_from_commit(&mut session, Path::new("/synthetic/repository"), DEPLOY)
                .expect("inspect byte-preserving theme tree");
        assert_eq!(inspected.files[0].path, b"assets/\xff.bin");
        assert_eq!(inspected.files[1].path, b"layout/theme.liquid");
        assert_eq!(inspected.tree, TREE);
        assert_eq!(
            inspected.root_sha256,
            raw_root_hash(&[
                (b"assets/\xff.bin", 0o100644, body_a),
                (b"layout/theme.liquid", 0o100755, body_b),
            ])
        );
        assert_eq!(
            argument_bytes(&session.runner.calls[1]),
            [
                b"cat-file".to_vec(),
                b"blob".to_vec(),
                BLOB_A.as_bytes().to_vec()
            ]
        );
        assert_eq!(
            argument_bytes(&session.runner.calls[2]),
            [
                b"cat-file".to_vec(),
                b"blob".to_vec(),
                BLOB_B.as_bytes().to_vec()
            ]
        );
    }

    #[test]
    fn malformed_ls_tree_oid_stops_before_cat_file() {
        let listing = b"100644 blob not-an-object\tlayout/theme.liquid\0".to_vec();
        let mut session = GitSession::new(FakeGitRunner::from_outputs([listing]), Vec::new());
        assert!(
            read_theme_files_from_commit(&mut session, Path::new("/synthetic/repository"), DEPLOY,)
                .is_err()
        );
        assert_eq!(session.runner.calls.len(), 1);
    }

    #[test]
    fn artifact_inspection_is_cached_and_different_store_latest_stops_immediately() {
        let body = b"theme".as_slice();
        let root_hash = raw_root_hash(&[(b"layout/theme.liquid", 0o100644, body)]);
        let listing = format!("100644 blob {BLOB_A}\tlayout/theme.liquid\0").into_bytes();
        let outputs = [
            format!("{DEPLOY}\n{OLDER}\n").into_bytes(),
            b"deploy message\n".to_vec(),
            deploy_trailers("beta-store", &root_hash),
            format!("{PARENT} {ARTIFACT}\n").into_bytes(),
            b"artifact message\n".to_vec(),
            artifact_trailers("beta-store", &root_hash),
            Vec::new(),
            listing.clone(),
            body.to_vec(),
            format!("{TREE}\n").into_bytes(),
            listing,
            body.to_vec(),
            format!("{TREE}\n").into_bytes(),
        ];
        let mut session = GitSession::new(FakeGitRunner::from_outputs(outputs), Vec::new());
        let error = find_latest_deploy_merge(
            &mut session,
            Path::new("/synthetic/repository"),
            "alpha-store",
            DEPLOY,
        )
        .expect_err("different-store declared lineage must fail closed");
        assert!(error.to_string().contains("different store"));
        assert_eq!(session.runner.calls.len(), 13);
        assert!(session.runner.results.is_empty());
        assert!(session.runner.calls.iter().all(|call| {
            !argument_bytes(call)
                .iter()
                .any(|argument| argument == OLDER.as_bytes())
        }));
    }

    #[cfg(unix)]
    #[test]
    fn system_git_runner_preserves_combined_stream_order_and_output_stream_separation() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().expect("create process fixture");
        let executable = fixture.path().join("git");
        fs::write(
            &executable,
            "#!/bin/sh\nprintf 'stdout-1\\n'\nprintf 'stderr-1\\n' >&2\nprintf 'stdout-2\\n'\nprintf 'stderr-2\\n' >&2\n",
        )
        .expect("write fake Git");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Git executable");
        let environment = vec![join_environment_entry(
            OsStr::new("PATH"),
            fixture.path().as_os_str(),
        )];
        let call = |family| GitCall {
            root: fixture.path().to_path_buf(),
            arguments: vec![OsString::from("synthetic")],
            environment: environment.clone(),
            stdin: None,
            family,
            context: None,
        };
        let combined = SystemGitRunner
            .run(call(GitFamily::CombinedOutput))
            .expect("run combined fake Git");
        assert_eq!(combined, b"stdout-1\nstderr-1\nstdout-2\nstderr-2\n");
        let output = SystemGitRunner
            .run(call(GitFamily::Output))
            .expect("run output fake Git");
        assert_eq!(output, b"stdout-1\nstdout-2\n");
    }

    #[test]
    fn combined_family_preserves_parent_environment_duplicates_then_appends_exact_tail() {
        let parent = vec![
            OsString::from("DUPLICATE=first"),
            OsString::from("KEEP=value"),
            OsString::from("DUPLICATE=second"),
        ];
        let mut session =
            GitSession::new(FakeGitRunner::from_outputs([Vec::new()]), parent.clone());
        run_git_combined(
            &mut session,
            Path::new("/synthetic/repository"),
            [OsString::from("merge-base")],
        )
        .expect("capture combined Git call");
        assert_eq!(session.runner.calls.len(), 1);
        let call = &session.runner.calls[0];
        assert_eq!(call.family, GitFamily::CombinedOutput);
        assert_eq!(
            call.environment,
            [
                parent,
                vec![
                    OsString::from("GIT_MERGE_AUTOEDIT=no"),
                    OsString::from("GIT_EDITOR=true"),
                    OsString::from("GIT_SEQUENCE_EDITOR=true"),
                ],
            ]
            .concat()
        );
    }

    #[test]
    fn strict_theme_json_accepts_only_the_verified_leading_generated_header() {
        let header = concat!(
            " \t\r\n/* synthetic transport header\n",
            "------------------------------------------------------------\n",
            "IMPORTANT: The contents of this file are auto-generated.\n",
            "*/\r\n\t"
        );
        let valid = format!("{header}{{\"alpha\":1}}");
        validate_strict_json(valid.as_bytes()).expect("verified generated header");
        validate_strict_json(b" \n{\"alpha\":1}\t").expect("plain JSON bytes");

        for invalid in [
            b"/* arbitrary */{\"alpha\":1}".as_slice(),
            b"/* ----------------------------------------------------------- IMPORTANT: The contents of this file are auto-generated. */{\"alpha\":1}".as_slice(),
            b"/* ------------------------------------------------------------ */{\"alpha\":1}".as_slice(),
            b"x/* ------------------------------------------------------------ IMPORTANT: The contents of this file are auto-generated. */{\"alpha\":1}".as_slice(),
            b"/* ------------------------------------------------------------ IMPORTANT: The contents of this file are auto-generated. */".as_slice(),
        ] {
            assert!(validate_strict_json(invalid).is_err());
        }

        let duplicate = format!("{header}{{\"alpha\":1,\"alpha\":2}}");
        assert!(validate_strict_json(duplicate.as_bytes()).is_err());
        assert!(raw_extension_equal_fold_json(
            "templates/item.jſon".as_bytes()
        ));
        assert!(!raw_extension_equal_fold_json(b"templates/item.js0n"));
    }

    #[test]
    fn lineage_report_decoder_uses_go_key_fold_duplicate_null_and_replacement_semantics() {
        let folded = decode_lineage_report(
            "{\"ſtage\":\"first\",\"stage\":null,\"stage\":\"last\",\"remote_write\":true,\"remote_write\":null,\"readback_paths\":[\"layout/theme.liquid\"],\"readback_paths\":null}"
                .as_bytes(),
        )
        .expect("decode folded duplicate report fields");
        assert_eq!(folded.stage, "last");
        assert!(folded.remote_write);
        assert!(folded.readback_paths.is_none());

        let mut invalid_utf8 = b"{\"stage\":\"before ".to_vec();
        invalid_utf8.push(0xff);
        invalid_utf8.extend_from_slice(b" after\",\"error\":\"\\ud800\"}");
        let replaced = decode_lineage_report(&invalid_utf8).expect("decode Go replacement strings");
        assert_eq!(replaced.stage, "before \u{fffd} after");
        assert_eq!(replaced.error.as_deref(), Some("\u{fffd}"));

        for invalid in [
            br#"{"unknown":true}"#.as_slice(),
            br#"{"stage":1,"stage":"valid"}"#.as_slice(),
            br#"{"stage":"valid","stage":1}"#.as_slice(),
            br#"{"stage":"valid"} {"stage":"second"}"#.as_slice(),
        ] {
            assert!(decode_lineage_report(invalid).is_err());
        }
    }

    #[test]
    fn runtime_report_final_read_is_not_identity_bound_to_prior_artifact_validation() {
        use crate::deploy::runtime::{
            ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, RunOptions, RunStatus,
            Sensitivity,
        };

        let fixture = tempfile::tempdir().expect("create runtime report race fixture");
        fs::write(
            fixture.path().join("stores-config.yaml"),
            "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/theme\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n",
        )
        .expect("write synthetic registry");
        let mut run = Run::create(RunOptions {
            root: fixture.path().to_path_buf(),
            capability: CAPABILITY.to_owned(),
            store_id: "alpha-store".to_owned(),
            run_id: "identity-window".to_owned(),
            source_commit: SOURCE.to_owned(),
            source_worktree_dirty: false,
            source_detached: false,
            remote_write: false,
        })
        .expect("create lineage runtime");
        run.write_artifact(
            "reports/deploy-lineage.json",
            ArtifactOptions {
                role: ArtifactRole::Report,
                evidence_eligibility: EvidenceEligibility::FeatureEvidence,
                sensitivity: Sensitivity::Passed,
                content_type: ContentType::ApplicationJson,
            },
            br#"{"stage":"registered"}"#,
        )
        .expect("write registered report");
        run.finish(RunStatus::Succeeded, Vec::new(), None)
            .expect("finish lineage runtime");

        let loaded = read_lineage_runtime_report_with_hook(
            fixture.path(),
            "alpha-store",
            "identity-window",
            |path| fs::write(path, br#"{"stage":"replacement"}"#).expect("replace final report"),
        )
        .expect("final plain read observes replacement bytes");
        assert_eq!(loaded.stage, "replacement");
    }

    #[test]
    fn artifact_object_construction_preserves_call_order_stdin_and_exact_identity_environment() {
        let very_long_epoch = "7".repeat(256);
        let outputs = [
            Vec::new(),
            format!("{BLOB_A}\n").into_bytes(),
            Vec::new(),
            format!("{BLOB_B}\n").into_bytes(),
            Vec::new(),
            format!("{TREE}\n").into_bytes(),
            format!("\u{2003}{very_long_epoch}\u{2003}\n").into_bytes(),
            format!("{ARTIFACT}\n").into_bytes(),
        ];
        let parent_environment = vec![
            OsString::from("GIT_AUTHOR_NAME=obsolete"),
            OsString::from("git_author_name=case-preserved"),
            OsString::from("KEEP=first"),
            OsString::from("GIT_COMMITTER_DATE=obsolete"),
            OsString::from("KEEP=second"),
        ];
        let mut session = GitSession::new(
            FakeGitRunner::from_outputs(outputs),
            parent_environment.clone(),
        );
        let files = vec![
            RawThemeFile {
                path: b"assets/app.js".to_vec(),
                bytes: b"asset bytes".to_vec(),
                mode: 0o100644,
            },
            RawThemeFile {
                path: b"layout/theme.liquid".to_vec(),
                bytes: b"theme bytes".to_vec(),
                mode: 0o100755,
            },
        ];
        let root_hash = "a".repeat(64);
        let mut mutation = LineageMutation::default();
        let commit = create_artifact_commit(
            &mut session,
            Path::new("/synthetic/source"),
            Path::new("/synthetic/connected"),
            &files,
            Some(PARENT),
            "alpha-store",
            SOURCE,
            &root_hash,
            &mut mutation,
        )
        .expect("construct artifact object");
        assert_eq!(commit, ARTIFACT);
        assert_eq!(session.runner.calls.len(), 8);
        let expected_arguments = [
            vec![b"read-tree".to_vec(), b"--empty".to_vec()],
            vec![b"hash-object".to_vec(), b"-w".to_vec(), b"--stdin".to_vec()],
            vec![
                b"update-index".to_vec(),
                b"--add".to_vec(),
                b"--cacheinfo".to_vec(),
                format!("100644,{BLOB_A},assets/app.js").into_bytes(),
            ],
            vec![b"hash-object".to_vec(), b"-w".to_vec(), b"--stdin".to_vec()],
            vec![
                b"update-index".to_vec(),
                b"--add".to_vec(),
                b"--cacheinfo".to_vec(),
                format!("100755,{BLOB_B},layout/theme.liquid").into_bytes(),
            ],
            vec![b"write-tree".to_vec()],
            vec![
                b"show".to_vec(),
                b"-s".to_vec(),
                b"--format=%ct".to_vec(),
                SOURCE.as_bytes().to_vec(),
            ],
            vec![
                b"commit-tree".to_vec(),
                TREE.as_bytes().to_vec(),
                b"-p".to_vec(),
                PARENT.as_bytes().to_vec(),
            ],
        ];
        for (call, expected) in session.runner.calls.iter().zip(expected_arguments) {
            assert_eq!(argument_bytes(call), expected);
            assert_eq!(call.family, GitFamily::Output);
        }
        assert_eq!(
            session.runner.calls[1].stdin.as_deref(),
            Some(b"asset bytes".as_slice())
        );
        assert_eq!(
            session.runner.calls[3].stdin.as_deref(),
            Some(b"theme bytes".as_slice())
        );
        assert_eq!(
            session.runner.calls[7].stdin.as_deref(),
            Some(artifact_commit_message("alpha-store", SOURCE, &root_hash).as_bytes())
        );

        let index_entry = session.runner.calls[0]
            .environment
            .last()
            .expect("temporary index environment");
        let (index_key, index_value) = split_environment_entry(index_entry).expect("index pair");
        assert_eq!(index_key, OsString::from("GIT_INDEX_FILE"));
        for call in &session.runner.calls[..6] {
            assert_eq!(call.environment.last(), Some(index_entry));
        }
        assert!(!PathBuf::from(index_value).exists());
        assert_eq!(session.runner.calls[6].environment, parent_environment);

        let commit_environment = &session.runner.calls[7].environment;
        assert_eq!(
            &commit_environment[..3],
            [
                OsString::from("git_author_name=case-preserved"),
                OsString::from("KEEP=first"),
                OsString::from("KEEP=second"),
            ]
        );
        assert_eq!(
            &commit_environment[3..],
            [
                OsString::from(format!("GIT_AUTHOR_DATE=@{very_long_epoch} +0000")),
                OsString::from("GIT_AUTHOR_EMAIL=shopify-theme-composer.invalid"),
                OsString::from("GIT_AUTHOR_NAME=shopify-theme-composer[bot]"),
                OsString::from(format!("GIT_COMMITTER_DATE=@{very_long_epoch} +0000")),
                OsString::from("GIT_COMMITTER_EMAIL=shopify-theme-composer.invalid"),
                OsString::from("GIT_COMMITTER_NAME=shopify-theme-composer[bot]"),
            ]
        );
    }

    #[test]
    fn artifact_tree_is_gated_only_after_the_epoch_child_and_raw_epoch_is_not_reported() {
        let files = [RawThemeFile {
            path: b"layout/theme.liquid".to_vec(),
            bytes: b"theme".to_vec(),
            mode: 0o100644,
        }];
        let mut malformed_tree = GitSession::new(
            FakeGitRunner::from_outputs([
                Vec::new(),
                format!("{BLOB_A}\n").into_bytes(),
                Vec::new(),
                b"malformed-tree\n".to_vec(),
                b"123\n".to_vec(),
            ]),
            Vec::new(),
        );
        let mut malformed_tree_mutation = LineageMutation::default();
        assert!(
            create_artifact_commit(
                &mut malformed_tree,
                Path::new("/synthetic/source"),
                Path::new("/synthetic/connected"),
                &files,
                None,
                "alpha-store",
                SOURCE,
                &"a".repeat(64),
                &mut malformed_tree_mutation,
            )
            .is_err()
        );
        assert_eq!(malformed_tree.runner.calls.len(), 5);
        assert_eq!(
            argument_bytes(&malformed_tree.runner.calls[4]),
            [
                b"show".to_vec(),
                b"-s".to_vec(),
                b"--format=%ct".to_vec(),
                SOURCE.as_bytes().to_vec()
            ]
        );

        let raw_sentinel = "synthetic-sensitive-epoch";
        let mut malformed_epoch = GitSession::new(
            FakeGitRunner::from_outputs([
                Vec::new(),
                format!("{BLOB_A}\n").into_bytes(),
                Vec::new(),
                format!("{TREE}\n").into_bytes(),
                format!("{raw_sentinel}\n").into_bytes(),
            ]),
            Vec::new(),
        );
        let mut malformed_epoch_mutation = LineageMutation::default();
        let error = create_artifact_commit(
            &mut malformed_epoch,
            Path::new("/synthetic/source"),
            Path::new("/synthetic/connected"),
            &files,
            None,
            "alpha-store",
            SOURCE,
            &"a".repeat(64),
            &mut malformed_epoch_mutation,
        )
        .expect_err("reject nonnumeric epoch");
        assert!(!error.to_string().contains(raw_sentinel));
        assert_eq!(malformed_epoch.runner.calls.len(), 5);
    }

    #[test]
    fn low_level_validation_and_readiness_stop_before_history_in_frozen_order() {
        let fixture = tempfile::tempdir().expect("create lineage order fixture");
        fs::create_dir_all(fixture.path().join("dist/layout")).expect("create dist");
        fs::create_dir_all(fixture.path().join("source")).expect("create source");
        fs::create_dir_all(fixture.path().join("connected")).expect("create connected");
        let body = b"theme";
        fs::write(fixture.path().join("dist/layout/theme.liquid"), body).expect("write dist");
        let root_hash = raw_root_hash(&[(b"layout/theme.liquid", 0o100644, body)]);

        let mut invalid = lineage_options(fixture.path(), &root_hash);
        invalid.expected_parent = "invalid".to_owned();
        let mut invalid_session = GitSession::new(FakeGitRunner::default(), Vec::new());
        assert!(
            run_lineage_with_session(invalid, &mut invalid_session)
                .error
                .is_some()
        );
        assert!(invalid_session.runner.calls.is_empty());

        let dirty_outputs = [
            Ok(b"true\n".to_vec()),
            Ok(b"deploy/dev/alpha-store\n".to_vec()),
            Ok(format!("{PARENT}\n").into_bytes()),
            Ok(b" M layout/theme.liquid\n".to_vec()),
        ];
        let mut dirty_session =
            GitSession::new(FakeGitRunner::from_results(dirty_outputs), Vec::new());
        let dirty = run_lineage_with_session(
            lineage_options(fixture.path(), &root_hash),
            &mut dirty_session,
        );
        assert!(dirty.error.is_some());
        assert_eq!(dirty_session.runner.calls.len(), 4);
        assert_eq!(
            argument_bytes(&dirty_session.runner.calls[3]),
            [
                b"status".to_vec(),
                b"--porcelain".to_vec(),
                b"--untracked-files=all".to_vec(),
            ]
        );

        let listing = format!("100644 blob {BLOB_A}\tlayout/theme.liquid\0").into_bytes();
        let ancestry_outputs = [
            Ok(b"true\n".to_vec()),
            Ok(b"deploy/dev/alpha-store\n".to_vec()),
            Ok(format!("{PARENT}\n").into_bytes()),
            Ok(Vec::new()),
            Err(GitProcessError::exit(Some(128), Vec::new())),
            Ok(listing),
            Ok(body.to_vec()),
            Ok(format!("{TREE}\n").into_bytes()),
            Err(GitProcessError::exit(Some(7), Vec::new())),
        ];
        let mut ancestry_session =
            GitSession::new(FakeGitRunner::from_results(ancestry_outputs), Vec::new());
        let ancestry = run_lineage_with_session(
            lineage_options(fixture.path(), &root_hash),
            &mut ancestry_session,
        );
        assert_eq!(ancestry.error.expect("ancestry failure").exit_code(), 7);
        assert_eq!(ancestry_session.runner.calls.len(), 9);
        assert_eq!(
            ancestry_session.runner.calls[8].family,
            GitFamily::CombinedOutput
        );
        assert_eq!(
            argument_bytes(&ancestry_session.runner.calls[8]),
            [
                b"merge-base".to_vec(),
                b"--is-ancestor".to_vec(),
                PARENT.as_bytes().to_vec(),
                PARENT.as_bytes().to_vec(),
            ]
        );
        assert!(ancestry_session.runner.calls.iter().all(|call| {
            !argument_bytes(call)
                .iter()
                .any(|argument| argument == b"rev-list")
        }));
    }

    #[test]
    fn readback_paths_are_the_sorted_three_edge_union_and_unsafe_entries_fail_closed() {
        let lineage = test_lineage();
        let mut session = GitSession::new(
            FakeGitRunner::from_outputs([
                b"sections/z.liquid\0assets/renamed.css\0".to_vec(),
                b"sections/a.liquid\0sections/z.liquid\0".to_vec(),
                b"assets/original.css\0assets/renamed.css\0".to_vec(),
            ]),
            Vec::new(),
        );
        let paths = select_readback_paths(
            &mut session,
            Path::new("/synthetic/repository"),
            SOURCE,
            DEPLOY,
            &lineage,
        )
        .expect("select readback union");
        assert_eq!(
            paths,
            [
                "assets/original.css",
                "assets/renamed.css",
                "sections/a.liquid",
                "sections/z.liquid",
            ]
        );
        assert_eq!(session.runner.calls.len(), 3);
        let expected_pairs = [(SOURCE, DEPLOY), (PARENT, DEPLOY), (OLDER, ARTIFACT)];
        for (call, (from, to)) in session.runner.calls.iter().zip(expected_pairs) {
            assert_eq!(
                argument_bytes(call),
                [
                    b"diff".to_vec(),
                    b"--no-renames".to_vec(),
                    b"--name-only".to_vec(),
                    b"-z".to_vec(),
                    from.as_bytes().to_vec(),
                    to.as_bytes().to_vec(),
                    b"--".to_vec(),
                ]
            );
        }

        let mut unsafe_session = GitSession::new(
            FakeGitRunner::from_outputs([
                b"layout/theme.liquid\0assets/\xff.bin\0".to_vec(),
                Vec::new(),
                Vec::new(),
            ]),
            Vec::new(),
        );
        let failure = select_readback_paths(
            &mut unsafe_session,
            Path::new("/synthetic/repository"),
            SOURCE,
            DEPLOY,
            &lineage,
        )
        .expect_err("unsafe readback path must fail closed");
        assert_eq!(failure.safe_paths, ["layout/theme.liquid"]);
        assert!(failure.withheld);
        assert_eq!(failure.error.to_string(), "noncanonical-readback-path");
    }

    #[test]
    fn readback_zero_delta_prefers_layout_then_raw_lexical_first_and_rejects_empty_tree() {
        let lineage = test_lineage();
        let listing_with_layout = format!(
            "100644 blob {BLOB_A}\tsnippets/z.liquid\0\
             100644 blob {BLOB_B}\tlayout/theme.liquid\0"
        )
        .into_bytes();
        let mut with_layout = GitSession::new(
            FakeGitRunner::from_outputs([
                Vec::new(),
                Vec::new(),
                Vec::new(),
                listing_with_layout,
                b"snippet".to_vec(),
                b"layout".to_vec(),
                format!("{TREE}\n").into_bytes(),
            ]),
            Vec::new(),
        );
        assert_eq!(
            select_readback_paths(
                &mut with_layout,
                Path::new("/synthetic/repository"),
                SOURCE,
                DEPLOY,
                &lineage,
            )
            .expect("layout fallback"),
            ["layout/theme.liquid"]
        );

        let listing_without_layout = format!(
            "100644 blob {BLOB_A}\tsections/z.liquid\0\
             100644 blob {BLOB_B}\tassets/a.css\0"
        )
        .into_bytes();
        let mut without_layout = GitSession::new(
            FakeGitRunner::from_outputs([
                Vec::new(),
                Vec::new(),
                Vec::new(),
                listing_without_layout,
                b"section".to_vec(),
                b"asset".to_vec(),
                format!("{TREE}\n").into_bytes(),
            ]),
            Vec::new(),
        );
        assert_eq!(
            select_readback_paths(
                &mut without_layout,
                Path::new("/synthetic/repository"),
                SOURCE,
                DEPLOY,
                &lineage,
            )
            .expect("lexical fallback"),
            ["assets/a.css"]
        );

        let mut empty_tree = GitSession::new(
            FakeGitRunner::from_outputs([Vec::new(), Vec::new(), Vec::new(), Vec::new()]),
            Vec::new(),
        );
        let failure = select_readback_paths(
            &mut empty_tree,
            Path::new("/synthetic/repository"),
            SOURCE,
            DEPLOY,
            &lineage,
        )
        .expect_err("empty deploy tree cannot provide fallback");
        assert!(failure.error.to_string().contains("empty"));
    }
}
