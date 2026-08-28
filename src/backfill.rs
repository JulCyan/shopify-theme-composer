//! Backfill 的所有权、游标来源与机器可读报告合同。

pub mod dev_snapshot;
mod semantic_json;

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt as _;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

use serde::{Serialize, Serializer};

use crate::composition::plan::{
    CompositionPurpose, PreflightStatus, inspect_composition_for_purpose,
};
use crate::composition::tree::FrozenFile;
use crate::deploy::encoding::RuntimeTrace;
use crate::deploy::lineage::{ReusableLineageInspector, WorkflowGitSession};
use crate::deploy::options::{
    ParsedFlagToken, bool_value, parse_flag_token, scalar_value, string_value,
};
use crate::deploy::orchestrate::{DeployError, finalize_machine_output};
use crate::deploy::readback::shopify_json_source_bytes;
use crate::deploy::runtime::Run;
use crate::deploy::source::{BeginRunOptions, begin_runtime, inspect_source};
use crate::deploy::unicode15::{is_space, trim_space_bytes};
use crate::project::{ProjectStore, resolve_project_store};

use self::semantic_json::{
    COMPARISON_CONFLICT, COMPARISON_INVALID, COMPARISON_SEMANTIC_CHANGED, reconcile_optional_base,
    reconcile_three_way,
};

pub use crate::deploy::sync::SyncProcessContext as BackfillProcessContext;

pub const BACKFILL_STAGE: &str = "Shopify Theme Composer local backfill plan";

pub const BACKFILL_CANNOT_CLAIM: [&str; 6] = [
    "Backfill automation does not push or open a PR",
    "Backfill cursor is not advanced",
    "Deploy branch is not updated",
    "Live theme is not changed",
    "Remote theme changes outside the declared commit range are not processed",
    "all configured store rollouts have not been completed",
];

pub const CHANGE_KIND_ARTIFACT: &str = "artifact";
pub const CHANGE_KIND_OPERATIONAL: &str = "operational";
pub const CHANGE_KIND_UNKNOWN: &str = "unknown";
pub const GIT_MODE_REGULAR: &str = "100644";
pub const GIT_MODE_EXECUTABLE: &str = "100755";

const BACKFILL_CAPABILITY: &str = "backfill-plan";
const BACKFILL_REPORT_NAME: &str = "backfill-plan.json";

const SHOPIFY_BOT_NAME: &[u8] = b"shopify[bot]";
const SHOPIFY_BOT_EMAIL: &[u8] = b"79544226+shopify[bot]@users.noreply.github.com";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CursorPath {
    raw: Vec<u8>,
}

impl CursorPath {
    fn from_git(raw: &[u8]) -> Self {
        #[cfg(windows)]
        let raw = raw
            .iter()
            .map(|byte| if *byte == b'\\' { b'/' } else { *byte })
            .collect();
        #[cfg(not(windows))]
        let raw = raw.to_vec();
        Self { raw }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.raw
    }

    pub fn to_wire_string(&self) -> String {
        go_lossy_utf8(&self.raw)
    }

    fn as_argument(&self) -> OsString {
        os_string_from_bytes(&self.raw)
    }
}

impl Serialize for CursorPath {
    fn serialize<Serializer>(
        &self,
        serializer: Serializer,
    ) -> Result<Serializer::Ok, Serializer::Error>
    where
        Serializer: serde::Serializer,
    {
        serializer.serialize_str(&self.to_wire_string())
    }
}

impl From<&str> for CursorPath {
    fn from(value: &str) -> Self {
        Self::from_git(value.as_bytes())
    }
}

impl From<String> for CursorPath {
    fn from(value: String) -> Self {
        Self::from_git(value.as_bytes())
    }
}

impl Borrow<[u8]> for CursorPath {
    fn borrow(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl PartialEq<str> for CursorPath {
    fn eq(&self, other: &str) -> bool {
        self.raw == other.as_bytes()
    }
}

impl PartialEq<&str> for CursorPath {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl fmt::Display for CursorPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_wire_string())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CursorCommit {
    raw: Vec<u8>,
}

impl CursorCommit {
    fn from_bytes(raw: impl Into<Vec<u8>>) -> Self {
        Self { raw: raw.into() }
    }

    fn empty() -> Self {
        Self { raw: Vec::new() }
    }

    fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.raw
    }

    pub fn to_wire_string(&self) -> String {
        go_lossy_utf8(&self.raw)
    }

    fn as_argument(&self) -> OsString {
        os_string_from_bytes(&self.raw)
    }

    fn with_prefix(&self, prefix: &[u8]) -> OsString {
        let mut raw = Vec::with_capacity(prefix.len() + self.raw.len());
        raw.extend_from_slice(prefix);
        raw.extend_from_slice(&self.raw);
        os_string_from_bytes(&raw)
    }

    fn with_suffix(&self, suffix: &[u8]) -> OsString {
        let mut raw = Vec::with_capacity(self.raw.len() + suffix.len());
        raw.extend_from_slice(&self.raw);
        raw.extend_from_slice(suffix);
        os_string_from_bytes(&raw)
    }
}

impl From<&str> for CursorCommit {
    fn from(value: &str) -> Self {
        Self::from_bytes(value.as_bytes().to_vec())
    }
}

impl From<String> for CursorCommit {
    fn from(value: String) -> Self {
        Self::from_bytes(value.into_bytes())
    }
}

impl Serialize for CursorCommit {
    fn serialize<Serializer>(
        &self,
        serializer: Serializer,
    ) -> Result<Serializer::Ok, Serializer::Error>
    where
        Serializer: serde::Serializer,
    {
        serializer.serialize_str(&self.to_wire_string())
    }
}

impl PartialEq<str> for CursorCommit {
    fn eq(&self, other: &str) -> bool {
        self.raw == other.as_bytes()
    }
}

impl PartialEq<&str> for CursorCommit {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl PartialEq<String> for CursorCommit {
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}

impl fmt::Display for CursorCommit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_wire_string())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackfillError {
    context: String,
    exit_code: Option<i32>,
}

impl BackfillError {
    fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            exit_code: None,
        }
    }

    fn process(context: impl Into<String>, exit_code: Option<i32>) -> Self {
        Self {
            context: context.into(),
            exit_code,
        }
    }

    pub const fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }
}

impl fmt::Display for BackfillError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for BackfillError {}

#[derive(Debug)]
pub struct BackfillOutput {
    pub report: Report,
    pub trace: RuntimeTrace,
    pub machine_json: String,
    pub json_requested: bool,
    pub result_error: Option<BackfillError>,
}

#[derive(Clone, Debug)]
pub struct PreparedBackfill {
    report: Report,
    writes: Vec<PreparedWrite>,
    root: PathBuf,
    apply: bool,
    preflight_error: Option<BackfillError>,
    governance_commit: String,
    require_stable_governance: bool,
}

impl PreparedBackfill {
    pub fn report(&self) -> Report {
        self.report.clone()
    }

    pub fn prepared_writes(&self) -> &[PreparedWrite] {
        &self.writes
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedBackfillArguments {
    pub root: PathBuf,
    pub store: String,
    pub deploy_ref: String,
    pub cursor: String,
    pub run_id: String,
    pub apply: bool,
    pub json: bool,
}

impl Default for ParsedBackfillArguments {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            store: String::new(),
            deploy_ref: String::new(),
            cursor: String::new(),
            run_id: String::new(),
            apply: false,
            json: false,
        }
    }
}

pub fn parse_backfill_arguments(
    arguments: Vec<OsString>,
) -> Result<ParsedBackfillArguments, BackfillError> {
    let arguments = arguments
        .into_iter()
        .filter(|argument| argument != "--")
        .collect::<Vec<_>>();
    let mut parsed = ParsedBackfillArguments::default();
    let mut index = 0usize;
    while index < arguments.len() {
        let token = parse_flag_token(&arguments[index]).map_err(backfill_option_error)?;
        let ParsedFlagToken::Flag { name, inline_value } = token else {
            break;
        };
        index += 1;
        match name.as_str() {
            "h" | "help" => return Err(BackfillError::new("flag: help requested")),
            "root" => {
                parsed.root = PathBuf::from(
                    scalar_value(&arguments, &mut index, inline_value, "root")
                        .map_err(backfill_option_error)?,
                );
            }
            "store" => {
                parsed.store = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "store")
                        .map_err(backfill_option_error)?,
                    "store",
                )
                .map_err(backfill_option_error)?;
            }
            "deploy-ref" => {
                parsed.deploy_ref = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "deploy-ref")
                        .map_err(backfill_option_error)?,
                    "deploy-ref",
                )
                .map_err(backfill_option_error)?;
            }
            "cursor" => {
                parsed.cursor = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "cursor")
                        .map_err(backfill_option_error)?,
                    "cursor",
                )
                .map_err(backfill_option_error)?;
            }
            "run-id" => {
                parsed.run_id = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "run-id")
                        .map_err(backfill_option_error)?,
                    "run-id",
                )
                .map_err(backfill_option_error)?;
            }
            "apply" => {
                parsed.apply = bool_value(inline_value, "apply").map_err(backfill_option_error)?;
            }
            "json" => {
                parsed.json = bool_value(inline_value, "json").map_err(backfill_option_error)?;
            }
            _ => {
                return Err(BackfillError::new(format!(
                    "flag provided but not defined: -{name}"
                )));
            }
        }
    }
    Ok(parsed)
}

pub fn validate_backfill_arguments(parsed: &ParsedBackfillArguments) -> Result<(), BackfillError> {
    if parsed.store.is_empty() {
        return Err(BackfillError::new("--store is required"));
    }
    if parsed.deploy_ref.is_empty() {
        return Err(BackfillError::new("--deploy-ref is required"));
    }
    if parsed.cursor.is_empty() {
        return Err(BackfillError::new("--cursor is required"));
    }
    Ok(())
}

fn backfill_option_error(error: impl fmt::Display) -> BackfillError {
    BackfillError::new(error.to_string())
}

pub fn run_backfill_arguments(arguments: Vec<OsString>) -> Result<BackfillOutput, BackfillError> {
    let parsed = parse_backfill_arguments(arguments)?;
    validate_backfill_arguments(&parsed)?;

    let begun = begin_runtime(BeginRunOptions {
        root: parsed.root.clone(),
        capability: BACKFILL_CAPABILITY.to_owned(),
        store_id: parsed.store.clone(),
        run_id: parsed.run_id.clone(),
        remote_write: false,
    })
    .map_err(backfill_option_error)?;
    let runtime_cannot_claim = begun.provenance.cannot_claim.clone();
    let mut runtime = begun.run;
    let mut report = empty_runtime_report();
    let operation_error = match prepare_backfill(&parsed, &runtime) {
        Ok(prepared) => {
            report = prepared.report();
            match execute_prepared_backfill(&prepared) {
                Ok(executed) => {
                    report = executed;
                    validate_backfill_plan_source_stable(&parsed.root, &runtime, &report).err()
                }
                Err(error) => Some(error),
            }
        }
        Err(error) => Some(error),
    };
    let deploy_operation_error = operation_error
        .as_ref()
        .map(|error| DeployError::with_exit_code(error.to_string(), error.exit_code()));
    let (trace, machine_json, final_error) = finalize_machine_output(
        &mut runtime,
        BACKFILL_CAPABILITY,
        &parsed.store,
        BACKFILL_REPORT_NAME,
        &report,
        deploy_operation_error.as_ref(),
        runtime_cannot_claim,
    );
    let result_error = final_error
        .map(|error| BackfillError::process(error.to_string(), error.discovered_exit_code()));
    Ok(BackfillOutput {
        report,
        trace,
        machine_json,
        json_requested: parsed.json,
        result_error,
    })
}

