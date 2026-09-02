//! Local JSON backfill from a frozen development snapshot.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use std::os::fd::IntoRawFd as _;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};

use serde::Serialize;

use crate::deploy::encoding::RuntimeTrace;
use crate::deploy::options::{
    ParsedFlagToken, bool_value, parse_flag_token, scalar_value, string_value,
};
use crate::deploy::orchestrate::{DeployError, finalize_machine_output};
use crate::deploy::source::{BeginRunOptions, begin_runtime};
use crate::project::resolve_project_store;

use super::semantic_json::{normalize_snapshot_json, snapshot_json_semantic_equal};

pub const DEV_SNAPSHOT_STAGE: &str = "Shopify Theme Composer local dev JSON backfill plan";

pub const DEV_SNAPSHOT_CANNOT_CLAIM: [&str; 5] = [
    "Shopify theme pull was not executed by this command",
    "Connected deploy branch is not updated",
    "Live theme is not changed",
    "PageFly/app-owned JSON is not automatically backfilled",
    "all configured store rollouts have not been completed",
];

const CAPABILITY: &str = "dev-json-backfill";
const REPORT_NAME: &str = "dev-json-backfill.json";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevSnapshotError {
    context: String,
    exit_code: Option<i32>,
}

impl DevSnapshotError {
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

impl fmt::Display for DevSnapshotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for DevSnapshotError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedDevSnapshotArguments {
    pub root: PathBuf,
    pub store: String,
    pub snapshot: PathBuf,
    pub run_id: String,
    pub apply: bool,
    pub json: bool,
}

impl Default for ParsedDevSnapshotArguments {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            store: String::new(),
            snapshot: PathBuf::new(),
            run_id: String::new(),
            apply: false,
            json: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DevSnapshotSemanticSummary {
    pub path: String,
    pub kind: String,
    pub semantic_equal: bool,
    pub changed: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DevSnapshotPathDecision {
    pub path: String,
    pub target_bucket: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_path: String,
    pub status: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic: Option<DevSnapshotSemanticSummary>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DevSnapshotReport {
    pub stage: String,
    pub store: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shopify_store: String,
    pub snapshot_root: String,
    pub apply: bool,
    pub remote_write: bool,
    pub accepted_paths: Option<Vec<DevSnapshotPathDecision>>,
    pub rejected_paths: Option<Vec<DevSnapshotPathDecision>>,
    pub semantic_diff_summary: Option<Vec<DevSnapshotSemanticSummary>>,
    pub cannot_claim: Option<Vec<String>>,
}

#[derive(Debug)]
pub struct DevSnapshotOutput {
    pub report: DevSnapshotReport,
    pub trace: RuntimeTrace,
    pub machine_json: String,
    pub json_requested: bool,
    pub result_error: Option<DevSnapshotError>,
}

#[derive(Clone, Debug)]
pub struct PreparedDevSnapshotBackfill {
    report: DevSnapshotReport,
    writes: Vec<PendingWrite>,
    apply: bool,
    preflight_error: Option<DevSnapshotError>,
}

impl PreparedDevSnapshotBackfill {
    pub fn report(&self) -> DevSnapshotReport {
        self.report.clone()
    }
}

#[derive(Clone, Debug)]
struct PendingWrite {
    target_path: PathBuf,
    relative_path: String,
    source_content: Vec<u8>,
}

pub fn parse_dev_snapshot_arguments(
    arguments: Vec<OsString>,
) -> Result<ParsedDevSnapshotArguments, DevSnapshotError> {
    let arguments = arguments
        .into_iter()
        .filter(|argument| argument != "--")
        .collect::<Vec<_>>();
    let mut parsed = ParsedDevSnapshotArguments::default();
    let mut index = 0_usize;
    while index < arguments.len() {
        let token = parse_flag_token(&arguments[index]).map_err(option_error)?;
        let ParsedFlagToken::Flag { name, inline_value } = token else {
            break;
        };
        index += 1;
        match name.as_str() {
            "h" | "help" => return Err(DevSnapshotError::new("flag: help requested")),
            "root" => {
                parsed.root = PathBuf::from(
                    scalar_value(&arguments, &mut index, inline_value, "root")
                        .map_err(option_error)?,
                );
            }
            "store" => {
                parsed.store = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "store")
                        .map_err(option_error)?,
                    "store",
                )
                .map_err(option_error)?;
            }
            "snapshot" => {
                parsed.snapshot = PathBuf::from(
                    scalar_value(&arguments, &mut index, inline_value, "snapshot")
                        .map_err(option_error)?,
                );
            }
            "run-id" => {
                parsed.run_id = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "run-id")
                        .map_err(option_error)?,
                    "run-id",
                )
                .map_err(option_error)?;
            }
            "apply" => {
                parsed.apply = bool_value(inline_value, "apply").map_err(option_error)?;
            }
            "json" => {
                parsed.json = bool_value(inline_value, "json").map_err(option_error)?;
            }
            _ => {
                return Err(DevSnapshotError::new(format!(
                    "flag provided but not defined: -{name}"
                )));
            }
        }
    }
    Ok(parsed)
}

pub fn validate_dev_snapshot_arguments(
    parsed: &ParsedDevSnapshotArguments,
) -> Result<(), DevSnapshotError> {
    if parsed.store.is_empty() {
        return Err(DevSnapshotError::new("--store is required"));
    }
    if parsed.snapshot.as_os_str().is_empty() {
        return Err(DevSnapshotError::new("--snapshot is required"));
    }
    Ok(())
}

fn option_error(error: impl fmt::Display) -> DevSnapshotError {
    DevSnapshotError::new(error.to_string())
}

pub fn run_dev_snapshot_arguments(
    arguments: Vec<OsString>,
) -> Result<DevSnapshotOutput, DevSnapshotError> {
    let parsed = parse_dev_snapshot_arguments(arguments)?;
    validate_dev_snapshot_arguments(&parsed)?;
    let begun = begin_runtime(BeginRunOptions {
        root: parsed.root.clone(),
        capability: CAPABILITY.to_owned(),
        store_id: parsed.store.clone(),
        run_id: parsed.run_id.clone(),
        remote_write: false,
    })
    .map_err(option_error)?;
    let runtime_cannot_claim = begun.provenance.cannot_claim.clone();
    let mut runtime = begun.run;
    let mut report = empty_report();
    let operation_error = match prepare_dev_snapshot_backfill(&parsed) {
        Ok(prepared) => match execute_prepared_dev_snapshot_backfill(&prepared) {
            Ok(executed) => {
                report = executed;
                None
            }
            Err(error) => Some(error),
        },
        Err(error) => Some(error),
    };
    let deploy_error = operation_error
        .as_ref()
        .map(|error| DeployError::with_exit_code(error.to_string(), error.exit_code()));
    let (trace, machine_json, final_error) = finalize_machine_output(
        &mut runtime,
        CAPABILITY,
        &parsed.store,
        REPORT_NAME,
        &report,
        deploy_error.as_ref(),
        runtime_cannot_claim,
    );
    let result_error = final_error
        .map(|error| DevSnapshotError::process(error.to_string(), error.discovered_exit_code()));
    Ok(DevSnapshotOutput {
        report,
        trace,
        machine_json,
        json_requested: parsed.json,
        result_error,
    })
}

pub fn render_dev_snapshot_human(output: &DevSnapshotOutput) -> String {
    if output.result_error.is_some() {
        return format!("runtime run: {}\n", output.trace.run_root);
    }
    let accepted = output
        .report
        .accepted_paths
        .as_deref()
        .map_or(0, <[DevSnapshotPathDecision]>::len);
    let rejected = output
        .report
        .rejected_paths
        .as_deref()
        .map_or(0, <[DevSnapshotPathDecision]>::len);
    format!(
        "dev JSON backfill plan for {}: snapshot={} accepted={} rejected={} apply={} remote_write={}\nruntime run: {}\n",
        output.report.store,
        output.report.snapshot_root,
        accepted,
        rejected,
        output.report.apply,
        output.report.remote_write,
        output.trace.run_root,
    )
}