pub fn render_backfill_human(output: &BackfillOutput) -> String {
    let accepted = output
        .report
        .accepted_paths
        .as_deref()
        .map_or(0, <[PathDecision]>::len);
    let rejected = output
        .report
        .rejected_paths
        .as_deref()
        .map_or(0, <[PathDecision]>::len);
    format!(
        "backfill plan for {}: range={} accepted={} rejected={} apply={} remote_write={}\nruntime run: {}\n",
        output.report.store,
        output.report.commit_range,
        accepted,
        rejected,
        output.report.apply,
        output.report.remote_write,
        output.trace.run_root,
    )
}

fn empty_runtime_report() -> Report {
    Report {
        stage: String::new(),
        store: String::new(),
        shopify_store: String::new(),
        source_branch: String::new(),
        source_commit: String::new(),
        cursor_ref: String::new(),
        cursor_commit: String::new(),
        deploy_ref: String::new(),
        commit_range: String::new(),
        head_commit: String::new(),
        apply: false,
        remote_write: false,
        accepted_paths: None,
        rejected_paths: None,
        semantic_diff_summary: None,
        path_provenance: Vec::new(),
        artifact_excluded_paths: Vec::new(),
        cannot_claim: Vec::new(),
    }
}

pub fn prepare_backfill(
    options: &ParsedBackfillArguments,
    runtime: &Run,
) -> Result<PreparedBackfill, BackfillError> {
    let project =
        resolve_project_store(&options.root, &options.store).map_err(backfill_option_error)?;
    let root = absolute_path(&options.root)?;
    let mut git = WorkflowGitSession::default();
    let cursor_commit = resolve_requested_commit(
        &mut git,
        &options.root,
        &options.cursor,
        "resolve backfill cursor",
    )?;
    let deploy_commit = resolve_requested_commit(
        &mut git,
        &options.root,
        &options.deploy_ref,
        "resolve deploy ref",
    )?;
    let source_branch = current_backfill_branch(&mut git, &options.root)?;
    let governance_commit = resolve_requested_commit(
        &mut git,
        &options.root,
        "HEAD",
        "resolve source owner commit",
    )?;
    let window = analyze_cursor_window(
        &options.root,
        &options.store,
        &cursor_commit,
        &deploy_commit,
    )?;

    let require_stable_governance = requires_materialized_locale(&window, &project);
    let (apply_governance_commit, materialized_files) = if require_stable_governance {
        let frozen_commit =
            stable_locale_governance_commit(&options.root, &options.store, runtime)?;
        let files = freeze_materialized_files(&options.root, &frozen_commit, &options.store)?;
        (frozen_commit, files)
    } else {
        (String::new(), Vec::new())
    };
    let semantic = prepare_semantic_plan(SemanticPrepareOptions {
        root: &options.root,
        store_overlay_path: &project.store.overlay_path,
        default_base_commit: &cursor_commit,
        candidate_commit: &deploy_commit,
        window: &window,
        materialized_files: &materialized_files,
    })?;
    let preflight_error =
        apply_preflight_error(options.apply, &semantic, &project.store.overlay_path);
    let report = Report {
        stage: BACKFILL_STAGE.to_owned(),
        store: options.store.clone(),
        shopify_store: project.store.shopify_store,
        source_branch,
        source_commit: governance_commit,
        cursor_ref: options.cursor.clone(),
        cursor_commit,
        deploy_ref: options.deploy_ref.clone(),
        commit_range: format!("{}..{}", options.cursor, options.deploy_ref),
        head_commit: deploy_commit,
        apply: options.apply,
        remote_write: false,
        accepted_paths: nullable_vec(semantic.accepted_paths.clone()),
        rejected_paths: nullable_vec(semantic.rejected_paths.clone()),
        semantic_diff_summary: nullable_vec(semantic.semantic_diff_summary.clone()),
        path_provenance: window.provenance,
        artifact_excluded_paths: window.artifact_excluded_paths,
        cannot_claim: BACKFILL_CANNOT_CLAIM.map(str::to_owned).to_vec(),
    };
    Ok(PreparedBackfill {
        report,
        writes: semantic.prepared_writes,
        root,
        apply: options.apply,
        preflight_error,
        governance_commit: apply_governance_commit,
        require_stable_governance,
    })
}

fn resolve_requested_commit(
    git: &mut WorkflowGitSession,
    root: &Path,
    reference: &str,
    context: &str,
) -> Result<String, BackfillError> {
    resolve_commit(git, root, &CursorCommit::from(reference), b"")
        .map(|commit| commit.to_wire_string())
        .map_err(|error| error.with_context(context))
}

fn current_backfill_branch(
    git: &mut WorkflowGitSession,
    root: &Path,
) -> Result<String, BackfillError> {
    let output = run_git(
        git,
        root,
        ["rev-parse".into(), "--abbrev-ref".into(), "HEAD".into()],
        "resolve source owner branch",
    )?;
    let branch = go_lossy_utf8(trim_space_bytes(&output));
    if branch.is_empty() {
        return Err(BackfillError::new(
            "resolve source owner branch: empty branch",
        ));
    }
    Ok(branch)
}

fn nullable_vec<T>(values: Vec<T>) -> Option<Vec<T>> {
    (!values.is_empty()).then_some(values)
}

fn apply_preflight_error(
    apply: bool,
    semantic: &SemanticBatchPlan,
    store_overlay_path: &str,
) -> Option<BackfillError> {
    if !apply {
        return None;
    }
    let mut decisions = BTreeMap::new();
    for decision in semantic
        .accepted_paths
        .iter()
        .chain(semantic.rejected_paths.iter())
    {
        decisions.insert(decision.path.as_str(), decision);
    }
    let mut error = None;
    for decision in decisions.into_values() {
        if decision.reason == "unknown_provenance_deferred"
            && classify_path(&decision.path, store_overlay_path).status == "accepted"
        {
            error = Some(BackfillError::new(format!(
                "cannot apply with unknown provenance routine JSON {:?}",
                decision.path
            )));
            continue;
        }
        if decision.reason == "candidate_deletion_deferred" {
            error = Some(BackfillError::new(format!(
                "cannot apply candidate deletion {}: candidate path was deleted",
                decision.path
            )));
            continue;
        }
        if let Some(summary) = decision
            .semantic
            .as_ref()
            .filter(|summary| !summary.error.is_empty())
        {
            error = Some(BackfillError::new(format!(
                "cannot apply {}: {}",
                decision.path, summary.error
            )));
        }
    }
    error
}

fn requires_materialized_locale(window: &CursorWindow, project: &ProjectStore) -> bool {
    window.operational_paths.iter().any(|path| {
        let decision = classify_path(&path.to_wire_string(), &project.store.overlay_path);
        decision.status == "accepted"
            && is_direct_child_with_suffix(&decision.path, "locales", ".json")
    })
}

fn stable_locale_governance_commit(
    root: &Path,
    store: &str,
    runtime: &Run,
) -> Result<String, BackfillError> {
    if runtime.store_id() != store || runtime.capability() != BACKFILL_CAPABILITY {
        return Err(BackfillError::new(
            "locale governance runtime identity mismatch",
        ));
    }
    let mut git = WorkflowGitSession::default();
    let expected = resolve_requested_commit(
        &mut git,
        root,
        runtime.source_commit(),
        "resolve locale governance runtime source commit",
    )?;
    let current = inspect_source(root).map_err(|error| {
        BackfillError::process(
            format!("inspect locale governance source: {error}"),
            error.exit_code(),
        )
    })?;
    if runtime.source_worktree_dirty()
        || runtime.source_detached()
        || current.commit != expected
        || current.worktree_dirty
        || current.detached
    {
        return Err(BackfillError::new(
            "locale governance runtime source is not stable",
        ));
    }
    Ok(expected)
}

pub fn execute_prepared_backfill(prepared: &PreparedBackfill) -> Result<Report, BackfillError> {
    let report = prepared.report();
    if !prepared.apply {
        return Ok(report);
    }
    if let Some(error) = prepared.preflight_error.as_ref() {
        return Err(error.clone());
    }
    verify_prepared_governance_source(prepared)?;
    verify_prepared_preimages(prepared)?;

    let patch = build_binary_patch(prepared)?;
    verify_prepared_governance_source(prepared)?;
    verify_prepared_preimages(prepared)?;
    if !patch.is_empty() {
        let mut git = WorkflowGitSession::default();
        run_git_with_input(
            &mut git,
            &prepared.root,
            [
                "apply".into(),
                "--binary".into(),
                "--whitespace=nowarn".into(),
                "-".into(),
            ],
            &patch,
            "apply frozen backfill patch",
        )?;
    }
    Ok(report)
}

fn verify_prepared_governance_source(prepared: &PreparedBackfill) -> Result<(), BackfillError> {
    if !prepared.require_stable_governance {
        return Ok(());
    }
    let current = inspect_source(&prepared.root).map_err(|error| {
        BackfillError::process(
            format!("reinspect locale governance source: {error}"),
            error.exit_code(),
        )
    })?;
    if current.commit != prepared.governance_commit || current.worktree_dirty || current.detached {
        return Err(BackfillError::new(format!(
            "locale governance source is not stable: expected_commit={} current_commit={} dirty={} detached={}",
            prepared.governance_commit, current.commit, current.worktree_dirty, current.detached,
        )));
    }
    Ok(())
}

fn verify_prepared_preimages(prepared: &PreparedBackfill) -> Result<(), BackfillError> {
    for write in &prepared.writes {
        validate_prepared_target(&prepared.root, write)?;
    }
    Ok(())
}

fn validate_prepared_target(root: &Path, write: &PreparedWrite) -> Result<(), BackfillError> {
    let relative = prepared_target_path(write)?;
    let target = root.join(&relative);
    reject_symlinks_below(root, &target, "prepared target path").map_err(|error| {
        BackfillError::new(format!(
            "backfill target {} changed after backfill prepare: {error}",
            write.relative_path
        ))
    })?;
    let (content, exists) = match fs::read(&target) {
        Ok(content) => (content, true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), false),
        Err(error) => {
            return Err(BackfillError::new(format!(
                "backfill target {} changed after backfill prepare: {error}",
                write.relative_path
            )));
        }
    };
    if exists != write.target_exists || content != write.target_content {
        return Err(BackfillError::new(format!(
            "backfill target {} changed after backfill prepare",
            write.relative_path
        )));
    }
    let mode = if exists {
        filesystem_git_mode(&target).map_err(|error| {
            BackfillError::new(format!(
                "backfill target {} changed after backfill prepare: {error}",
                write.relative_path
            ))
        })?
    } else {
        String::new()
    };
    if mode != write.target_mode {
        return Err(BackfillError::new(format!(
            "backfill target {} mode changed after backfill prepare",
            write.relative_path
        )));
    }
    Ok(())
}

fn build_binary_patch(prepared: &PreparedBackfill) -> Result<Vec<u8>, BackfillError> {
    let head_commit = if prepared.governance_commit.is_empty() {
        let mut git = WorkflowGitSession::default();
        resolve_requested_commit(
            &mut git,
            &prepared.root,
            "HEAD",
            "resolve backfill patch source commit",
        )?
    } else {
        prepared.governance_commit.clone()
    };
    let transaction = begin_detached_worktree(&prepared.root, &head_commit)?;
    let operation = build_binary_patch_in_worktree(&transaction.worktree, &prepared.writes);
    let cleanup = close_detached_worktree(&transaction);
    match (operation, cleanup) {
        (Ok(patch), Ok(())) => Ok(patch),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup_error)) => Err(BackfillError::process(
            format!("{error}; additionally {cleanup_error}"),
            error.exit_code(),
        )),
    }
}

struct DetachedBackfillWorktree {
    repository: PathBuf,
    container: PathBuf,
    worktree: PathBuf,
}

fn begin_detached_worktree(
    root: &Path,
    commit: &str,
) -> Result<DetachedBackfillWorktree, BackfillError> {
    let parent = root
        .parent()
        .ok_or_else(|| BackfillError::new("backfill project root has no parent directory"))?;
    let base = root
        .file_name()
        .ok_or_else(|| BackfillError::new("backfill project root has no final component"))?
        .to_string_lossy();
    let prefix = format!(".{base}-backfill-transaction-");
    for entry in fs::read_dir(parent)
        .map_err(|error| BackfillError::new(format!("inspect backfill transactions: {error}")))?
    {
        let entry = entry.map_err(|error| {
            BackfillError::new(format!("inspect backfill transaction entry: {error}"))
        })?;
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let retained = entry.path();
            return Err(BackfillError::new(format!(
                "stale backfill transaction at {}; recover with git -C {} worktree remove --force {}, then remove the empty transaction directory",
                retained.display(),
                root.display(),
                retained.join("worktree").display(),
            )));
        }
    }

    let mut container = None;
    for _ in 0..32 {
        let mut random = [0_u8; 8];
        getrandom::fill(&mut random)
            .map_err(|_| BackfillError::new("create detached backfill transaction"))?;
        let suffix = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let candidate = parent.join(format!("{prefix}{suffix}"));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                container = Some(candidate);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(BackfillError::new(format!(
                    "create detached backfill transaction: {error}"
                )));
            }
        }
    }
    let container = container
        .ok_or_else(|| BackfillError::new("create unique detached backfill transaction"))?;
    let transaction = DetachedBackfillWorktree {
        repository: root.to_path_buf(),
        worktree: container.join("worktree"),
        container,
    };
    let mut git = WorkflowGitSession::default();
    if let Err(error) = run_git(
        &mut git,
        &transaction.repository,
        [
            "worktree".into(),
            "add".into(),
            "--detach".into(),
            transaction.worktree.as_os_str().to_owned(),
            commit.into(),
        ],
        "create detached backfill worktree",
    ) {
        return match fs::remove_dir(&transaction.container) {
            Ok(()) => Err(error),
            Err(cleanup_error) => Err(BackfillError::process(
                format!(
                    "{error}; transaction retained at {}: {cleanup_error}",
                    transaction.container.display()
                ),
                error.exit_code(),
            )),
        };
    }
    Ok(transaction)
}

fn close_detached_worktree(transaction: &DetachedBackfillWorktree) -> Result<(), BackfillError> {
    let mut git = WorkflowGitSession::default();
    run_git(
        &mut git,
        &transaction.repository,
        [
            "worktree".into(),
            "remove".into(),
            "--force".into(),
            transaction.worktree.as_os_str().to_owned(),
        ],
        "remove detached backfill worktree",
    )
    .map_err(|error| {
        BackfillError::process(
            format!(
                "backfill transaction cleanup failed at {}; recover with git -C {} worktree remove --force {}: {error}",
                transaction.container.display(),
                transaction.repository.display(),
                transaction.worktree.display(),
            ),
            error.exit_code(),
        )
    })?;
    fs::remove_dir(&transaction.container).map_err(|error| {
        BackfillError::new(format!(
            "backfill transaction cleanup left empty directory {}: {error}",
            transaction.container.display()
        ))
    })
}

fn build_binary_patch_in_worktree(
    worktree: &Path,
    writes: &[PreparedWrite],
) -> Result<Vec<u8>, BackfillError> {
    let mut git = WorkflowGitSession::default();
    materialize_private_writes(worktree, writes, false)?;
    let paths = add_prepared_paths(&mut git, worktree, writes, false)?;
    let before = run_git(
        &mut git,
        worktree,
        ["write-tree".into()],
        "write frozen backfill preimage tree",
    )?;
    materialize_private_writes(worktree, writes, true)?;
    add_prepared_paths(&mut git, worktree, writes, true)?;
    let after = run_git(
        &mut git,
        worktree,
        ["write-tree".into()],
        "write frozen backfill desired tree",
    )?;
    let before = go_lossy_utf8(trim_space_bytes(&before));
    let after = go_lossy_utf8(trim_space_bytes(&after));
    if before == after {
        return Ok(Vec::new());
    }
    let mut arguments = vec![
        "diff".into(),
        "--binary".into(),
        "--full-index".into(),
        "--no-ext-diff".into(),
        before.into(),
        after.into(),
        "--".into(),
    ];
    arguments.extend(paths.into_iter().map(OsString::from));
    run_git_arguments(
        &mut git,
        worktree,
        arguments,
        "build frozen binary backfill patch",
    )
}

fn materialize_private_writes(
    worktree: &Path,
    writes: &[PreparedWrite],
    desired: bool,
) -> Result<(), BackfillError> {
    for write in writes {
        let relative = prepared_target_path(write)?;
        let (exists, content, mode) = if desired {
            (
                true,
                write.materialized_content.as_slice(),
                write.desired_mode.as_str(),
            )
        } else {
            (
                write.target_exists,
                write.target_content.as_slice(),
                write.target_mode.as_str(),
            )
        };
        write_private_target(worktree, &relative, exists, content, mode).map_err(|error| {
            BackfillError::new(format!(
                "materialize frozen {} {}: {error}",
                if desired { "write" } else { "preimage" },
                relative
            ))
        })?;
    }
    Ok(())
}

fn add_prepared_paths(
    git: &mut WorkflowGitSession,
    worktree: &Path,
    writes: &[PreparedWrite],
    desired: bool,
) -> Result<Vec<String>, BackfillError> {
    let mut paths = Vec::with_capacity(writes.len());
    let mut stage_paths = Vec::with_capacity(writes.len());
    for write in writes {
        let relative = prepared_target_path(write)?;
        paths.push(relative.clone());
        if desired || write.target_exists {
            stage_paths.push(relative);
        }
    }
    if !stage_paths.is_empty() {
        let mut arguments = vec!["add".into(), "-A".into(), "--".into()];
        arguments.extend(stage_paths.into_iter().map(OsString::from));
        run_git_arguments(git, worktree, arguments, "stage frozen backfill paths")?;
    }
    for write in writes {
        let (exists, mode) = if desired {
            (true, write.desired_mode.as_str())
        } else {
            (write.target_exists, write.target_mode.as_str())
        };
        if !exists {
            continue;
        }
        let relative = prepared_target_path(write)?;
        let chmod = match mode {
            GIT_MODE_REGULAR => "--chmod=-x",
            GIT_MODE_EXECUTABLE => "--chmod=+x",
            _ => {
                return Err(BackfillError::new(format!(
                    "unsupported frozen Git mode {mode:?}"
                )));
            }
        };
        run_git(
            git,
            worktree,
            [
                "update-index".into(),
                chmod.into(),
                "--".into(),
                relative.into(),
            ],
            "set frozen backfill path mode",
        )?;
    }
    Ok(paths)
}

fn prepared_target_path(write: &PreparedWrite) -> Result<String, BackfillError> {
    let Some(clean) = clean_theme_path(&write.target_path) else {
        return Err(BackfillError::new(format!(
            "invalid frozen backfill target path {:?}",
            write.target_path
        )));
    };
    Ok(clean)
}

fn write_private_target(
    worktree: &Path,
    relative: &str,
    exists: bool,
    content: &[u8],
    mode: &str,
) -> Result<(), BackfillError> {
    let target = worktree.join(relative);
    match fs::symlink_metadata(&target) {
        Ok(metadata) if metadata.is_dir() => {
            return Err(BackfillError::new("private target is a directory"));
        }
        Ok(_) => fs::remove_file(&target)
            .map_err(|error| BackfillError::new(format!("remove private target: {error}")))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(BackfillError::new(format!(
                "inspect private target: {error}"
            )));
        }
    }
    if !exists {
        return Ok(());
    }
    private_mode(mode)?;
    let parent = target
        .parent()
        .ok_or_else(|| BackfillError::new("private target has no parent"))?;
    fs::create_dir_all(parent)
        .map_err(|error| BackfillError::new(format!("create private target parent: {error}")))?;
    fs::write(&target, content)
        .map_err(|error| BackfillError::new(format!("write private target: {error}")))?;
    set_private_mode(&target, mode)
}

fn private_mode(mode: &str) -> Result<u32, BackfillError> {
    match mode {
        GIT_MODE_REGULAR => Ok(0o644),
        GIT_MODE_EXECUTABLE => Ok(0o755),
        _ => Err(BackfillError::new(format!(
            "unsupported frozen Git mode {mode:?}"
        ))),
    }
}

#[cfg(unix)]
fn set_private_mode(path: &Path, mode: &str) -> Result<(), BackfillError> {
    fs::set_permissions(path, fs::Permissions::from_mode(private_mode(mode)?))
        .map_err(|error| BackfillError::new(format!("set private target mode: {error}")))
}

#[cfg(not(unix))]
fn set_private_mode(_path: &Path, mode: &str) -> Result<(), BackfillError> {
    private_mode(mode).map(|_| ())
}

struct TemporaryFrozenRepository {
    parent: PathBuf,
    root: PathBuf,
}

impl TemporaryFrozenRepository {
    fn create() -> Result<Self, BackfillError> {
        for _ in 0..32 {
            let mut random = [0_u8; 16];
            getrandom::fill(&mut random)
                .map_err(|_| BackfillError::new("create frozen materialized owner directory"))?;
            let suffix = random
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let parent = std::env::temp_dir().join(format!(
                "shopify-theme-composer-backfill-materialized-{suffix}"
            ));
            match fs::create_dir(&parent) {
                Ok(()) => {
                    return Ok(Self {
                        root: parent.join("repo"),
                        parent,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(BackfillError::new(format!(
                        "create frozen materialized owner directory: {error}"
                    )));
                }
            }
        }
        Err(BackfillError::new(
            "create unique frozen materialized owner directory",
        ))
    }
}

impl Drop for TemporaryFrozenRepository {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.parent);
    }
}

fn freeze_materialized_files(
    root: &Path,
    commit: &str,
    store: &str,
) -> Result<Vec<FrozenFile>, BackfillError> {
    let frozen = TemporaryFrozenRepository::create()?;
    let mut git = WorkflowGitSession::default();
    run_git(
        &mut git,
        Path::new("."),
        [
            "clone".into(),
            "--quiet".into(),
            "--shared".into(),
            "--no-checkout".into(),
            root.as_os_str().to_owned(),
            frozen.root.as_os_str().to_owned(),
        ],
        "clone frozen materialized owner commit",
    )?;
    run_git(
        &mut git,
        &frozen.root,
        [
            "checkout".into(),
            "--quiet".into(),
            "--detach".into(),
            commit.into(),
        ],
        "checkout frozen materialized owner commit",
    )?;
    let plan = inspect_composition_for_purpose(&frozen.root, store, CompositionPurpose::Backfill)
        .map_err(|error| {
        BackfillError::process(
            format!("inspect frozen materialized owner commit: {error}"),
            Some(error.exit_code()),
        )
    })?;
    if plan.preflight_status() != PreflightStatus::Ready {
        return Err(BackfillError::new(
            "frozen materialized owner commit is not ready",
        ));
    }
    Ok(plan.files().to_vec())
}