pub fn prepare_dev_snapshot_backfill(
    options: &ParsedDevSnapshotArguments,
) -> Result<PreparedDevSnapshotBackfill, DevSnapshotError> {
    validate_dev_snapshot_arguments(options)?;
    let project = resolve_project_store(&options.root, &options.store).map_err(option_error)?;
    let root = lexical_absolute(&options.root, "resolve project root")?;
    let snapshot = safe_snapshot_root(&root, &options.store, &options.snapshot)?;
    let paths = snapshot_files(&snapshot)?;

    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    let mut semantic = Vec::new();
    let mut writes = Vec::new();
    let mut preflight_error = None;
    for relative in paths {
        let mut decision = classify_dev_snapshot_path(&relative, &project.store.overlay_path);
        if decision.status != "accepted" {
            rejected.push(decision);
            continue;
        }
        let source = match fs::read(snapshot.join(&decision.path)) {
            Ok(source) => source,
            Err(error) => {
                decision.status = "rejected".to_owned();
                decision.target_bucket = "no_backfill".to_owned();
                decision.target_path.clear();
                decision.reason = format!("cannot read snapshot content: {error}");
                rejected.push(decision);
                continue;
            }
        };
        let target = root.join(&decision.target_path);
        if let Err(error) = super::reject_symlinks_below(&root, &target, "target path") {
            let summary = DevSnapshotSemanticSummary {
                path: decision.path.clone(),
                kind: "json".to_owned(),
                semantic_equal: false,
                changed: true,
                summary: "target path rejected".to_owned(),
                error: error.to_string(),
            };
            if options.apply {
                preflight_error = Some(DevSnapshotError::new(format!(
                    "cannot apply {}: {}",
                    decision.path, summary.error
                )));
            }
            decision.semantic = Some(summary.clone());
            decision.status = "rejected".to_owned();
            decision.target_bucket = "no_backfill".to_owned();
            decision.target_path.clear();
            decision.reason = "target_path_rejected".to_owned();
            semantic.push(summary);
            rejected.push(decision);
            continue;
        }
        let summary = summarize_path(&decision.path, &target, &source);
        if options.apply && !summary.error.is_empty() {
            preflight_error = Some(DevSnapshotError::new(format!(
                "cannot apply {}: {}",
                decision.path, summary.error
            )));
        }
        if summary.error.is_empty() {
            writes.push(PendingWrite {
                target_path: target,
                relative_path: decision.path.clone(),
                source_content: source,
            });
        }
        decision.semantic = Some(summary.clone());
        semantic.push(summary);
        accepted.push(decision);
    }

    let report = DevSnapshotReport {
        stage: DEV_SNAPSHOT_STAGE.to_owned(),
        store: options.store.clone(),
        shopify_store: project.store.shopify_store,
        snapshot_root: path_to_slash(&snapshot),
        apply: options.apply,
        remote_write: false,
        accepted_paths: nullable(accepted),
        rejected_paths: nullable(rejected),
        semantic_diff_summary: nullable(semantic),
        cannot_claim: Some(
            DEV_SNAPSHOT_CANNOT_CLAIM
                .into_iter()
                .map(str::to_owned)
                .collect(),
        ),
    };
    Ok(PreparedDevSnapshotBackfill {
        report,
        writes,
        apply: options.apply,
        preflight_error,
    })
}

pub fn execute_prepared_dev_snapshot_backfill(
    prepared: &PreparedDevSnapshotBackfill,
) -> Result<DevSnapshotReport, DevSnapshotError> {
    if !prepared.apply {
        return Ok(prepared.report());
    }
    if let Some(error) = prepared.preflight_error.as_ref() {
        return Err(error.clone());
    }
    apply_writes(&prepared.writes)?;
    Ok(prepared.report())
}

pub fn classify_dev_snapshot_path(
    relative_path: &str,
    overlay_path: &str,
) -> DevSnapshotPathDecision {
    let Some(clean) = super::clean_theme_path(relative_path) else {
        return rejected(relative_path, "unsafe path");
    };
    if !clean.ends_with(".json") {
        return rejected(&clean, "non_json_use_010_backfill_policy");
    }
    if super::is_app_owned_path(&clean) {
        return rejected(&clean, "app_owned_preserve");
    }
    if clean == "config/markets.json"
        || has_path_prefix(&clean, "assets")
        || has_path_prefix(&clean, "snippets")
    {
        return rejected(&clean, "operational_json_needs_review");
    }
    if clean == "config/settings_data.json" {
        return accepted(
            &clean,
            "store_json",
            &super::join_slash(overlay_path, &clean),
            "store settings data JSON",
        );
    }
    if super::is_direct_child_with_suffix(&clean, "sections", ".json") {
        return accepted(
            &clean,
            "store_json",
            &super::join_slash(overlay_path, &clean),
            "store section group JSON",
        );
    }
    if clean.starts_with("templates/") && clean.ends_with(".json") {
        return accepted(
            &clean,
            "store_json",
            &super::join_slash(overlay_path, &clean),
            "store template JSON",
        );
    }
    if clean == "config/settings_schema.json" {
        return accepted(
            &clean,
            "source_theme",
            &super::join_slash("src", &clean),
            "shared settings schema JSON",
        );
    }
    if super::is_direct_child_with_suffix(&clean, "locales", ".json") {
        return rejected(&clean, "locale_needs_review");
    }
    rejected(&clean, "unknown_json_path")
}

fn accepted(path: &str, bucket: &str, target: &str, reason: &str) -> DevSnapshotPathDecision {
    DevSnapshotPathDecision {
        path: path.to_owned(),
        target_bucket: bucket.to_owned(),
        target_path: target.to_owned(),
        status: "accepted".to_owned(),
        reason: reason.to_owned(),
        semantic: None,
    }
}

fn rejected(path: &str, reason: &str) -> DevSnapshotPathDecision {
    DevSnapshotPathDecision {
        path: path.to_owned(),
        target_bucket: "no_backfill".to_owned(),
        target_path: String::new(),
        status: "rejected".to_owned(),
        reason: reason.to_owned(),
        semantic: None,
    }
}

fn has_path_prefix(path: &str, directory: &str) -> bool {
    path.starts_with(&format!("{directory}/")) && path != format!("{directory}/")
}

fn safe_snapshot_root(
    root: &Path,
    store: &str,
    snapshot: &Path,
) -> Result<PathBuf, DevSnapshotError> {
    let target = if snapshot.is_absolute() {
        lexical_absolute(snapshot, "resolve snapshot root")?
    } else {
        lexical_absolute(&root.join(snapshot), "resolve snapshot root")?
    };
    let allowed = root.join(".runtime").join("pull").join(store);
    let valid = target
        .strip_prefix(&allowed)
        .ok()
        .map(|relative| relative.components().collect::<Vec<_>>())
        .is_some_and(|components| {
            matches!(components.as_slice(), [Component::Normal(run), Component::Normal(theme)] if !run.is_empty() && *theme == std::ffi::OsStr::new("theme"))
        });
    if !valid {
        return Err(DevSnapshotError::new(format!(
            "--snapshot must match .runtime/pull/{store}/<run-id>/theme"
        )));
    }
    super::reject_symlinks_below(root, &target, "--snapshot")
        .map_err(|error| DevSnapshotError::new(error.to_string()))?;
    let metadata = fs::symlink_metadata(&target)
        .map_err(|error| DevSnapshotError::new(format!("read snapshot root: {error}")))?;
    if metadata.file_type().is_symlink() {
        return Err(DevSnapshotError::new("--snapshot contains symlink"));
    }
    if !metadata.is_dir() {
        return Err(DevSnapshotError::new("--snapshot must be a directory"));
    }
    Ok(target)
}