fn validate_backfill_plan_source_stable(
    root: &Path,
    runtime: &Run,
    report: &Report,
) -> Result<(), BackfillError> {
    let accepted = report.accepted_paths.as_deref().unwrap_or_default();
    if !accepted
        .iter()
        .any(|decision| is_direct_child_with_suffix(&decision.path, "locales", ".json"))
    {
        return Ok(());
    }
    if runtime.source_worktree_dirty() || runtime.source_detached() {
        return Err(BackfillError::new(format!(
            "locale backfill requires a clean attached source at runtime start: dirty={} detached={}",
            runtime.source_worktree_dirty(),
            runtime.source_detached(),
        )));
    }
    let current = inspect_source(root).map_err(|error| {
        BackfillError::process(
            format!("reinspect source after locale backfill: {error}"),
            error.exit_code(),
        )
    })?;
    if current.commit != runtime.source_commit() || current.detached {
        return Err(BackfillError::new("source changed during locale backfill"));
    }

    let expected = if report.apply {
        accepted
            .iter()
            .filter(|decision| {
                decision
                    .semantic
                    .as_ref()
                    .is_some_and(|semantic| semantic.write_action == "written")
                    && !decision.target_path.is_empty()
            })
            .map(|decision| decision.target_path.clone())
            .collect::<BTreeSet<_>>()
    } else {
        BTreeSet::new()
    };
    let actual = backfill_worktree_write_paths(root)?;
    if actual != expected {
        return Err(BackfillError::new(
            "locale backfill worktree changes do not match planned writes",
        ));
    }
    Ok(())
}