fn snapshot_files(snapshot: &Path) -> Result<Vec<String>, DevSnapshotError> {
    let mut paths = Vec::new();
    walk_snapshot(snapshot, snapshot, &mut paths)?;
    paths.sort();
    Ok(paths)
}

fn walk_snapshot(
    root: &Path,
    directory: &Path,
    paths: &mut Vec<String>,
) -> Result<(), DevSnapshotError> {
    let entries = fs::read_dir(directory)
        .map_err(|error| DevSnapshotError::new(format!("read snapshot: {error}")))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| DevSnapshotError::new(format!("read snapshot: {error}")))?;
        let file_type = entry
            .file_type()
            .map_err(|error| DevSnapshotError::new(format!("read snapshot: {error}")))?;
        let path = entry.path();
        if file_type.is_symlink() {
            return Err(DevSnapshotError::new(
                "read snapshot: snapshot contains symlink",
            ));
        }
        if file_type.is_dir() {
            walk_snapshot(root, &path, paths)?;
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| DevSnapshotError::new("read snapshot: path escaped snapshot root"))?;
        paths.push(path_to_slash(relative));
    }
    Ok(())
}

fn summarize_path(relative: &str, target: &Path, source: &[u8]) -> DevSnapshotSemanticSummary {
    if let Err(error) = normalize_snapshot_json(source) {
        return semantic_error(relative, "snapshot json parse failed", error);
    }
    let target_content = match fs::read(target) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return DevSnapshotSemanticSummary {
                path: relative.to_owned(),
                kind: "json".to_owned(),
                semantic_equal: false,
                changed: true,
                summary: "target missing".to_owned(),
                error: String::new(),
            };
        }
        Err(error) => {
            return semantic_error(relative, "target read failed", error);
        }
    };
    match snapshot_json_semantic_equal(&target_content, source) {
        Ok(true) => DevSnapshotSemanticSummary {
            path: relative.to_owned(),
            kind: "json".to_owned(),
            semantic_equal: true,
            changed: false,
            summary: "json semantic equal".to_owned(),
            error: String::new(),
        },
        Ok(false) => DevSnapshotSemanticSummary {
            path: relative.to_owned(),
            kind: "json".to_owned(),
            semantic_equal: false,
            changed: true,
            summary: "json semantic changed".to_owned(),
            error: String::new(),
        },
        Err(error) => semantic_error(relative, "json semantic compare failed", error),
    }
}

fn semantic_error(
    relative: &str,
    summary: &str,
    error: impl fmt::Display,
) -> DevSnapshotSemanticSummary {
    DevSnapshotSemanticSummary {
        path: relative.to_owned(),
        kind: "json".to_owned(),
        semantic_equal: false,
        changed: true,
        summary: summary.to_owned(),
        error: error.to_string(),
    }
}

fn apply_writes(writes: &[PendingWrite]) -> Result<(), DevSnapshotError> {
    let mut cleanup = PreparedTempCleanup {
        paths: Vec::new(),
        prepared: Vec::new(),
        armed: true,
    };
    for write in writes {
        let normalized = normalize_snapshot_json(&write.source_content).map_err(|error| {
            DevSnapshotError::new(format!(
                "normalize {} before apply: {error}",
                write.relative_path
            ))
        })?;
        let parent = write
            .target_path
            .parent()
            .ok_or_else(|| DevSnapshotError::new("target path has no parent"))?;
        create_target_directories(parent)?;
        let (temporary_path, mut temporary) = create_temporary_target(parent, &write.target_path)?;
        cleanup.paths.push(temporary_path.clone());
        temporary
            .write_all(&normalized)
            .map_err(|error| DevSnapshotError::new(format!("write temporary target: {error}")))?;
        set_temporary_mode(&temporary)?;
        close_temporary(temporary)?;
        cleanup
            .prepared
            .push((temporary_path, write.target_path.clone()));
    }
    for (temporary, target) in &cleanup.prepared {
        fs::rename(temporary, target)
            .map_err(|error| DevSnapshotError::new(format!("rename temporary target: {error}")))?;
    }
    cleanup.armed = false;
    Ok(())
}