fn backfill_worktree_write_paths(root: &Path) -> Result<BTreeSet<String>, BackfillError> {
    let output = run_git_stdout(
        root,
        [
            "status".into(),
            "--porcelain=v1".into(),
            "-z".into(),
            "--untracked-files=all".into(),
            "--".into(),
        ],
        "inspect locale backfill worktree paths",
    )?;
    let mut paths = BTreeSet::new();
    for record in output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        if record.len() < 4 || record[2] != b' ' {
            return Err(BackfillError::new(
                "inspect locale backfill worktree paths: malformed porcelain record",
            ));
        }
        if &record[..2] != b" M" && &record[..2] != b"??" {
            return Err(BackfillError::new(
                "locale backfill worktree contains unsupported status",
            ));
        }
        let relative = go_lossy_utf8(&record[3..]);
        if relative.is_empty() || relative.starts_with("../") || Path::new(&relative).is_absolute()
        {
            return Err(BackfillError::new(
                "locale backfill worktree contains invalid path",
            ));
        }
        paths.insert(relative);
    }
    Ok(paths)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CommitChange {
    pub commit: CursorCommit,
    pub parent: CursorCommit,
    pub kind: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PathProvenance {
    pub path: CursorPath,
    #[serde(skip_serializing_if = "CursorCommit::is_empty")]
    pub first_operational_base: CursorCommit,
    #[serde(skip_serializing_if = "CursorCommit::is_empty")]
    pub semantic_base: CursorCommit,
    pub latest_kind: String,
    #[serde(skip_serializing_if = "is_false")]
    pub retained_operational: bool,
    pub changes: Vec<CommitChange>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CursorWindow {
    pub operational_paths: Vec<CursorPath>,
    pub artifact_excluded_paths: Vec<CursorPath>,
    pub deferred_paths: Vec<CursorPath>,
    pub base_by_path: BTreeMap<CursorPath, CursorCommit>,
    pub deferred_reason_by_path: BTreeMap<CursorPath, String>,
    pub provenance: Vec<PathProvenance>,
}

impl CursorWindow {
    fn empty() -> Self {
        Self {
            operational_paths: Vec::new(),
            artifact_excluded_paths: Vec::new(),
            deferred_paths: Vec::new(),
            base_by_path: BTreeMap::new(),
            deferred_reason_by_path: BTreeMap::new(),
            provenance: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PathDecision {
    pub path: String,
    pub target_bucket: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_path: String,
    pub status: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticSummary>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SemanticSummary {
    pub path: String,
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub comparison: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub write_action: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub json_pointers: Vec<String>,
    pub semantic_equal: bool,
    pub changed: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticFileSnapshot {
    pub bytes: Vec<u8>,
    pub exists: bool,
    pub mode: String,
}

impl SemanticFileSnapshot {
    fn absent() -> Self {
        Self {
            bytes: Vec::new(),
            exists: false,
            mode: String::new(),
        }
    }

    fn from_blob(mode: String, bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            exists: true,
            mode,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticPathRequest {
    pub decision: PathDecision,
    pub candidate: SemanticFileSnapshot,
    pub base: SemanticFileSnapshot,
    pub target: SemanticFileSnapshot,
    pub materialized_current: Option<SemanticFileSnapshot>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedWrite {
    pub target_path: String,
    pub relative_path: String,
    pub materialized_content: Vec<u8>,
    pub desired_mode: String,
    pub target_exists: bool,
    pub target_content: Vec<u8>,
    pub target_mode: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticPathPlan {
    pub decision: PathDecision,
    pub materialized_content: Vec<u8>,
    pub prepared_write: Option<PreparedWrite>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticBatchPlan {
    pub accepted_paths: Vec<PathDecision>,
    pub rejected_paths: Vec<PathDecision>,
    pub semantic_diff_summary: Vec<SemanticSummary>,
    pub prepared_writes: Vec<PreparedWrite>,
}

#[derive(Clone, Copy, Debug)]
pub struct SemanticPrepareOptions<'authority> {
    pub root: &'authority Path,
    pub store_overlay_path: &'authority str,
    pub default_base_commit: &'authority str,
    pub candidate_commit: &'authority str,
    pub window: &'authority CursorWindow,
    pub materialized_files: &'authority [FrozenFile],
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SemanticModeContext {
    direct_locale: bool,
    candidate_mode: String,
    target_exists: bool,
    target_content: Vec<u8>,
    current_exists: bool,
    current_mode: String,
}

impl SemanticModeContext {
    fn from_request(request: &SemanticPathRequest) -> Self {
        let direct_locale = is_direct_child_with_suffix(&request.decision.path, "locales", ".json");
        let (current_exists, current_mode) = if direct_locale {
            request
                .materialized_current
                .as_ref()
                .map_or((false, String::new()), |current| {
                    (current.exists, current.mode.clone())
                })
        } else {
            (request.target.exists, request.target.mode.clone())
        };
        Self {
            direct_locale,
            candidate_mode: request.candidate.mode.clone(),
            target_exists: request.target.exists,
            target_content: request.target.bytes.clone(),
            current_exists,
            current_mode,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Report {
    pub stage: String,
    pub store: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shopify_store: String,
    pub source_branch: String,
    pub source_commit: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_ref: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_commit: String,
    pub deploy_ref: String,
    pub commit_range: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub head_commit: String,
    pub apply: bool,
    pub remote_write: bool,
    pub accepted_paths: Option<Vec<PathDecision>>,
    pub rejected_paths: Option<Vec<PathDecision>>,
    pub semantic_diff_summary: Option<Vec<SemanticSummary>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub path_provenance: Vec<PathProvenance>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifact_excluded_paths: Vec<CursorPath>,
    #[serde(serialize_with = "serialize_nullable_cannot_claim")]
    pub cannot_claim: Vec<String>,
}

fn serialize_nullable_cannot_claim<SerializerType>(
    value: &[String],
    serializer: SerializerType,
) -> Result<SerializerType::Ok, SerializerType::Error>
where
    SerializerType: Serializer,
{
    if value.is_empty() {
        serializer.serialize_none()
    } else {
        value.serialize(serializer)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TrustedShopifyMerge {
    trusted: bool,
    changes_by_path: BTreeMap<CursorPath, Vec<CommitChange>>,
}

pub fn analyze_cursor_window(
    root: &Path,
    store: &str,
    cursor_commit: &str,
    deploy_commit: &str,
) -> Result<CursorWindow, BackfillError> {
    let context = BackfillProcessContext::background();
    analyze_cursor_window_with_context(root, store, cursor_commit, deploy_commit, &context)
}

pub fn analyze_cursor_window_with_context(
    root: &Path,
    store: &str,
    cursor_commit: &str,
    deploy_commit: &str,
    context: &BackfillProcessContext,
) -> Result<CursorWindow, BackfillError> {
    let mut context_git = WorkflowGitSession::with_context(context);
    run_git(
        &mut context_git,
        root,
        [
            "merge-base".into(),
            "--is-ancestor".into(),
            cursor_commit.into(),
            deploy_commit.into(),
        ],
        format!(
            "backfill cursor {cursor_commit} is not an ancestor of deploy commit {deploy_commit}"
        ),
    )?;

    let first_parent = run_git(
        &mut context_git,
        root,
        [
            "rev-list".into(),
            "--first-parent".into(),
            deploy_commit.into(),
        ],
        format!("enumerate deploy first-parent chain from {deploy_commit}"),
    )?;
    if !unicode_fields(&first_parent)
        .iter()
        .any(|commit| commit == cursor_commit)
    {
        return Err(BackfillError::new(format!(
            "backfill cursor {cursor_commit} is not on the first-parent chain of deploy commit {deploy_commit}"
        )));
    }

    let commit_range = format!("{cursor_commit}..{deploy_commit}");
    let mut git = WorkflowGitSession::default();
    let commits = run_git(
        &mut git,
        root,
        [
            "rev-list".into(),
            "--first-parent".into(),
            "--reverse".into(),
            commit_range.into(),
        ],
        "enumerate first-parent backfill window",
    )?;

    let mut state = BTreeMap::<CursorPath, PathProvenance>::new();
    let mut semantic_base_by_path = BTreeMap::<CursorPath, CursorCommit>::new();
    let mut retained_operational_by_path = BTreeSet::<CursorPath>::new();
    let mut lineage_inspector = ReusableLineageInspector::new_with_context(root, context);

    for commit in unicode_fields(&commits) {
        let parent = resolve_commit(&mut git, root, &commit, b"^1").map_err(|error| {
            error.with_context(format!("resolve first parent for backfill commit {commit}"))
        })?;
        let mut kind = CHANGE_KIND_UNKNOWN;
        let mut operational_changes_by_path = None;
        let lineage = lineage_inspector
            .inspect_deploy_merge(&commit.to_wire_string())
            .map_err(|error| {
                BackfillError::process(
                    format!("inspect backfill lineage commit {commit}: {error}"),
                    error.discovered_exit_code(),
                )
            })?;
        if let Some(lineage) = lineage.as_ref() {
            if lineage.store != store {
                return Err(BackfillError::new(format!(
                    "deploy lineage commit {commit} belongs to another store"
                )));
            }
            kind = CHANGE_KIND_ARTIFACT;
        } else {
            let mut trusted = is_shopify_bot_commit(&mut git, root, &commit).map_err(|error| {
                error.with_context(format!("inspect backfill commit identity {commit}"))
            })?;
            if !trusted {
                let trusted_merge =
                    is_trusted_shopify_bot_merge(&mut git, root, &commit).map_err(|error| {
                        error.with_context(format!("inspect backfill merge provenance {commit}"))
                    })?;
                trusted = trusted_merge.trusted;
                if trusted {
                    operational_changes_by_path = Some(trusted_merge.changes_by_path);
                }
            }
            if trusted {
                kind = CHANGE_KIND_OPERATIONAL;
            }
        }

        let mut paths = changed_paths(&mut git, root, &parent, &commit).map_err(|error| {
            error.with_context(format!(
                "inspect backfill commit {commit} first-parent diff"
            ))
        })?;
        if let Some(lineage) = lineage.as_ref()
            && let Some(artifact_parent) = lineage.artifact.parent.as_deref()
        {
            let artifact_paths = changed_paths(
                &mut git,
                root,
                &CursorCommit::from(artifact_parent),
                &CursorCommit::from(lineage.artifact.commit.as_str()),
            )
            .map_err(|error| {
                error.with_context(format!(
                    "inspect backfill commit {commit} artifact parent diff"
                ))
            })?;
            let mut seen = paths.iter().cloned().collect::<BTreeSet<_>>();
            for path in artifact_paths {
                if seen.insert(path.clone()) {
                    paths.push(path);
                }
            }
            paths.sort();
        }

        for changed_path in paths {
            let changes = if kind == CHANGE_KIND_OPERATIONAL {
                match operational_changes_by_path.as_ref() {
                    Some(by_path) => by_path.get(&changed_path).cloned().ok_or_else(|| {
                        BackfillError::new(format!(
                            "trusted Shopify bot merge {commit} has no bot commit provenance for changed path {changed_path}"
                        ))
                    })?,
                    None => vec![CommitChange {
                        commit: commit.clone(),
                        parent: parent.clone(),
                        kind: kind.to_owned(),
                    }],
                }
            } else {
                vec![CommitChange {
                    commit: commit.clone(),
                    parent: parent.clone(),
                    kind: kind.to_owned(),
                }]
            };

            let provenance = state
                .entry(changed_path.clone())
                .or_insert_with(|| PathProvenance {
                    path: changed_path.clone(),
                    first_operational_base: CursorCommit::empty(),
                    semantic_base: CursorCommit::empty(),
                    latest_kind: String::new(),
                    retained_operational: false,
                    changes: Vec::new(),
                });
            if kind == CHANGE_KIND_OPERATIONAL && !semantic_base_by_path.contains_key(&changed_path)
            {
                semantic_base_by_path.insert(changed_path.clone(), parent.clone());
                if provenance.first_operational_base.is_empty()
                    || provenance.latest_kind == CHANGE_KIND_ARTIFACT
                {
                    provenance.first_operational_base = parent.clone();
                }
            }
            if kind == CHANGE_KIND_ARTIFACT {
                let had_operational = provenance
                    .changes
                    .iter()
                    .any(|change| change.kind == CHANGE_KIND_OPERATIONAL);
                let retained = if had_operational {
                    let lineage = lineage.as_ref().expect("artifact kind has lineage");
                    let artifact_commit = CursorCommit::from(lineage.artifact.commit.as_str());
                    path_differs_between_commits(
                        &mut git,
                        root,
                        &artifact_commit,
                        &commit,
                        &changed_path,
                    )
                    .map_err(|error| {
                        error.with_context(format!(
                            "inspect retained operational delta for {changed_path} at {commit}"
                        ))
                    })?
                } else {
                    false
                };
                if retained {
                    let artifact_commit = lineage
                        .as_ref()
                        .expect("artifact kind has lineage")
                        .artifact
                        .commit
                        .clone()
                        .into();
                    semantic_base_by_path.insert(changed_path.clone(), artifact_commit);
                    retained_operational_by_path.insert(changed_path.clone());
                } else {
                    semantic_base_by_path.remove(&changed_path);
                    retained_operational_by_path.remove(&changed_path);
                }
            }
            provenance.latest_kind = kind.to_owned();
            provenance.changes.extend(changes);
        }
    }

    Ok(finish_cursor_window(
        state,
        semantic_base_by_path,
        retained_operational_by_path,
    ))
}

impl BackfillError {
    fn with_context(self, context: impl fmt::Display) -> Self {
        Self {
            context: format!("{context}: {}", self.context),
            exit_code: self.exit_code,
        }
    }
}

fn run_git<const N: usize>(
    git: &mut WorkflowGitSession,
    root: &Path,
    arguments: [OsString; N],
    context: impl Into<String>,
) -> Result<Vec<u8>, BackfillError> {
    run_git_arguments(git, root, arguments, context)
}

fn run_git_arguments(
    git: &mut WorkflowGitSession,
    root: &Path,
    arguments: impl IntoIterator<Item = OsString>,
    context: impl Into<String>,
) -> Result<Vec<u8>, BackfillError> {
    git.run_combined(root, arguments).map_err(|error| {
        BackfillError::process(
            format!("{}: {error}", context.into()),
            error.discovered_exit_code(),
        )
    })
}

fn run_git_with_input<const N: usize>(
    git: &mut WorkflowGitSession,
    root: &Path,
    arguments: [OsString; N],
    input: &[u8],
    context: impl Into<String>,
) -> Result<Vec<u8>, BackfillError> {
    git.run_combined_with_input(root, arguments, input)
        .map_err(|error| {
            BackfillError::process(
                format!("{}: {error}", context.into()),
                error.discovered_exit_code(),
            )
        })
}

fn run_git_stdout<const N: usize>(
    root: &Path,
    arguments: [OsString; N],
    context: &str,
) -> Result<Vec<u8>, BackfillError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| {
            BackfillError::new(format!(
                "{context}: Git process start failed ({:?})",
                error.kind()
            ))
        })?;
    if !output.status.success() {
        let exit_code = output.status.code();
        let status = exit_code.map_or_else(|| "unknown".to_owned(), |code| code.to_string());
        return Err(BackfillError::process(
            format!("{context}: Git process exited with status {status}"),
            exit_code,
        ));
    }
    Ok(output.stdout)
}

fn unicode_fields(bytes: &[u8]) -> Vec<CursorCommit> {
    unicode_fields_bytes(bytes)
        .into_iter()
        .map(|field| CursorCommit::from_bytes(field.to_vec()))
        .collect()
}

fn unicode_fields_bytes(value: &[u8]) -> Vec<&[u8]> {
    let mut fields = Vec::new();
    let mut start = None;
    let mut index = 0;
    while index < value.len() {
        let (character, width) = next_utf8_character(&value[index..]);
        if character.is_some_and(is_space) {
            if let Some(field_start) = start.take() {
                fields.push(&value[field_start..index]);
            }
        } else if start.is_none() {
            start = Some(index);
        }
        index += width;
    }
    if let Some(field_start) = start {
        fields.push(&value[field_start..]);
    }
    fields
}

fn next_utf8_character(value: &[u8]) -> (Option<char>, usize) {
    match std::str::from_utf8(value) {
        Ok(text) => text.chars().next().map_or((None, 1), |character| {
            (Some(character), character.len_utf8())
        }),
        Err(error) if error.valid_up_to() > 0 => {
            let text =
                std::str::from_utf8(&value[..error.valid_up_to()]).expect("verified UTF-8 prefix");
            let character = text.chars().next().expect("nonempty UTF-8 prefix");
            (Some(character), character.len_utf8())
        }
        Err(_) => (None, 1),
    }
}

fn resolve_commit(
    git: &mut WorkflowGitSession,
    root: &Path,
    reference: &CursorCommit,
    reference_suffix: &[u8],
) -> Result<CursorCommit, BackfillError> {
    let mut suffix = reference_suffix.to_vec();
    suffix.extend_from_slice(b"^{commit}");
    let resolved = run_git(
        git,
        root,
        [
            "rev-parse".into(),
            "--verify".into(),
            reference.with_suffix(&suffix),
        ],
        "resolve Git commit",
    )?;
    Ok(CursorCommit::from_bytes(
        trim_space_bytes(&resolved).to_vec(),
    ))
}

fn changed_paths(
    git: &mut WorkflowGitSession,
    root: &Path,
    base: &CursorCommit,
    deploy: &CursorCommit,
) -> Result<Vec<CursorPath>, BackfillError> {
    let output = run_git(
        git,
        root,
        [
            "diff".into(),
            "--no-renames".into(),
            "--name-only".into(),
            "-z".into(),
            base.as_argument(),
            deploy.as_argument(),
            "--".into(),
        ],
        "inspect changed paths",
    )?;
    Ok(output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(CursorPath::from_git)
        .collect())
}

fn is_shopify_bot_commit(
    git: &mut WorkflowGitSession,
    root: &Path,
    commit: &CursorCommit,
) -> Result<bool, BackfillError> {
    let output = run_git(
        git,
        root,
        [
            "show".into(),
            "-s".into(),
            "--format=%P%x00%an%x00%ae".into(),
            commit.as_argument(),
        ],
        "inspect Git commit identity",
    )?;
    let output = output.strip_suffix(b"\n").unwrap_or(&output);
    let parts = output.split(|byte| *byte == 0).collect::<Vec<_>>();
    if parts.len() != 3 {
        return Err(BackfillError::new("unexpected commit identity payload"));
    }
    if unicode_fields_bytes(parts[0]).len() != 1 {
        return Ok(false);
    }
    Ok(parts[1] == SHOPIFY_BOT_NAME && parts[2] == SHOPIFY_BOT_EMAIL)
}

fn is_trusted_shopify_bot_merge(
    git: &mut WorkflowGitSession,
    root: &Path,
    commit: &CursorCommit,
) -> Result<TrustedShopifyMerge, BackfillError> {
    let empty = || TrustedShopifyMerge {
        trusted: false,
        changes_by_path: BTreeMap::new(),
    };
    let parents = run_git(
        git,
        root,
        [
            "show".into(),
            "-s".into(),
            "--format=%P".into(),
            commit.as_argument(),
        ],
        "inspect merge parents",
    )?;
    let parents = unicode_fields(&parents);
    if parents.len() != 2 {
        return Ok(empty());
    }
    let second_only = run_git(
        git,
        root,
        [
            "rev-list".into(),
            "--reverse".into(),
            parents[1].as_argument(),
            parents[0].with_prefix(b"^"),
        ],
        "enumerate merge second-parent history",
    )?;
    let second_only = unicode_fields(&second_only);
    if second_only.is_empty() {
        return Ok(empty());
    }

    let mut changes_by_path = BTreeMap::<CursorPath, Vec<CommitChange>>::new();
    for remote_commit in second_only {
        if !is_shopify_bot_commit(git, root, &remote_commit)? {
            return Ok(empty());
        }
        let remote_parents = run_git(
            git,
            root,
            [
                "show".into(),
                "-s".into(),
                "--format=%P".into(),
                remote_commit.as_argument(),
            ],
            "inspect merge bot commit parent",
        )?;
        let remote_parents = unicode_fields(&remote_parents);
        if remote_parents.len() != 1 {
            return Ok(empty());
        }
        let remote_parent = &remote_parents[0];
        for path in changed_paths(git, root, remote_parent, &remote_commit)? {
            changes_by_path.entry(path).or_default().push(CommitChange {
                commit: remote_commit.clone(),
                parent: remote_parent.clone(),
                kind: CHANGE_KIND_OPERATIONAL.to_owned(),
            });
        }
    }

    let merge_tree = match run_git(
        git,
        root,
        [
            "merge-tree".into(),
            "--write-tree".into(),
            parents[0].as_argument(),
            parents[1].as_argument(),
        ],
        "construct automatic merge tree",
    ) {
        Ok(output) => output,
        Err(_) => return Ok(empty()),
    };
    let Some(expected_tree) = unicode_fields(&merge_tree).into_iter().next() else {
        return Ok(empty());
    };
    let actual_tree = run_git(
        git,
        root,
        ["rev-parse".into(), commit.with_suffix(b"^{tree}")],
        "resolve actual merge tree",
    )?;
    let trusted = expected_tree.as_bytes() == trim_space_bytes(&actual_tree);
    Ok(TrustedShopifyMerge {
        trusted,
        changes_by_path: if trusted {
            changes_by_path
        } else {
            BTreeMap::new()
        },
    })
}

fn path_differs_between_commits(
    git: &mut WorkflowGitSession,
    root: &Path,
    base_commit: &CursorCommit,
    deploy_commit: &CursorCommit,
    relative_path: &CursorPath,
) -> Result<bool, BackfillError> {
    if base_commit.is_empty() {
        return Err(BackfillError::new("artifact semantic base is empty"));
    }
    let base = read_candidate_blob_optional(git, root, base_commit, relative_path)?;
    let deploy = read_candidate_blob_optional(git, root, deploy_commit, relative_path)?;
    Ok(base != deploy)
}

fn read_candidate_blob_optional(
    git: &mut WorkflowGitSession,
    root: &Path,
    commit: &CursorCommit,
    relative_path: &CursorPath,
) -> Result<Option<(String, Vec<u8>)>, BackfillError> {
    let Some(clean) = clean_theme_path_bytes(relative_path.as_bytes()) else {
        return Err(BackfillError::new("candidate path is invalid"));
    };
    if clean.as_bytes() != relative_path.as_bytes() {
        return Err(BackfillError::new("candidate path is invalid"));
    }
    let output = run_git(
        git,
        root,
        [
            "ls-tree".into(),
            "-z".into(),
            commit.as_argument(),
            "--".into(),
            clean.as_argument(),
        ],
        "read candidate tree entry",
    )?;
    if output.is_empty() {
        return Ok(None);
    }
    let entry = output.strip_suffix(&[0]).unwrap_or(&output);
    let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
        return Err(BackfillError::new("candidate tree entry is malformed"));
    };
    if entry[tab + 1..] != *clean.as_bytes() {
        return Err(BackfillError::new("candidate tree entry mismatch"));
    }
    let fields = unicode_fields(&entry[..tab]);
    if fields.len() != 3 {
        return Err(BackfillError::new("candidate tree entry is malformed"));
    }
    let mode = fields[0].to_wire_string();
    if mode != "100644" && mode != "100755" {
        return Err(BackfillError::new(
            "candidate path has unsupported tree mode",
        ));
    }
    let body = run_git(
        git,
        root,
        ["cat-file".into(), "blob".into(), fields[2].as_argument()],
        "read candidate blob",
    )?;
    Ok(Some((mode, body)))
}

fn finish_cursor_window(
    state: BTreeMap<CursorPath, PathProvenance>,
    semantic_base_by_path: BTreeMap<CursorPath, CursorCommit>,
    retained_operational_by_path: BTreeSet<CursorPath>,
) -> CursorWindow {
    let mut window = CursorWindow::empty();
    for (_, mut provenance) in state {
        let has_operational = provenance
            .changes
            .iter()
            .any(|change| change.kind == CHANGE_KIND_OPERATIONAL);
        let has_unknown = provenance
            .changes
            .iter()
            .any(|change| change.kind == CHANGE_KIND_UNKNOWN);
        if has_unknown {
            window.deferred_paths.push(provenance.path.clone());
            window.deferred_reason_by_path.insert(
                provenance.path.clone(),
                "unknown_provenance_deferred".to_owned(),
            );
        } else if provenance.latest_kind == CHANGE_KIND_OPERATIONAL {
            provenance.semantic_base = semantic_base_by_path
                .get(&provenance.path)
                .cloned()
                .unwrap_or_else(|| provenance.first_operational_base.clone());
            provenance.retained_operational =
                retained_operational_by_path.contains(&provenance.path);
            window.operational_paths.push(provenance.path.clone());
            window
                .base_by_path
                .insert(provenance.path.clone(), provenance.semantic_base.clone());
        } else if has_operational && provenance.latest_kind == CHANGE_KIND_ARTIFACT {
            if retained_operational_by_path.contains(&provenance.path) {
                provenance.semantic_base = semantic_base_by_path
                    .get(&provenance.path)
                    .cloned()
                    .unwrap_or_default();
                provenance.retained_operational = true;
                window.operational_paths.push(provenance.path.clone());
                window
                    .base_by_path
                    .insert(provenance.path.clone(), provenance.semantic_base.clone());
            } else {
                window.artifact_excluded_paths.push(provenance.path.clone());
            }
        } else {
            window.artifact_excluded_paths.push(provenance.path.clone());
        }
        window.provenance.push(provenance);
    }
    window.operational_paths.sort();
    window.artifact_excluded_paths.sort();
    window.deferred_paths.sort();
    window
}

pub fn plan_semantic_path(request: SemanticPathRequest) -> SemanticPathPlan {
    let mode_context = SemanticModeContext::from_request(&request);
    let target_mode = request.target.mode.clone();
    finalize_semantic_path(
        reconcile_semantic_path(request),
        mode_context,
        Ok(target_mode),
    )
}

fn reconcile_semantic_path(request: SemanticPathRequest) -> SemanticPathPlan {
    let mut decision = request.decision;
    let relative_path = decision.path.clone();
    if decision.status != "accepted" {
        return SemanticPathPlan {
            decision,
            materialized_content: Vec::new(),
            prepared_write: None,
        };
    }
    let direct_locale = is_direct_child_with_suffix(&relative_path, "locales", ".json");

    if !request.candidate.exists {
        let error = format!(
            "candidate path {relative_path:?} was deleted; automatic backfill deletion is not supported"
        );
        let summary = blocked_semantic_summary(
            &relative_path,
            "candidate deletion deferred",
            COMPARISON_INVALID,
            Vec::new(),
            error,
        );
        decision = rejected_semantic_decision(decision, "candidate_deletion_deferred", summary);
        return SemanticPathPlan {
            decision,
            materialized_content: Vec::new(),
            prepared_write: None,
        };
    }
    if !is_supported_git_mode(&request.candidate.mode) {
        let error = format!(
            "candidate path {relative_path:?} has unsupported tree mode {}",
            request.candidate.mode
        );
        let summary = blocked_semantic_summary(
            &relative_path,
            "candidate path rejected",
            COMPARISON_INVALID,
            Vec::new(),
            error,
        );
        decision = rejected_semantic_decision(decision, "rejected", summary);
        return SemanticPathPlan {
            decision,
            materialized_content: Vec::new(),
            prepared_write: None,
        };
    }
    if direct_locale && request.candidate.mode != GIT_MODE_REGULAR {
        let error = format!(
            "locale candidate {relative_path:?} must use Git mode {GIT_MODE_REGULAR}, got {}",
            request.candidate.mode
        );
        let summary = blocked_semantic_summary(
            &relative_path,
            "locale candidate mode rejected",
            COMPARISON_INVALID,
            Vec::new(),
            error,
        );
        decision = rejected_semantic_decision(decision, "candidate_path_invalid", summary);
        return SemanticPathPlan {
            decision,
            materialized_content: Vec::new(),
            prepared_write: None,
        };
    }
    if request.base.exists && direct_locale && request.base.mode != GIT_MODE_REGULAR {
        let error = format!(
            "locale base {relative_path:?} must use Git mode {GIT_MODE_REGULAR}, got {}",
            request.base.mode
        );
        let summary = blocked_semantic_summary(
            &relative_path,
            "base JSON read failed",
            COMPARISON_INVALID,
            Vec::new(),
            error,
        );
        decision = rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
        return SemanticPathPlan {
            decision,
            materialized_content: Vec::new(),
            prepared_write: None,
        };
    }

    let mut current = request.target.clone();
    if direct_locale {
        match request.materialized_current {
            None if request.target.exists => {
                let summary = blocked_semantic_summary(
                    &relative_path,
                    "target read failed",
                    COMPARISON_INVALID,
                    Vec::new(),
                    format!("frozen materialized locale owner {relative_path:?} is missing"),
                );
                decision = rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
                return SemanticPathPlan {
                    decision,
                    materialized_content: Vec::new(),
                    prepared_write: None,
                };
            }
            None => current = SemanticFileSnapshot::absent(),
            Some(materialized) if materialized.mode != GIT_MODE_REGULAR => {
                let summary = blocked_semantic_summary(
                    &relative_path,
                    "target read failed",
                    COMPARISON_INVALID,
                    Vec::new(),
                    format!(
                        "frozen materialized locale owner {relative_path:?} has unsupported mode {}",
                        materialized.mode
                    ),
                );
                decision = rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
                return SemanticPathPlan {
                    decision,
                    materialized_content: Vec::new(),
                    prepared_write: None,
                };
            }
            Some(materialized) => {
                if request.target.exists
                    && (request.target.bytes != materialized.bytes
                        || request.target.mode != materialized.mode)
                {
                    let summary = blocked_semantic_summary(
                        &relative_path,
                        "target read failed",
                        COMPARISON_INVALID,
                        Vec::new(),
                        format!(
                            "locale target {relative_path:?} drifted from the frozen materialized owner"
                        ),
                    );
                    decision =
                        rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
                    return SemanticPathPlan {
                        decision,
                        materialized_content: Vec::new(),
                        prepared_write: None,
                    };
                }
                current = materialized;
            }
        }
    }

    let reconciliation = if request.base.exists {
        let current_bytes = if current.exists {
            current.bytes.as_slice()
        } else {
            b"null"
        };
        reconcile_three_way(&request.base.bytes, current_bytes, &request.candidate.bytes)
    } else {
        reconcile_optional_base(
            current.exists.then_some(current.bytes.as_slice()),
            &request.candidate.bytes,
        )
    };

    let (summary, materialized_content) = match reconciliation {
        Ok(reconciliation) => {
            let mut bytes = reconciliation.bytes;
            if direct_locale {
                match shopify_json_source_bytes(&bytes) {
                    Ok(source) => bytes = source,
                    Err(error) => {
                        let summary = SemanticSummary {
                            path: relative_path.clone(),
                            kind: "json".to_owned(),
                            comparison: String::new(),
                            write_action: String::new(),
                            json_pointers: Vec::new(),
                            semantic_equal: false,
                            changed: true,
                            summary: "locale canonicalization failed".to_owned(),
                            error: error.to_string(),
                        };
                        return reject_or_accept_semantic_error(decision, summary, true);
                    }
                }
            }
            let mut comparison = reconciliation.comparison.to_owned();
            let changed =
                !current.exists || reconciliation.comparison == COMPARISON_SEMANTIC_CHANGED;
            if !current.exists {
                comparison = COMPARISON_SEMANTIC_CHANGED.to_owned();
            }
            let summary_text = if current.exists {
                format!("json {}", comparison.replace('_', " "))
            } else {
                "target missing".to_owned()
            };
            let write_action = if changed { "written" } else { "no-op" };
            (
                SemanticSummary {
                    path: relative_path.clone(),
                    kind: "json".to_owned(),
                    comparison,
                    write_action: write_action.to_owned(),
                    json_pointers: reconciliation.changed_pointers,
                    semantic_equal: !changed,
                    changed,
                    summary: summary_text,
                    error: String::new(),
                },
                bytes,
            )
        }
        Err(error) => {
            let conflict = error.is_conflict();
            let summary = blocked_semantic_summary(
                &relative_path,
                if conflict {
                    "json three-way reconciliation failed"
                } else {
                    "json parse failed during reconciliation"
                },
                if conflict {
                    COMPARISON_CONFLICT
                } else {
                    COMPARISON_INVALID
                },
                error.pointers().to_vec(),
                error.to_string(),
            );
            return reject_or_accept_semantic_error(decision, summary, direct_locale);
        }
    };

    decision.semantic = Some(summary);
    SemanticPathPlan {
        decision,
        materialized_content,
        prepared_write: None,
    }
}

fn finalize_semantic_path(
    mut path: SemanticPathPlan,
    context: SemanticModeContext,
    target_mode: Result<String, BackfillError>,
) -> SemanticPathPlan {
    let Some(mut summary) = path.decision.semantic.take() else {
        return path;
    };
    if !summary.error.is_empty() || path.decision.status != "accepted" {
        path.decision.semantic = Some(summary);
        return path;
    }

    let target_mode = match target_mode {
        Ok(mode) if !context.target_exists || is_supported_git_mode(&mode) => mode,
        Ok(mode) => {
            summary.comparison = COMPARISON_INVALID.to_owned();
            summary.write_action = "blocked".to_owned();
            summary.semantic_equal = false;
            summary.changed = true;
            summary.summary = "target mode read failed".to_owned();
            summary.error = format!("target has unsupported mode {mode}");
            path.materialized_content.clear();
            return reject_or_accept_semantic_error(path.decision, summary, context.direct_locale);
        }
        Err(error) => {
            summary.comparison = COMPARISON_INVALID.to_owned();
            summary.write_action = "blocked".to_owned();
            summary.semantic_equal = false;
            summary.changed = true;
            summary.summary = "target mode read failed".to_owned();
            summary.error = error.to_string();
            path.materialized_content.clear();
            return reject_or_accept_semantic_error(path.decision, summary, context.direct_locale);
        }
    };

    let mode_changed = (context.target_exists && context.candidate_mode != target_mode)
        || (!context.target_exists
            && context.current_exists
            && !context.current_mode.is_empty()
            && context.candidate_mode != context.current_mode);
    if summary.changed || mode_changed {
        summary.write_action = "written".to_owned();
        path.prepared_write = Some(PreparedWrite {
            target_path: path.decision.target_path.clone(),
            relative_path: path.decision.path.clone(),
            materialized_content: path.materialized_content.clone(),
            desired_mode: context.candidate_mode,
            target_exists: context.target_exists,
            target_content: context.target_content,
            target_mode,
        });
    }
    path.decision.semantic = Some(summary);
    path
}

pub fn plan_semantic_batch(requests: Vec<SemanticPathRequest>) -> SemanticBatchPlan {
    let mut plan = SemanticBatchPlan {
        accepted_paths: Vec::new(),
        rejected_paths: Vec::new(),
        semantic_diff_summary: Vec::new(),
        prepared_writes: Vec::new(),
    };
    for request in requests {
        let path = plan_semantic_path(request);
        if let Some(summary) = path.decision.semantic.as_ref() {
            plan.semantic_diff_summary.push(summary.clone());
        }
        if let Some(write) = path.prepared_write {
            plan.prepared_writes.push(write);
        }
        if path.decision.status == "accepted" {
            plan.accepted_paths.push(path.decision);
        } else {
            plan.rejected_paths.push(path.decision);
        }
    }
    plan
}

pub fn prepare_semantic_plan(
    options: SemanticPrepareOptions<'_>,
) -> Result<SemanticBatchPlan, BackfillError> {
    let mut paths = options.window.operational_paths.clone();
    paths.extend(options.window.deferred_paths.iter().cloned());
    paths.sort();
    let candidate_commit = CursorCommit::from(options.candidate_commit);
    let default_base = CursorCommit::from(options.default_base_commit);
    let mut git = WorkflowGitSession::default();
    let mut plan = empty_semantic_batch();

    for path in paths {
        let wire_path = path.to_wire_string();
        let mut decision = if let Some(reason) = options.window.deferred_reason_by_path.get(&path) {
            rejected(wire_path, reason)
        } else {
            classify_path(&wire_path, options.store_overlay_path)
        };
        if decision.status != "accepted" {
            plan.rejected_paths.push(decision);
            continue;
        }
        let direct_locale = is_direct_child_with_suffix(&decision.path, "locales", ".json");

        let candidate = match read_candidate_snapshot_with_session(
            &mut git,
            options.root,
            &candidate_commit,
            &path,
        ) {
            Ok(candidate) => candidate,
            Err(error) => {
                if direct_locale {
                    let summary = blocked_semantic_summary(
                        &decision.path,
                        "locale candidate rejected",
                        COMPARISON_INVALID,
                        Vec::new(),
                        error.to_string(),
                    );
                    decision = rejected_semantic_decision(decision, "rejected", summary);
                } else {
                    decision.status = "rejected".to_owned();
                    decision.target_bucket = "no_backfill".to_owned();
                    decision.target_path.clear();
                    decision.reason = "rejected".to_owned();
                }
                push_semantic_decision(&mut plan, decision, None);
                continue;
            }
        };
        if !candidate.exists
            || !is_supported_git_mode(&candidate.mode)
            || (direct_locale && candidate.mode != GIT_MODE_REGULAR)
        {
            push_semantic_path_plan(
                &mut plan,
                plan_semantic_path(SemanticPathRequest {
                    decision,
                    candidate,
                    base: SemanticFileSnapshot::absent(),
                    target: SemanticFileSnapshot::absent(),
                    materialized_current: None,
                }),
            );
            continue;
        }

        let base_commit = options
            .window
            .base_by_path
            .get(&path)
            .unwrap_or(&default_base);
        let base_result = match read_candidate_snapshot_with_session(
            &mut git,
            options.root,
            base_commit,
            &path,
        ) {
            Ok(base) if base.exists => Ok(base),
            Ok(_) => read_candidate_snapshot_with_session(
                &mut git,
                options.root,
                base_commit,
                &CursorPath::from(decision.target_path.as_str()),
            ),
            Err(error) => Err(error),
        };
        let base = match base_result {
            Ok(base) => base,
            Err(error) => {
                let summary = blocked_semantic_summary(
                    &decision.path,
                    "base JSON read failed",
                    COMPARISON_INVALID,
                    Vec::new(),
                    error.to_string(),
                );
                if direct_locale {
                    decision =
                        rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
                } else {
                    decision.semantic = Some(summary);
                }
                push_semantic_decision(&mut plan, decision, None);
                continue;
            }
        };

        let target_path = match resolve_target_snapshot_path(options.root, &decision.target_path) {
            Ok(target_path) => target_path,
            Err(error) => {
                let summary = SemanticSummary {
                    path: decision.path.clone(),
                    kind: "json".to_owned(),
                    comparison: String::new(),
                    write_action: String::new(),
                    json_pointers: Vec::new(),
                    semantic_equal: false,
                    changed: true,
                    summary: "target path rejected".to_owned(),
                    error: error.to_string(),
                };
                decision = rejected_semantic_decision(decision, "target_path_rejected", summary);
                push_semantic_decision(&mut plan, decision, None);
                continue;
            }
        };
        let mut target = match read_target_content_at(&target_path) {
            Ok(target) => target,
            Err(error) => {
                let summary = blocked_semantic_summary(
                    &decision.path,
                    "target read failed",
                    COMPARISON_INVALID,
                    Vec::new(),
                    error.to_string(),
                );
                if direct_locale {
                    decision =
                        rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
                } else {
                    decision.semantic = Some(summary);
                }
                push_semantic_decision(&mut plan, decision, None);
                continue;
            }
        };
        let materialized_current = if direct_locale {
            materialized_locale_snapshot(options.materialized_files, &decision.path)?
        } else {
            None
        };
        if direct_locale && target.exists {
            target.mode = match filesystem_git_mode(&target_path) {
                Ok(mode) => mode,
                Err(error) => {
                    let summary = blocked_semantic_summary(
                        &decision.path,
                        "target read failed",
                        COMPARISON_INVALID,
                        Vec::new(),
                        format!("freeze locale target {:?}: {error}", decision.path),
                    );
                    decision =
                        rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
                    push_semantic_decision(&mut plan, decision, None);
                    continue;
                }
            };
        }
        let request = SemanticPathRequest {
            decision,
            candidate,
            base,
            target,
            materialized_current,
        };
        let mode_context = SemanticModeContext::from_request(&request);
        let reconciled = reconcile_semantic_path(request);
        let needs_target_mode = reconciled.decision.status == "accepted"
            && reconciled
                .decision
                .semantic
                .as_ref()
                .is_some_and(|summary| summary.error.is_empty());
        let path = if needs_target_mode {
            let target_mode = if mode_context.target_exists {
                filesystem_git_mode(&target_path)
            } else {
                Ok(String::new())
            };
            finalize_semantic_path(reconciled, mode_context, target_mode)
        } else {
            reconciled
        };
        push_semantic_path_plan(&mut plan, path);
    }
    Ok(plan)
}

fn empty_semantic_batch() -> SemanticBatchPlan {
    SemanticBatchPlan {
        accepted_paths: Vec::new(),
        rejected_paths: Vec::new(),
        semantic_diff_summary: Vec::new(),
        prepared_writes: Vec::new(),
    }
}

fn push_semantic_path_plan(plan: &mut SemanticBatchPlan, path: SemanticPathPlan) {
    push_semantic_decision(plan, path.decision, path.prepared_write);
}

fn push_semantic_decision(
    plan: &mut SemanticBatchPlan,
    decision: PathDecision,
    prepared_write: Option<PreparedWrite>,
) {
    if let Some(summary) = decision.semantic.as_ref() {
        plan.semantic_diff_summary.push(summary.clone());
    }
    if let Some(write) = prepared_write {
        plan.prepared_writes.push(write);
    }
    if decision.status == "accepted" {
        plan.accepted_paths.push(decision);
    } else {
        plan.rejected_paths.push(decision);
    }
}

pub fn read_candidate_snapshot(
    root: &Path,
    commit: &str,
    relative_path: &str,
) -> Result<SemanticFileSnapshot, BackfillError> {
    let mut git = WorkflowGitSession::default();
    read_candidate_snapshot_with_session(
        &mut git,
        root,
        &CursorCommit::from(commit),
        &CursorPath::from(relative_path),
    )
}

pub fn read_semantic_base_snapshot(
    root: &Path,
    commit: &str,
    relative_path: &str,
    target_path: &str,
) -> Result<SemanticFileSnapshot, BackfillError> {
    let mut git = WorkflowGitSession::default();
    let commit = CursorCommit::from(commit);
    let direct = read_candidate_snapshot_with_session(
        &mut git,
        root,
        &commit,
        &CursorPath::from(relative_path),
    )?;
    if direct.exists {
        return Ok(direct);
    }
    read_candidate_snapshot_with_session(&mut git, root, &commit, &CursorPath::from(target_path))
}

pub fn read_target_snapshot(
    root: &Path,
    target_path: &str,
) -> Result<SemanticFileSnapshot, BackfillError> {
    let target = resolve_target_snapshot_path(root, target_path)?;
    read_target_snapshot_at(&target)
}

fn resolve_target_snapshot_path(root: &Path, target_path: &str) -> Result<PathBuf, BackfillError> {
    let Some(clean) = clean_theme_path(target_path) else {
        return Err(BackfillError::new(
            "target path must stay inside project root",
        ));
    };
    if clean != target_path {
        return Err(BackfillError::new("target path must be canonical"));
    }
    let root = absolute_path(root)?;
    let target = root.join(Path::new(&clean));
    reject_symlinks_below(&root, &target, "target path")?;
    Ok(target)
}

fn read_target_snapshot_at(target: &Path) -> Result<SemanticFileSnapshot, BackfillError> {
    let mut snapshot = read_target_content_at(target)?;
    if snapshot.exists {
        snapshot.mode = filesystem_git_mode(target)?;
    }
    Ok(snapshot)
}

fn read_target_content_at(target: &Path) -> Result<SemanticFileSnapshot, BackfillError> {
    let bytes = match fs::read(target) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SemanticFileSnapshot::absent());
        }
        Err(error) => {
            return Err(BackfillError::new(format!("read target snapshot: {error}")));
        }
    };
    Ok(SemanticFileSnapshot::from_blob(String::new(), bytes))
}

pub fn materialized_locale_snapshot(
    files: &[FrozenFile],
    relative_path: &str,
) -> Result<Option<SemanticFileSnapshot>, BackfillError> {
    if !is_direct_child_with_suffix(relative_path, "locales", ".json") {
        return Err(BackfillError::new(
            "materialized locale snapshot requires a direct locale JSON path",
        ));
    }
    let mut matched = files.iter().filter(|file| file.path == relative_path);
    let Some(file) = matched.next() else {
        return Ok(None);
    };
    if matched.next().is_some() {
        return Err(BackfillError::new(
            "materialized locale snapshot path is duplicated",
        ));
    }
    let mode = match file.mode {
        0o100644 => GIT_MODE_REGULAR,
        0o100755 => GIT_MODE_EXECUTABLE,
        _ => {
            return Err(BackfillError::new(
                "materialized locale snapshot has unsupported mode",
            ));
        }
    };
    Ok(Some(SemanticFileSnapshot::from_blob(
        mode.to_owned(),
        file.bytes.clone(),
    )))
}

fn read_candidate_snapshot_with_session(
    git: &mut WorkflowGitSession,
    root: &Path,
    commit: &CursorCommit,
    relative_path: &CursorPath,
) -> Result<SemanticFileSnapshot, BackfillError> {
    read_candidate_blob_optional(git, root, commit, relative_path).map(|value| {
        value.map_or_else(SemanticFileSnapshot::absent, |(mode, bytes)| {
            SemanticFileSnapshot::from_blob(mode, bytes)
        })
    })
}

fn blocked_semantic_summary(
    path: &str,
    summary: &str,
    comparison: &str,
    json_pointers: Vec<String>,
    error: String,
) -> SemanticSummary {
    SemanticSummary {
        path: path.to_owned(),
        kind: "json".to_owned(),
        comparison: comparison.to_owned(),
        write_action: "blocked".to_owned(),
        json_pointers,
        semantic_equal: false,
        changed: true,
        summary: summary.to_owned(),
        error,
    }
}

fn rejected_semantic_decision(
    mut decision: PathDecision,
    reason: &str,
    summary: SemanticSummary,
) -> PathDecision {
    decision.status = "rejected".to_owned();
    decision.target_bucket = "no_backfill".to_owned();
    decision.target_path.clear();
    decision.reason = reason.to_owned();
    decision.semantic = Some(summary);
    decision
}

fn reject_or_accept_semantic_error(
    mut decision: PathDecision,
    summary: SemanticSummary,
    direct_locale: bool,
) -> SemanticPathPlan {
    if direct_locale {
        decision = rejected_semantic_decision(decision, "locale_semantic_blocked", summary);
    } else {
        decision.semantic = Some(summary);
    }
    SemanticPathPlan {
        decision,
        materialized_content: Vec::new(),
        prepared_write: None,
    }
}

fn is_supported_git_mode(mode: &str) -> bool {
    mode == GIT_MODE_REGULAR || mode == GIT_MODE_EXECUTABLE
}

fn absolute_path(path: &Path) -> Result<PathBuf, BackfillError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|current| current.join(path))
            .map_err(|error| BackfillError::new(format!("resolve project root: {error}")))
    }
}

fn reject_symlinks_below(root: &Path, target: &Path, label: &str) -> Result<(), BackfillError> {
    let relative = target
        .strip_prefix(root)
        .map_err(|_| BackfillError::new(format!("{label} must stay inside project root")))?;
    if relative.as_os_str().is_empty() {
        return Err(BackfillError::new(format!(
            "{label} must stay inside project root"
        )));
    }
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            return Err(BackfillError::new(format!(
                "{label} must stay inside project root"
            )));
        };
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(BackfillError::new(format!("{label} contains symlink")));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(BackfillError::new(format!("inspect {label}: {error}")));
            }
        }
    }
    Ok(())
}

fn filesystem_git_mode(path: &Path) -> Result<String, BackfillError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| BackfillError::new(format!("inspect target mode: {error}")))?;
    if !metadata.file_type().is_file() {
        return Err(BackfillError::new("target is not a regular file"));
    }
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o111 != 0 {
        return Ok(GIT_MODE_EXECUTABLE.to_owned());
    }
    Ok(GIT_MODE_REGULAR.to_owned())
}

pub fn classify_path(relative_path: &str, store_overlay_path: &str) -> PathDecision {
    let Some(clean) = clean_theme_path(relative_path) else {
        return rejected(relative_path.to_owned(), "rejected");
    };

    if is_app_owned_path(&clean) {
        return rejected(clean, "app_owned_preserve");
    }
    if is_direct_child_with_suffix(&clean, "locales", ".json") {
        let target = join_slash("overlays", &clean);
        return accepted(clean, "overlay_json", target, "shared overlay locale");
    }
    if is_store_owned_json_path(&clean) {
        let target = join_slash(store_overlay_path, &clean);
        return accepted(clean, "store_json", target, "store json path");
    }
    rejected(clean, "feature_provenance_deferred")
}

fn accepted(path: String, bucket: &str, target: String, reason: &str) -> PathDecision {
    PathDecision {
        path,
        target_bucket: bucket.to_owned(),
        target_path: target,
        status: "accepted".to_owned(),
        reason: reason.to_owned(),
        semantic: None,
    }
}

fn rejected(path: String, reason: &str) -> PathDecision {
    PathDecision {
        path,
        target_bucket: "no_backfill".to_owned(),
        target_path: String::new(),
        status: "rejected".to_owned(),
        reason: reason.to_owned(),
        semantic: None,
    }
}

fn clean_theme_path(relative_path: &str) -> Option<String> {
    if relative_path.is_empty() || relative_path.contains('\0') || relative_path.starts_with('/') {
        return None;
    }

    let clean = clean_slash_path(relative_path);
    if clean == "." || clean == ".." || clean.starts_with("../") {
        None
    } else {
        Some(clean)
    }
}

fn clean_theme_path_bytes(relative_path: &[u8]) -> Option<CursorPath> {
    if relative_path.is_empty() || relative_path.contains(&0) || relative_path.starts_with(b"/") {
        return None;
    }
    let clean = clean_slash_path_bytes(relative_path);
    if clean == b"." || clean == b".." || clean.starts_with(b"../") {
        None
    } else {
        Some(CursorPath { raw: clean })
    }
}

fn clean_slash_path_bytes(path: &[u8]) -> Vec<u8> {
    let rooted = path.starts_with(b"/");
    let mut components = Vec::<&[u8]>::new();
    for component in path.split(|byte| *byte == b'/') {
        match component {
            b"" | b"." => {}
            b".." if components.last().is_some_and(|last| *last != b"..") => {
                components.pop();
            }
            b".." if rooted => {}
            b".." => components.push(component),
            _ => components.push(component),
        }
    }
    if components.is_empty() && rooted {
        return b"/".to_vec();
    }
    if components.is_empty() {
        return b".".to_vec();
    }
    let mut clean = Vec::new();
    if rooted {
        clean.push(b'/');
    }
    for (index, component) in components.into_iter().enumerate() {
        if index > 0 {
            clean.push(b'/');
        }
        clean.extend_from_slice(component);
    }
    clean
}

fn clean_slash_path(path: &str) -> String {
    let rooted = path.starts_with('/');
    let mut components = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." if components.last().is_some_and(|last| *last != "..") => {
                components.pop();
            }
            ".." if rooted => {}
            ".." => components.push(component),
            _ => components.push(component),
        }
    }
    if components.is_empty() && rooted {
        "/".to_owned()
    } else if components.is_empty() {
        ".".to_owned()
    } else if rooted {
        format!("/{}", components.join("/"))
    } else {
        components.join("/")
    }
}