fn create_target_directories(path: &Path) -> Result<(), DevSnapshotError> {
    #[cfg(unix)]
    {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o755);
        builder
            .create(path)
            .map_err(|error| DevSnapshotError::new(format!("create target directory: {error}")))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)
            .map_err(|error| DevSnapshotError::new(format!("create target directory: {error}")))
    }
}

#[cfg(unix)]
fn set_temporary_mode(file: &fs::File) -> Result<(), DevSnapshotError> {
    file.set_permissions(fs::Permissions::from_mode(0o644))
        .map_err(|error| DevSnapshotError::new(format!("set temporary target mode: {error}")))
}

#[cfg(not(unix))]
fn set_temporary_mode(file: &fs::File) -> Result<(), DevSnapshotError> {
    let mut permissions = file
        .metadata()
        .map_err(|error| DevSnapshotError::new(format!("read temporary target mode: {error}")))?
        .permissions();
    permissions.set_readonly(false);
    file.set_permissions(permissions)
        .map_err(|error| DevSnapshotError::new(format!("set temporary target mode: {error}")))
}

fn create_temporary_target(
    parent: &Path,
    target: &Path,
) -> Result<(PathBuf, fs::File), DevSnapshotError> {
    let base = target
        .file_name()
        .ok_or_else(|| DevSnapshotError::new("target path has no file name"))?
        .to_string_lossy();
    for _ in 0..32 {
        let mut random = [0_u8; 8];
        getrandom::fill(&mut random)
            .map_err(|_| DevSnapshotError::new("create temporary target"))?;
        let suffix = random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let candidate = parent.join(format!(".{base}.tmp-{suffix}"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(DevSnapshotError::new(format!(
                    "create temporary target: {error}"
                )));
            }
        }
    }
    Err(DevSnapshotError::new("create unique temporary target"))
}

#[cfg(unix)]
fn close_temporary(file: fs::File) -> Result<(), DevSnapshotError> {
    let raw = file.into_raw_fd();
    // SAFETY: `into_raw_fd` transfers the sole descriptor and `try_close`
    // consumes it on both success and failure.
    unsafe { rustix::io::try_close(raw) }
        .map_err(|error| DevSnapshotError::new(format!("close temporary target: {error}")))
}

#[cfg(not(unix))]
fn close_temporary(file: fs::File) -> Result<(), DevSnapshotError> {
    drop(file);
    Ok(())
}

#[derive(Default)]
struct PreparedTempCleanup {
    paths: Vec<PathBuf>,
    prepared: Vec<(PathBuf, PathBuf)>,
    armed: bool,
}

impl Drop for PreparedTempCleanup {
    fn drop(&mut self) {
        if self.armed {
            for path in &self.paths {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn lexical_absolute(path: &Path, context: &str) -> Result<PathBuf, DevSnapshotError> {
    std::path::absolute(path).map_err(|error| DevSnapshotError::new(format!("{context}: {error}")))
}

fn path_to_slash(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn nullable<T>(values: Vec<T>) -> Option<Vec<T>> {
    (!values.is_empty()).then_some(values)
}

fn empty_report() -> DevSnapshotReport {
    DevSnapshotReport {
        stage: String::new(),
        store: String::new(),
        shopify_store: String::new(),
        snapshot_root: String::new(),
        apply: false,
        remote_write: false,
        accepted_paths: None,
        rejected_paths: None,
        semantic_diff_summary: None,
        cannot_claim: None,
    }
}