fn join_slash(prefix: &str, suffix: &str) -> String {
    if prefix.is_empty() {
        clean_slash_path(suffix)
    } else {
        clean_slash_path(&format!("{prefix}/{suffix}"))
    }
}

fn is_store_owned_json_path(clean: &str) -> bool {
    clean == "config/settings_data.json"
        || is_direct_child_with_suffix(clean, "sections", ".json")
        || (clean.starts_with("templates/") && clean.ends_with(".json"))
}

fn is_direct_child_with_suffix(clean: &str, directory: &str, suffix: &str) -> bool {
    let Some(rest) = clean
        .strip_prefix(directory)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/') && rest.ends_with(suffix)
}

fn is_app_owned_path(clean: &str) -> bool {
    let lower_clean = clean.to_lowercase();
    let lower_base = lower_clean.rsplit('/').next().unwrap_or(&lower_clean);
    lower_base.starts_with("pf-")
        || lower_base.starts_with("pagefly-")
        || lower_base.starts_with("pagefly.")
        || lower_base.contains(".pf-")
        || lower_base.contains(".pagefly.")
        || lower_base.contains(".pagefly-")
        || lower_clean.contains("/pf-")
        || lower_clean.contains("/pagefly-")
        || lower_clean.contains("/pagefly.")
}

#[cfg(unix)]
fn os_string_from_bytes(value: &[u8]) -> OsString {
    OsString::from_vec(value.to_vec())
}

#[cfg(not(unix))]
fn os_string_from_bytes(value: &[u8]) -> OsString {
    OsString::from(go_lossy_utf8(value))
}

fn go_lossy_utf8(bytes: &[u8]) -> String {
    let mut remaining = bytes;
    let mut output = String::new();
    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(valid) => {
                output.push_str(valid);
                break;
            }
            Err(error) => {
                let valid = &remaining[..error.valid_up_to()];
                output.push_str(std::str::from_utf8(valid).expect("verified UTF-8 prefix"));
                output.push('\u{fffd}');
                let invalid = error.error_len().unwrap_or(1);
                remaining = &remaining[error.valid_up_to() + invalid..];
            }
        }
    }
    output
}

const fn is_false(value: &bool) -> bool {
    !*value
}
