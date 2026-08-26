//! Deploy-purpose artifact materialization and runtime evidence.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::composition::materialize::{MaterializationError, MaterializationOutcome, materialize};
use crate::composition::plan::{
    CompositionPlan, CompositionPurpose, inspect_composition_for_purpose,
};
use crate::composition::tree::{
    HASH_ALGORITHM, TreeKind, freeze_tree, is_canonical_overlay_payload_path,
};
use crate::evidence::{
    EvaluationEvidence, Finding, PatchEvidence, ThemeIdentity, evaluation_to_compact_json,
};

use super::encoding::{RuntimeTrace, encode_with_runtime};
use super::options::{
    DeployOptionError, ParsedFlagToken, bool_value, parse_flag_token, scalar_value, string_value,
};
use super::orchestrate::{
    DeployError, display_error, finish_runtime, join_optional, join_optional_error,
};
use super::runtime::{
    ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, Run, Sensitivity,
    replace_lone_surrogate_escapes,
};
use super::source::{BeginRunOptions, begin_runtime, inspect_source, with_runtime_path_limitation};
use super::unicode15::{equal_fold_ascii_key, trim_space};

const CAPABILITY: &str = "deploy-plan";
const REPORT_NAME: &str = "deploy-plan.json";
const REPORT_LIMIT: u64 = 16 * 1024 * 1024;
const EVALUATION_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    mode: u32,
    size: u64,
    mtime_seconds: i64,
    mtime_nanoseconds: i64,
    regular: bool,
    symlink: bool,
}

impl FileIdentity {
    #[cfg(unix)]
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            mode: metadata.mode(),
            size: metadata.size(),
            mtime_seconds: metadata.mtime(),
            mtime_nanoseconds: metadata.mtime_nsec(),
            regular: metadata.is_file(),
            symlink: metadata.file_type().is_symlink(),
        }
    }

    #[cfg(not(unix))]
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        use std::time::UNIX_EPOCH;

        let modified = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(UNIX_EPOCH).ok());
        Self {
            device: 0,
            inode: 0,
            mode: u32::from(metadata.permissions().readonly()),
            size: metadata.len(),
            mtime_seconds: modified
                .and_then(|value| i64::try_from(value.as_secs()).ok())
                .unwrap_or_default(),
            mtime_nanoseconds: modified
                .map(|value| i64::from(value.subsec_nanos()))
                .unwrap_or_default(),
            regular: metadata.is_file(),
            symlink: metadata.file_type().is_symlink(),
        }
    }

    fn same_file_and_metadata(&self, other: &Self) -> bool {
        self.device == other.device
            && self.inode == other.inode
            && self.mode == other.mode
            && self.size == other.size
            && self.mtime_seconds == other.mtime_seconds
            && self.mtime_nanoseconds == other.mtime_nanoseconds
    }
}

trait EvidenceReader: Read {
    fn metadata_identity(&self) -> io::Result<FileIdentity>;
}

impl EvidenceReader for File {
    fn metadata_identity(&self) -> io::Result<FileIdentity> {
        self.metadata()
            .map(|value| FileIdentity::from_metadata(&value))
    }
}

trait EvidenceFilesystem {
    type Reader: EvidenceReader;

    fn lstat_identity(&self, target: &Path) -> io::Result<FileIdentity>;
    fn open_reader(&self, target: &Path) -> io::Result<Self::Reader>;
}

struct RealEvidenceFilesystem;

impl EvidenceFilesystem for RealEvidenceFilesystem {
    type Reader = File;

    fn lstat_identity(&self, target: &Path) -> io::Result<FileIdentity> {
        fs::symlink_metadata(target).map(|value| FileIdentity::from_metadata(&value))
    }

    fn open_reader(&self, target: &Path) -> io::Result<Self::Reader> {
        File::open(target)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeployPlanArguments {
    pub root: PathBuf,
    pub store: String,
    pub out: PathBuf,
    pub run_id: String,
    pub json: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GovernancePatch {
    pub patch_id: String,
    pub declared_state: String,
    pub effective_state: Option<String>,
    pub applicable: bool,
    pub selected: bool,
    pub materialized: bool,
    pub reviewed_vendor_hashes: BTreeMap<String, String>,
    pub current_vendor_hashes: BTreeMap<String, String>,
    pub reviewed_payload_hashes: BTreeMap<String, String>,
    pub current_payload_hashes: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployOverlayGovernance {
    pub schema_version: u8,
    pub store: String,
    pub manifest_schema_version: u8,
    pub manifest_id: String,
    pub include_mode: String,
    pub registry_schema_version: u8,
    pub evaluation_schema_version: u8,
    pub evaluation_purpose: String,
    pub evaluation_ref: String,
    pub evaluation_sha256: String,
    pub selected_files: Vec<String>,
    pub excluded_files: Vec<String>,
    pub scope_excluded_files: Vec<String>,
    pub patches: Vec<GovernancePatch>,
    pub deliverable: bool,
    pub artifact_root_hash_algorithm: String,
    pub blocking_findings: Vec<String>,
    pub control_file_leaks: Vec<String>,
    pub artifact_root_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DeployArtifactReport {
    pub store: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shopify_store: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_status: Option<String>,
    pub source_root: String,
    pub store_root: String,
    pub output_root: String,
    pub overlay_jsons: i64,
    pub registry_stores: i64,
    pub allowed_root_dirs: Vec<String>,
    pub theme_root_dirs: Vec<ThemeRootName>,
    pub overlays_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlays_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlays_manifest_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlays_mode: Option<String>,
    pub overlay_file_count: i64,
    pub overlay_files: Vec<String>,
    pub overlay_evaluation: EvaluationEvidence,
    pub overlay_governance: DeployOverlayGovernance,
    pub artifact_root_algorithm: String,
    pub artifact_root_sha256: String,
    pub control_file_leaks: Vec<String>,
    pub artifact_published: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_warning: Option<String>,
    pub remote_write: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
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
        struct NullNoopVisitor<Value>(std::marker::PhantomData<Value>);

        impl<'de, Value> Visitor<'de> for NullNoopVisitor<Value>
        where
            Value: Deserialize<'de>,
        {
            type Value = NullNoop<Value>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("null or a deploy report field value")
            }

            fn visit_none<ErrorType>(self) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(NullNoop(None))
            }

            fn visit_unit<ErrorType>(self) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(NullNoop(None))
            }

            fn visit_some<NestedDeserializer>(
                self,
                nested: NestedDeserializer,
            ) -> Result<Self::Value, NestedDeserializer::Error>
            where
                NestedDeserializer: Deserializer<'de>,
            {
                Value::deserialize(nested).map(|value| NullNoop(Some(value)))
            }
        }

        deserializer.deserialize_option(NullNoopVisitor(std::marker::PhantomData))
    }
}

impl<'de> Deserialize<'de> for DeployArtifactReport {
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        struct ReportVisitor;

        impl<'de> Visitor<'de> for ReportVisitor {
            type Value = DeployArtifactReport;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a deploy artifact report object")
            }

            fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
            where
                Access: MapAccess<'de>,
            {
                let mut report = empty_report();
                while let Some(key) = access.next_key::<String>()? {
                    if report_key(&key, "store", "Store") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.store = value;
                        }
                    } else if report_key(&key, "shopify_store", "ShopifyStore") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.shopify_store = Some(value);
                        }
                    } else if report_key(&key, "store_status", "StoreStatus") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.store_status = Some(value);
                        }
                    } else if report_key(&key, "source_root", "SourceRoot") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.source_root = value;
                        }
                    } else if report_key(&key, "store_root", "StoreRoot") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.store_root = value;
                        }
                    } else if report_key(&key, "output_root", "OutputRoot") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.output_root = value;
                        }
                    } else if report_key(&key, "overlay_jsons", "OverlayJSONs") {
                        if let Some(value) = access.next_value::<NullNoop<i64>>()?.0 {
                            report.overlay_jsons = value;
                        }
                    } else if report_key(&key, "registry_stores", "RegistryStores") {
                        if let Some(value) = access.next_value::<NullNoop<i64>>()?.0 {
                            report.registry_stores = value;
                        }
                    } else if report_key(&key, "allowed_root_dirs", "AllowedRootDir") {
                        report.allowed_root_dirs = access
                            .next_value::<Option<Vec<String>>>()?
                            .unwrap_or_default();
                    } else if report_key(&key, "theme_root_dirs", "ThemeRootDirs") {
                        report.theme_root_dirs = access
                            .next_value::<Option<Vec<ThemeRootName>>>()?
                            .unwrap_or_default();
                    } else if report_key(&key, "overlays_enabled", "OverlayEnabled") {
                        if let Some(value) = access.next_value::<NullNoop<bool>>()?.0 {
                            report.overlays_enabled = value;
                        }
                    } else if report_key(&key, "overlays_root", "OverlayRoot") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.overlays_root = Some(value);
                        }
                    } else if report_key(&key, "overlays_manifest_id", "OverlayManifestID") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.overlays_manifest_id = Some(value);
                        }
                    } else if report_key(&key, "overlays_mode", "OverlayMode") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.overlays_mode = Some(value);
                        }
                    } else if report_key(&key, "overlay_file_count", "OverlayFileCount") {
                        if let Some(value) = access.next_value::<NullNoop<i64>>()?.0 {
                            report.overlay_file_count = value;
                        }
                    } else if report_key(&key, "overlay_files", "OverlayFiles") {
                        report.overlay_files = access
                            .next_value::<Option<Vec<String>>>()?
                            .unwrap_or_default();
                    } else if report_key(&key, "overlay_evaluation", "OverlayEvaluation") {
                        if let Some(value) = access.next_value::<NullNoop<EvaluationEvidence>>()?.0
                        {
                            report.overlay_evaluation = value;
                        }
                    } else if report_key(&key, "overlay_governance", "OverlayGovernance") {
                        if let Some(value) =
                            access.next_value::<NullNoop<DeployOverlayGovernance>>()?.0
                        {
                            report.overlay_governance = value;
                        }
                    } else if report_key(&key, "artifact_root_algorithm", "ArtifactRootAlgorithm") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.artifact_root_algorithm = value;
                        }
                    } else if report_key(&key, "artifact_root_sha256", "ArtifactRootSHA256") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.artifact_root_sha256 = value;
                        }
                    } else if report_key(&key, "control_file_leaks", "ControlFileLeaks") {
                        report.control_file_leaks = access
                            .next_value::<Option<Vec<String>>>()?
                            .unwrap_or_default();
                    } else if report_key(&key, "artifact_published", "ArtifactPublished") {
                        if let Some(value) = access.next_value::<NullNoop<bool>>()?.0 {
                            report.artifact_published = value;
                        }
                    } else if report_key(&key, "cleanup_warning", "CleanupWarning") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.cleanup_warning = Some(value);
                        }
                    } else if report_key(&key, "remote_write", "RemoteWrite") {
                        if let Some(value) = access.next_value::<NullNoop<bool>>()?.0 {
                            report.remote_write = value;
                        }
                    } else if report_key(&key, "runtime_root", "RuntimeRoot") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.runtime_root = Some(value);
                        }
                    } else if report_key(&key, "report_path", "ReportPath") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            report.report_path = Some(value);
                        }
                    } else {
                        return Err(de::Error::unknown_field(&key, REPORT_FIELDS));
                    }
                }
                Ok(report)
            }
        }

        deserializer.deserialize_map(ReportVisitor)
    }
}

const REPORT_FIELDS: &[&str] = &[
    "store",
    "shopify_store",
    "store_status",
    "source_root",
    "store_root",
    "output_root",
    "overlay_jsons",
    "registry_stores",
    "allowed_root_dirs",
    "theme_root_dirs",
    "overlays_enabled",
    "overlays_root",
    "overlays_manifest_id",
    "overlays_mode",
    "overlay_file_count",
    "overlay_files",
    "overlay_evaluation",
    "overlay_governance",
    "artifact_root_algorithm",
    "artifact_root_sha256",
    "control_file_leaks",
    "artifact_published",
    "cleanup_warning",
    "remote_write",
    "runtime_root",
    "report_path",
];

fn report_key(actual: &str, tag: &str, field: &str) -> bool {
    equal_fold_ascii_key(actual, tag) || equal_fold_ascii_key(actual, field)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeRootName {
    raw: Vec<u8>,
}

impl ThemeRootName {
    pub fn raw_bytes(&self) -> &[u8] {
        &self.raw
    }
}

impl Serialize for ThemeRootName {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&go_lossy_utf8(&self.raw))
    }
}

impl<'de> Deserialize<'de> for ThemeRootName {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(|value| Self {
            raw: value.into_bytes(),
        })
    }
}

#[derive(Debug)]
pub struct DeployArtifactOutput {
    pub report: DeployArtifactReport,
    pub trace: RuntimeTrace,
    pub machine_json: String,
    pub json_requested: bool,
    pub result_error: Option<DeployError>,
}

pub fn parse_deploy_plan_arguments(
    arguments: Vec<OsString>,
) -> Result<DeployPlanArguments, DeployOptionError> {
    let arguments = arguments
        .into_iter()
        .filter(|argument| argument != OsStr::new("--"))
        .collect::<Vec<_>>();
    let mut root = PathBuf::from(".");
    let mut store = String::new();
    let mut out = PathBuf::new();
    let mut run_id = String::new();
    let mut json = false;
    let mut index = 0usize;
    while index < arguments.len() {
        let token = parse_flag_token(&arguments[index])?;
        let ParsedFlagToken::Flag { name, inline_value } = token else {
            break;
        };
        index += 1;
        match name.as_str() {
            "root" => {
                root = PathBuf::from(scalar_value(&arguments, &mut index, inline_value, "root")?)
            }
            "store" => {
                store = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "store")?,
                    "store",
                )?
            }
            "out" => {
                out = PathBuf::from(scalar_value(&arguments, &mut index, inline_value, "out")?)
            }
            "run-id" => {
                run_id = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "run-id")?,
                    "run-id",
                )?
            }
            "json" => json = bool_value(inline_value, "json")?,
            _ => {
                return Err(DeployOptionError::new(format!(
                    "flag provided but not defined: -{name}"
                )));
            }
        }
    }
    if store.is_empty() {
        return Err(DeployOptionError::new("--store is required"));
    }
    if out.as_os_str().is_empty() {
        return Err(DeployOptionError::new("--out is required"));
    }
    Ok(DeployPlanArguments {
        root,
        store,
        out,
        run_id,
        json,
    })
}

pub fn run_deploy_plan_arguments(
    arguments: Vec<OsString>,
) -> Result<DeployArtifactOutput, DeployError> {
    run_deploy_plan_arguments_with_materializer(arguments, |plan, target| materialize(plan, target))
}

fn run_deploy_plan_arguments_with_materializer<Materializer>(
    arguments: Vec<OsString>,
    materialize_theme: Materializer,
) -> Result<DeployArtifactOutput, DeployError>
where
    Materializer:
        FnOnce(&CompositionPlan, &Path) -> Result<MaterializationOutcome, MaterializationError>,
{
    let arguments = parse_deploy_plan_arguments(arguments).map_err(display_error)?;
    let begun = begin_runtime(BeginRunOptions {
        root: arguments.root.clone(),
        capability: CAPABILITY.to_owned(),
        store_id: arguments.store.clone(),
        run_id: arguments.run_id,
        remote_write: false,
    })
    .map_err(display_error)?;
    let mut runtime = begun.run;
    let cannot_claim = with_runtime_path_limitation(begun.provenance.cannot_claim);

    let (report, mut operation_error) = create_artifact_with_materializer(
        &arguments.root,
        &arguments.store,
        &arguments.out,
        &mut runtime,
        materialize_theme,
    );
    if let Some(stability_error) = validate_source_stable(&arguments.root, &runtime) {
        operation_error = Some(join_optional_error(operation_error, stability_error));
    }
    let (trace, result_error) = finish_runtime(
        &mut runtime,
        CAPABILITY,
        &arguments.store,
        REPORT_NAME,
        &report,
        operation_error.as_ref(),
        cannot_claim,
    );
    let machine_json = encode_with_runtime(&report, &trace).map_err(display_error)?;
    Ok(DeployArtifactOutput {
        report,
        trace,
        machine_json,
        json_requested: arguments.json,
        result_error,
    })
}

pub fn render_deploy_plan_human(output: &DeployArtifactOutput) -> String {
    format!(
        "deploy plan for {}: out={} overlay_json={} registry_stores={} artifact_published={} root_sha256={} remote_write=false cleanup_warning={:?}\nruntime run: {}\n",
        output.report.store,
        output.report.output_root,
        output.report.overlay_jsons,
        output.report.registry_stores,
        output.report.artifact_published,
        output.report.artifact_root_sha256,
        output.report.cleanup_warning.as_deref().unwrap_or_default(),
        output.trace.run_root,
    )
}

pub fn read_evidence(
    root: &Path,
    store: &str,
    evidence_path: &Path,
) -> Result<DeployArtifactReport, DeployError> {
    if !safe_ascii_segment(store) {
        return Err(DeployError::new("store must be a safe path segment"));
    }
    if evidence_path.as_os_str().is_empty() {
        return Err(DeployError::new(
            "deploy evidence path is required; latest fallback is forbidden",
        ));
    }
    let root = fs::canonicalize(root)
        .map_err(|_| DeployError::new("resolve deploy evidence project root"))?;
    let requested = if evidence_path.is_absolute() {
        evidence_path.to_path_buf()
    } else {
        root.join(evidence_path)
    };
    let initial = fs::symlink_metadata(&requested)
        .map_err(|_| DeployError::new("inspect deploy evidence path"))?;
    if initial.file_type().is_symlink() {
        return Err(DeployError::new(
            "deploy evidence path must not be a symlink",
        ));
    }
    let target = fs::canonicalize(&requested)
        .map_err(|_| DeployError::new("resolve deploy evidence path"))?;
    let relative = target
        .strip_prefix(&root)
        .map_err(|_| DeployError::new("deploy evidence is outside the project root"))?;
    let segments = normal_segments(relative)?;
    validate_report_path_segments(&segments, store)?;
    reject_symlinks_below(&root, &target)?;
    let run_id = segments[3];
    let runtime = Run::load(&root, CAPABILITY, store, run_id).map_err(display_error)?;
    let actual_run_root = fs::canonicalize(
        target
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| DeployError::new("deploy evidence runtime path is invalid"))?,
    )
    .map_err(|_| DeployError::new("resolve deploy evidence runtime path"))?;
    let manifest_run_root = fs::canonicalize(runtime.path())
        .map_err(|_| DeployError::new("resolve runtime manifest path"))?;
    if actual_run_root != manifest_run_root {
        return Err(DeployError::new(
            "deploy evidence runtime path does not match manifest identity",
        ));
    }
    if runtime.status() != "succeeded" {
        return Err(DeployError::new(
            "deploy evidence runtime status is not succeeded",
        ));
    }
    runtime.validate_artifacts().map_err(display_error)?;
    let report_artifact = require_runtime_artifact(&runtime, "reports/deploy-plan.json", "report")?;
    let body = strong_read_registered(&target, report_artifact, REPORT_LIMIT)?;
    let report = decode_report(&body)?;
    if report.store != store {
        return Err(DeployError::new(
            "deploy evidence store does not match the requested store",
        ));
    }
    validate_report_with_runtime(&root, &runtime, &report)?;
    Ok(report)
}

fn validate_report_path_segments(segments: &[&str], store: &str) -> Result<(), DeployError> {
    if segments.len() != 6
        || segments[0] != ".runtime"
        || segments[1] != CAPABILITY
        || segments[2] != store
        || segments[4] != "reports"
        || segments[5] != REPORT_NAME
    {
        return Err(DeployError::new(
            "deploy report must be the exact .runtime/deploy-plan/<store>/<run-id>/reports/deploy-plan.json",
        ));
    }
    Ok(())
}

pub(crate) fn decode_report(body: &[u8]) -> Result<DeployArtifactReport, DeployError> {
    if body.is_empty() || u64::try_from(body.len()).unwrap_or(u64::MAX) > REPORT_LIMIT {
        return Err(DeployError::new("deploy report size is invalid"));
    }
    let decoded = String::from_utf8_lossy(body);
    let decoded = replace_lone_surrogate_escapes(&decoded);
    let mut deserializer = serde_json::Deserializer::from_str(&decoded);
    let wire = WireValue::deserialize(&mut deserializer)
        .map_err(|_| DeployError::new("parse deploy report"))?;
    deserializer
        .end()
        .map_err(|_| DeployError::new("parse deploy report trailing content"))?;
    let normalized = normalize_wire_object(wire, WireContext::Report)?;
    DeployArtifactReport::deserialize(normalized)
        .map_err(|_| DeployError::new("parse deploy report"))
}

#[derive(Debug)]
enum WireValue {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<WireValue>),
    Object(Vec<(String, WireValue)>),
}

impl<'de> Deserialize<'de> for WireValue {
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        struct WireVisitor;

        impl<'de> Visitor<'de> for WireVisitor {
            type Value = WireValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON value")
            }

            fn visit_unit<ErrorType>(self) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(WireValue::Null)
            }

            fn visit_none<ErrorType>(self) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(WireValue::Null)
            }

            fn visit_bool<ErrorType>(self, value: bool) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(WireValue::Bool(value))
            }

            fn visit_i64<ErrorType>(self, value: i64) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(WireValue::Number(value.into()))
            }

            fn visit_u64<ErrorType>(self, value: u64) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(WireValue::Number(value.into()))
            }

            fn visit_f64<ErrorType>(self, value: f64) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                serde_json::Number::from_f64(value)
                    .map(WireValue::Number)
                    .ok_or_else(|| de::Error::custom("invalid JSON number"))
            }

            fn visit_str<ErrorType>(self, value: &str) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(WireValue::String(value.to_owned()))
            }

            fn visit_string<ErrorType>(self, value: String) -> Result<Self::Value, ErrorType>
            where
                ErrorType: de::Error,
            {
                Ok(WireValue::String(value))
            }

            fn visit_seq<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
            where
                Access: SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = access.next_element()? {
                    values.push(value);
                }
                Ok(WireValue::Array(values))
            }

            fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
            where
                Access: MapAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(entry) = access.next_entry()? {
                    values.push(entry);
                }
                Ok(WireValue::Object(values))
            }
        }

        deserializer.deserialize_any(WireVisitor)
    }
}

#[derive(Clone, Copy)]
enum WireContext {
    Report,
    Evaluation,
    ThemeIdentity,
    EvaluationPatch,
    Finding,
    Governance,
    GovernancePatch,
}

#[derive(Clone, Copy)]
enum WireChild {
    String,
    OptionalString,
    Bool,
    Integer,
    StringArray,
    RequiredStringArray,
    Object(WireContext),
    ObjectArray(WireContext),
    StringMap,
}

struct WireField {
    tag: &'static str,
    go_name: &'static str,
    child: WireChild,
}

fn normalize_wire_object(
    value: WireValue,
    context: WireContext,
) -> Result<serde_json::Value, DeployError> {
    let WireValue::Object(entries) = value else {
        return Ok(wire_value(value));
    };
    let fields = wire_fields(context);
    let mut normalized = serde_json::Map::new();
    for (key, value) in entries {
        let field = fields
            .iter()
            .find(|field| report_key(&key, field.tag, field.go_name))
            .ok_or_else(|| DeployError::new("parse deploy report unknown field"))?;
        if let Some(value) = normalize_wire_child(value, field.child)? {
            normalized.insert(field.tag.to_owned(), value);
        }
    }
    Ok(serde_json::Value::Object(normalized))
}

fn normalize_wire_child(
    value: WireValue,
    child: WireChild,
) -> Result<Option<serde_json::Value>, DeployError> {
    if matches!(value, WireValue::Null) {
        if matches!(child, WireChild::RequiredStringArray) {
            return Err(DeployError::new(
                "deploy report artifact projection does not match governance",
            ));
        }
        return Ok(match child {
            WireChild::String | WireChild::Bool | WireChild::Integer | WireChild::Object(_) => None,
            WireChild::OptionalString
            | WireChild::StringArray
            | WireChild::RequiredStringArray
            | WireChild::ObjectArray(_)
            | WireChild::StringMap => Some(serde_json::Value::Null),
        });
    }
    match child {
        WireChild::String | WireChild::OptionalString => match value {
            WireValue::String(value) => Ok(Some(serde_json::Value::String(value))),
            _ => Err(DeployError::new("parse deploy report field type")),
        },
        WireChild::Bool => match value {
            WireValue::Bool(value) => Ok(Some(serde_json::Value::Bool(value))),
            _ => Err(DeployError::new("parse deploy report field type")),
        },
        WireChild::Integer => match value {
            WireValue::Number(value) if value.as_i64().is_some() => {
                Ok(Some(serde_json::Value::Number(value)))
            }
            _ => Err(DeployError::new("parse deploy report field type")),
        },
        WireChild::StringArray | WireChild::RequiredStringArray => {
            let WireValue::Array(values) = value else {
                return Err(DeployError::new("parse deploy report field type"));
            };
            let mut normalized = Vec::with_capacity(values.len());
            for value in values {
                normalized.push(match value {
                    WireValue::String(value) => serde_json::Value::String(value),
                    WireValue::Null => serde_json::Value::String(String::new()),
                    _ => return Err(DeployError::new("parse deploy report field type")),
                });
            }
            Ok(Some(serde_json::Value::Array(normalized)))
        }
        WireChild::Object(context) => normalize_wire_object(value, context).map(Some),
        WireChild::ObjectArray(context) => {
            let WireValue::Array(values) = value else {
                return Err(DeployError::new("parse deploy report field type"));
            };
            values
                .into_iter()
                .map(|value| normalize_wire_object(value, context))
                .collect::<Result<Vec<_>, _>>()
                .map(serde_json::Value::Array)
                .map(Some)
        }
        WireChild::StringMap => {
            let WireValue::Object(entries) = value else {
                return Err(DeployError::new("parse deploy report field type"));
            };
            let mut normalized = serde_json::Map::new();
            for (key, value) in entries {
                let value = match value {
                    WireValue::String(value) => value,
                    WireValue::Null => String::new(),
                    _ => return Err(DeployError::new("parse deploy report field type")),
                };
                normalized.insert(key, serde_json::Value::String(value));
            }
            Ok(Some(serde_json::Value::Object(normalized)))
        }
    }
}

fn wire_value(value: WireValue) -> serde_json::Value {
    match value {
        WireValue::Null => serde_json::Value::Null,
        WireValue::Bool(value) => serde_json::Value::Bool(value),
        WireValue::Number(value) => serde_json::Value::Number(value),
        WireValue::String(value) => serde_json::Value::String(value),
        WireValue::Array(values) => {
            serde_json::Value::Array(values.into_iter().map(wire_value).collect())
        }
        WireValue::Object(entries) => {
            let mut values = serde_json::Map::new();
            for (key, value) in entries {
                values.insert(key, wire_value(value));
            }
            serde_json::Value::Object(values)
        }
    }
}

fn wire_fields(context: WireContext) -> &'static [WireField] {
    match context {
        WireContext::Report => REPORT_WIRE_FIELDS,
        WireContext::Evaluation => EVALUATION_WIRE_FIELDS,
        WireContext::ThemeIdentity => THEME_IDENTITY_WIRE_FIELDS,
        WireContext::EvaluationPatch => EVALUATION_PATCH_WIRE_FIELDS,
        WireContext::Finding => FINDING_WIRE_FIELDS,
        WireContext::Governance => GOVERNANCE_WIRE_FIELDS,
        WireContext::GovernancePatch => GOVERNANCE_PATCH_WIRE_FIELDS,
    }
}

const REPORT_WIRE_FIELDS: &[WireField] = &[
    WireField {
        tag: "store",
        go_name: "Store",
        child: WireChild::String,
    },
    WireField {
        tag: "shopify_store",
        go_name: "ShopifyStore",
        child: WireChild::String,
    },
    WireField {
        tag: "store_status",
        go_name: "StoreStatus",
        child: WireChild::String,
    },
    WireField {
        tag: "source_root",
        go_name: "SourceRoot",
        child: WireChild::String,
    },
    WireField {
        tag: "store_root",
        go_name: "StoreRoot",
        child: WireChild::String,
    },
    WireField {
        tag: "output_root",
        go_name: "OutputRoot",
        child: WireChild::String,
    },
    WireField {
        tag: "overlay_jsons",
        go_name: "OverlayJSONs",
        child: WireChild::Integer,
    },
    WireField {
        tag: "registry_stores",
        go_name: "RegistryStores",
        child: WireChild::Integer,
    },
    WireField {
        tag: "allowed_root_dirs",
        go_name: "AllowedRootDir",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "theme_root_dirs",
        go_name: "ThemeRootDirs",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "overlays_enabled",
        go_name: "OverlayEnabled",
        child: WireChild::Bool,
    },
    WireField {
        tag: "overlays_root",
        go_name: "OverlayRoot",
        child: WireChild::String,
    },
    WireField {
        tag: "overlays_manifest_id",
        go_name: "OverlayManifestID",
        child: WireChild::String,
    },
    WireField {
        tag: "overlays_mode",
        go_name: "OverlayMode",
        child: WireChild::String,
    },
    WireField {
        tag: "overlay_file_count",
        go_name: "OverlayFileCount",
        child: WireChild::Integer,
    },
    WireField {
        tag: "overlay_files",
        go_name: "OverlayFiles",
        child: WireChild::RequiredStringArray,
    },
    WireField {
        tag: "overlay_evaluation",
        go_name: "OverlayEvaluation",
        child: WireChild::Object(WireContext::Evaluation),
    },
    WireField {
        tag: "overlay_governance",
        go_name: "OverlayGovernance",
        child: WireChild::Object(WireContext::Governance),
    },
    WireField {
        tag: "artifact_root_algorithm",
        go_name: "ArtifactRootAlgorithm",
        child: WireChild::String,
    },
    WireField {
        tag: "artifact_root_sha256",
        go_name: "ArtifactRootSHA256",
        child: WireChild::String,
    },
    WireField {
        tag: "control_file_leaks",
        go_name: "ControlFileLeaks",
        child: WireChild::RequiredStringArray,
    },
    WireField {
        tag: "artifact_published",
        go_name: "ArtifactPublished",
        child: WireChild::Bool,
    },
    WireField {
        tag: "cleanup_warning",
        go_name: "CleanupWarning",
        child: WireChild::String,
    },
    WireField {
        tag: "remote_write",
        go_name: "RemoteWrite",
        child: WireChild::Bool,
    },
    WireField {
        tag: "runtime_root",
        go_name: "RuntimeRoot",
        child: WireChild::String,
    },
    WireField {
        tag: "report_path",
        go_name: "ReportPath",
        child: WireChild::String,
    },
];

const EVALUATION_WIRE_FIELDS: &[WireField] = &[
    WireField {
        tag: "schemaVersion",
        go_name: "SchemaVersion",
        child: WireChild::Integer,
    },
    WireField {
        tag: "store",
        go_name: "Store",
        child: WireChild::String,
    },
    WireField {
        tag: "purpose",
        go_name: "Purpose",
        child: WireChild::String,
    },
    WireField {
        tag: "manifestSchemaVersion",
        go_name: "ManifestSchemaVersion",
        child: WireChild::Integer,
    },
    WireField {
        tag: "manifestId",
        go_name: "ManifestID",
        child: WireChild::String,
    },
    WireField {
        tag: "includeMode",
        go_name: "IncludeMode",
        child: WireChild::String,
    },
    WireField {
        tag: "registrySchemaVersion",
        go_name: "RegistrySchemaVersion",
        child: WireChild::Integer,
    },
    WireField {
        tag: "themeIdentity",
        go_name: "ThemeIdentity",
        child: WireChild::Object(WireContext::ThemeIdentity),
    },
    WireField {
        tag: "reviewIntent",
        go_name: "ReviewIntent",
        child: WireChild::OptionalString,
    },
    WireField {
        tag: "selectedFiles",
        go_name: "SelectedFiles",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "excludedFiles",
        go_name: "ExcludedFiles",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "scopeExcludedFiles",
        go_name: "ScopeExcludedFiles",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "patches",
        go_name: "Patches",
        child: WireChild::ObjectArray(WireContext::EvaluationPatch),
    },
    WireField {
        tag: "findings",
        go_name: "Findings",
        child: WireChild::ObjectArray(WireContext::Finding),
    },
    WireField {
        tag: "deliverable",
        go_name: "Deliverable",
        child: WireChild::Bool,
    },
    WireField {
        tag: "materializedRootHashAlgorithm",
        go_name: "MaterializedRootHashAlgorithm",
        child: WireChild::String,
    },
    WireField {
        tag: "materializedRootSha256",
        go_name: "MaterializedRootSHA256",
        child: WireChild::OptionalString,
    },
];

const THEME_IDENTITY_WIRE_FIELDS: &[WireField] = &[
    WireField {
        tag: "name",
        go_name: "Name",
        child: WireChild::String,
    },
    WireField {
        tag: "author",
        go_name: "Author",
        child: WireChild::String,
    },
    WireField {
        tag: "version",
        go_name: "Version",
        child: WireChild::String,
    },
    WireField {
        tag: "sourcePath",
        go_name: "SourcePath",
        child: WireChild::String,
    },
    WireField {
        tag: "sourceSha256",
        go_name: "SourceSHA256",
        child: WireChild::String,
    },
];

const EVALUATION_PATCH_WIRE_FIELDS: &[WireField] = &[
    WireField {
        tag: "patchId",
        go_name: "PatchID",
        child: WireChild::String,
    },
    WireField {
        tag: "declaredState",
        go_name: "DeclaredState",
        child: WireChild::String,
    },
    WireField {
        tag: "placement",
        go_name: "Placement",
        child: WireChild::String,
    },
    WireField {
        tag: "effectiveState",
        go_name: "EffectiveState",
        child: WireChild::OptionalString,
    },
    WireField {
        tag: "applicable",
        go_name: "Applicable",
        child: WireChild::Bool,
    },
    WireField {
        tag: "selected",
        go_name: "Selected",
        child: WireChild::Bool,
    },
    WireField {
        tag: "materialized",
        go_name: "Materialized",
        child: WireChild::Bool,
    },
    WireField {
        tag: "reviewedVendorHashes",
        go_name: "ReviewedVendorHashes",
        child: WireChild::StringMap,
    },
    WireField {
        tag: "currentVendorHashes",
        go_name: "CurrentVendorHashes",
        child: WireChild::StringMap,
    },
    WireField {
        tag: "reviewedPayloadHashes",
        go_name: "ReviewedPayloadHashes",
        child: WireChild::StringMap,
    },
    WireField {
        tag: "currentPayloadHashes",
        go_name: "CurrentPayloadHashes",
        child: WireChild::StringMap,
    },
    WireField {
        tag: "findings",
        go_name: "Findings",
        child: WireChild::ObjectArray(WireContext::Finding),
    },
];

const FINDING_WIRE_FIELDS: &[WireField] = &[
    WireField {
        tag: "severity",
        go_name: "Severity",
        child: WireChild::String,
    },
    WireField {
        tag: "code",
        go_name: "Code",
        child: WireChild::String,
    },
    WireField {
        tag: "path",
        go_name: "Path",
        child: WireChild::String,
    },
    WireField {
        tag: "message",
        go_name: "Message",
        child: WireChild::String,
    },
];

const GOVERNANCE_WIRE_FIELDS: &[WireField] = &[
    WireField {
        tag: "schema_version",
        go_name: "SchemaVersion",
        child: WireChild::Integer,
    },
    WireField {
        tag: "store",
        go_name: "Store",
        child: WireChild::String,
    },
    WireField {
        tag: "manifest_schema_version",
        go_name: "ManifestSchemaVersion",
        child: WireChild::Integer,
    },
    WireField {
        tag: "manifest_id",
        go_name: "ManifestID",
        child: WireChild::String,
    },
    WireField {
        tag: "include_mode",
        go_name: "IncludeMode",
        child: WireChild::String,
    },
    WireField {
        tag: "registry_schema_version",
        go_name: "RegistrySchemaVersion",
        child: WireChild::Integer,
    },
    WireField {
        tag: "evaluation_schema_version",
        go_name: "EvaluationSchemaVersion",
        child: WireChild::Integer,
    },
    WireField {
        tag: "evaluation_purpose",
        go_name: "EvaluationPurpose",
        child: WireChild::String,
    },
    WireField {
        tag: "evaluation_ref",
        go_name: "EvaluationRef",
        child: WireChild::String,
    },
    WireField {
        tag: "evaluation_sha256",
        go_name: "EvaluationSHA256",
        child: WireChild::String,
    },
    WireField {
        tag: "selected_files",
        go_name: "SelectedFiles",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "excluded_files",
        go_name: "ExcludedFiles",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "scope_excluded_files",
        go_name: "ScopeExcludedFiles",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "patches",
        go_name: "Patches",
        child: WireChild::ObjectArray(WireContext::GovernancePatch),
    },
    WireField {
        tag: "deliverable",
        go_name: "Deliverable",
        child: WireChild::Bool,
    },
    WireField {
        tag: "artifact_root_hash_algorithm",
        go_name: "ArtifactRootHashAlgorithm",
        child: WireChild::String,
    },
    WireField {
        tag: "blocking_findings",
        go_name: "BlockingFindings",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "control_file_leaks",
        go_name: "ControlFileLeaks",
        child: WireChild::StringArray,
    },
    WireField {
        tag: "artifact_root_sha256",
        go_name: "ArtifactRootSHA256",
        child: WireChild::OptionalString,
    },
];

const GOVERNANCE_PATCH_WIRE_FIELDS: &[WireField] = &[
    WireField {
        tag: "patch_id",
        go_name: "PatchID",
        child: WireChild::String,
    },
    WireField {
        tag: "declared_state",
        go_name: "DeclaredState",
        child: WireChild::String,
    },
    WireField {
        tag: "effective_state",
        go_name: "EffectiveState",
        child: WireChild::OptionalString,
    },
    WireField {
        tag: "applicable",
        go_name: "Applicable",
        child: WireChild::Bool,
    },
    WireField {
        tag: "selected",
        go_name: "Selected",
        child: WireChild::Bool,
    },
    WireField {
        tag: "materialized",
        go_name: "Materialized",
        child: WireChild::Bool,
    },
    WireField {
        tag: "reviewed_vendor_hashes",
        go_name: "ReviewedVendorHashes",
        child: WireChild::StringMap,
    },
    WireField {
        tag: "current_vendor_hashes",
        go_name: "CurrentVendorHashes",
        child: WireChild::StringMap,
    },
    WireField {
        tag: "reviewed_payload_hashes",
        go_name: "ReviewedPayloadHashes",
        child: WireChild::StringMap,
    },
    WireField {
        tag: "current_payload_hashes",
        go_name: "CurrentPayloadHashes",
        child: WireChild::StringMap,
    },
];

fn validate_report_with_runtime(
    root: &Path,
    runtime: &Run,
    report: &DeployArtifactReport,
) -> Result<(), DeployError> {
    let evaluation = read_evaluation(root, runtime, &report.store, &report.overlay_governance)?;
    validate_report_with_evaluation(root, report, evaluation)
}

/// Revalidates the deploy report against its referenced evaluation and current
/// materialized artifact without treating a cached runtime object as authority.
pub fn validate_report(root: &Path, report: &DeployArtifactReport) -> Result<(), DeployError> {
    let evaluation =
        read_evaluation_without_runtime(root, &report.store, &report.overlay_governance)?;
    validate_report_with_evaluation(root, report, evaluation)
}

fn validate_report_with_evaluation(
    root: &Path,
    report: &DeployArtifactReport,
    evaluation: (EvaluationEvidence, Vec<u8>),
) -> Result<(), DeployError> {
    if report.store.is_empty() || report.output_root.is_empty() {
        return Err(DeployError::new(
            "deploy report store or output root is invalid",
        ));
    }
    if report.remote_write || !report.artifact_published || !report.overlays_enabled {
        return Err(DeployError::new(
            "deploy artifact report safety state is invalid",
        ));
    }
    let governance = &report.overlay_governance;
    if governance.schema_version != 1 || governance.store != report.store {
        return Err(DeployError::new(
            "deploy report governance identity does not match report",
        ));
    }
    let (evaluation, evaluation_bytes) = evaluation;
    if evaluation != report.overlay_evaluation {
        return Err(DeployError::new(
            "embedded overlay evaluation does not equal referenced authority",
        ));
    }
    let canonical = evaluation_to_compact_json(&evaluation).map_err(display_error)?;
    if canonical.as_bytes() != evaluation_bytes {
        return Err(DeployError::new(
            "evaluation ref is not canonical materializer JSON",
        ));
    }
    if report.overlays_manifest_id.as_deref() != Some(evaluation.manifest_id.as_str())
        || report.overlays_mode.as_deref() != Some(evaluation.include_mode.as_str())
        || report.overlay_file_count != go_int(evaluation.selected_files.len())
        || report.overlay_files != evaluation.selected_files
    {
        return Err(DeployError::new(
            "deploy report overlay projection does not match referenced evaluation",
        ));
    }
    let artifact_root = if Path::new(&report.output_root).is_absolute() {
        PathBuf::from(&report.output_root)
    } else {
        root.join(&report.output_root)
    };
    let tree = freeze_tree(&artifact_root, TreeKind::Source).map_err(display_error)?;
    let actual_root = tree
        .root_sha256
        .ok_or_else(|| DeployError::new("deploy artifact root identity is unavailable"))?;
    if evaluation.materialized_root_sha256.as_deref() != Some(actual_root.as_str()) {
        return Err(DeployError::new(
            "actual deploy artifact root does not match persisted evaluation",
        ));
    }
    let expected = governance_from_evaluation(
        &evaluation,
        governance.evaluation_ref.clone(),
        governance.evaluation_sha256.clone(),
    );
    if &expected != governance
        || report.artifact_root_algorithm != governance.artifact_root_hash_algorithm
        || report.artifact_root_sha256 != actual_root
        || report.control_file_leaks != governance.control_file_leaks
    {
        return Err(DeployError::new(
            "deploy report artifact projection does not match governance",
        ));
    }
    Ok(())
}

fn read_evaluation_without_runtime(
    root: &Path,
    store: &str,
    governance: &DeployOverlayGovernance,
) -> Result<(EvaluationEvidence, Vec<u8>), DeployError> {
    let segments = governance.evaluation_ref.split('/').collect::<Vec<_>>();
    if segments.len() != 6
        || segments[0] != ".runtime"
        || segments[1] != CAPABILITY
        || segments[2] != store
        || !safe_ascii_segment(segments[3])
        || segments[4] != "evaluations"
        || !segments[5].ends_with(".json")
    {
        return Err(DeployError::new("invalid production evaluation ref"));
    }
    let sha = segments[5].trim_end_matches(".json");
    if sha != governance.evaluation_sha256 || !full_sha256(sha) {
        return Err(DeployError::new(
            "evaluation ref/store/hash path parity failed",
        ));
    }
    let target = root.join(&governance.evaluation_ref);
    reject_symlinks_below(root, &target)?;
    let body = weak_read_with(&RealEvidenceFilesystem, &target, EVALUATION_LIMIT)?;
    if hex_digest(&body) != governance.evaluation_sha256 {
        return Err(DeployError::new("evaluation ref actual SHA-256 mismatch"));
    }
    let evaluation = serde_json::from_slice::<EvaluationEvidence>(&body)
        .map_err(|_| DeployError::new("parse evaluation ref"))?;
    validate_deliverable_evaluation_identity(&evaluation)?;
    Ok((evaluation, body))
}

fn read_evaluation(
    root: &Path,
    runtime: &Run,
    store: &str,
    governance: &DeployOverlayGovernance,
) -> Result<(EvaluationEvidence, Vec<u8>), DeployError> {
    let segments = governance.evaluation_ref.split('/').collect::<Vec<_>>();
    if segments.len() != 6
        || segments[0] != ".runtime"
        || segments[1] != CAPABILITY
        || segments[2] != store
        || segments[3] != runtime.run_id()
        || segments[4] != "evaluations"
        || !segments[5].ends_with(".json")
    {
        return Err(DeployError::new("invalid production evaluation ref"));
    }
    let sha = segments[5].trim_end_matches(".json");
    if sha != governance.evaluation_sha256 || !full_sha256(sha) {
        return Err(DeployError::new(
            "evaluation ref/store/hash path parity failed",
        ));
    }
    let relative = format!("evaluations/{sha}.json");
    let artifact = require_runtime_artifact(runtime, &relative, "evaluation")?;
    let target = root.join(&governance.evaluation_ref);
    reject_symlinks_below(root, &target)?;
    let body = weak_read_with(&RealEvidenceFilesystem, &target, EVALUATION_LIMIT)?;
    if hex_digest(&body) != artifact.sha256()
        || i64::try_from(body.len()).ok() != Some(artifact.size_bytes())
        || artifact.sha256() != governance.evaluation_sha256
    {
        return Err(DeployError::new("evaluation ref actual SHA-256 mismatch"));
    }
    let evaluation = serde_json::from_slice::<EvaluationEvidence>(&body)
        .map_err(|_| DeployError::new("parse evaluation ref"))?;
    validate_deliverable_evaluation_identity(&evaluation)?;
    Ok((evaluation, body))
}

fn validate_deliverable_evaluation_identity(
    evaluation: &EvaluationEvidence,
) -> Result<(), DeployError> {
    validate_evaluation_semantics(evaluation)?;
    if evaluation.purpose != "deploy" || evaluation.review_intent.is_some() {
        return Err(DeployError::new(
            "deploy governance requires purpose=deploy without review intent",
        ));
    }
    if !evaluation.deliverable
        || evaluation.materialized_root_hash_algorithm != HASH_ALGORITHM
        || evaluation.materialized_root_sha256.is_none()
    {
        return Err(DeployError::new(
            "deploy governance requires a deliverable materialized evaluation",
        ));
    }
    if evaluation.findings.iter().any(error_finding)
        || evaluation
            .patches
            .iter()
            .flat_map(|patch| patch.findings.iter())
            .any(error_finding)
    {
        return Err(DeployError::new(
            "deploy evaluation contains a blocking finding",
        ));
    }
    for patch in &evaluation.patches {
        if patch.effective_state.as_deref() == Some("invalid") {
            return Err(DeployError::new(
                "deploy evaluation contains an invalid patch",
            ));
        }
        if patch.declared_state == "active"
            && patch.applicable
            && patch.effective_state.as_deref() != Some("ready")
        {
            return Err(DeployError::new(
                "deploy evaluation contains a non-ready applicable patch",
            ));
        }
        if patch.declared_state == "active"
            && patch.applicable
            && patch.selected
            && !patch.materialized
        {
            return Err(DeployError::new(
                "deploy evaluation selected an applicable patch that was not materialized",
            ));
        }
    }
    Ok(())
}

fn validate_evaluation_semantics(evaluation: &EvaluationEvidence) -> Result<(), DeployError> {
    if !matches!(evaluation.schema_version, 1 | 2) {
        return Err(DeployError::new(
            "overlay evaluation schema version is invalid",
        ));
    }
    if !safe_ascii_segment(&evaluation.store) {
        return Err(DeployError::new("overlay evaluation store is unsafe"));
    }
    if evaluation.manifest_schema_version != 2 || !lower_kebab(&evaluation.manifest_id) {
        return Err(DeployError::new(
            "overlay evaluation manifest identity is invalid",
        ));
    }
    if !matches!(evaluation.include_mode.as_str(), "all" | "selected") {
        return Err(DeployError::new(
            "overlay evaluation include mode is invalid",
        ));
    }
    if evaluation.registry_schema_version != evaluation.schema_version {
        return Err(DeployError::new(
            "overlay evaluation registry schema does not match evaluation schema",
        ));
    }
    let identity = &evaluation.theme_identity;
    if trim_space(&identity.name).is_empty()
        || trim_space(&identity.author).is_empty()
        || trim_space(&identity.version).is_empty()
        || identity.source_path != "src/config/settings_schema.json"
        || !full_sha256(&identity.source_sha256)
    {
        return Err(DeployError::new(
            "overlay evaluation theme identity is invalid",
        ));
    }
    if evaluation.materialized_root_hash_algorithm != HASH_ALGORITHM
        || evaluation
            .materialized_root_sha256
            .as_deref()
            .is_some_and(|sha| !full_sha256(sha))
    {
        return Err(DeployError::new(
            "overlay evaluation materialized root identity is invalid",
        ));
    }

    validate_canonical_path_set("selected files", &evaluation.selected_files)?;
    validate_canonical_path_set("excluded files", &evaluation.excluded_files)?;
    validate_canonical_path_set("scope-excluded files", &evaluation.scope_excluded_files)?;
    let mut selection_kind = BTreeMap::<&str, &'static str>::new();
    for (kind, paths) in [
        ("selected files", &evaluation.selected_files),
        ("excluded files", &evaluation.excluded_files),
        ("scope-excluded files", &evaluation.scope_excluded_files),
    ] {
        for path in paths {
            if selection_kind.insert(path, kind).is_some() {
                return Err(DeployError::new(
                    "overlay evaluation path appears in multiple selection sets",
                ));
            }
        }
    }
    validate_findings(&evaluation.findings)?;

    let mut patch_ids = BTreeSet::new();
    let mut payload_owners = BTreeMap::<&str, &str>::new();
    let mut prior_patch = None::<&str>;
    for patch in &evaluation.patches {
        if !lower_kebab(&patch.patch_id) || !patch_ids.insert(patch.patch_id.as_str()) {
            return Err(DeployError::new(
                "overlay evaluation patch identity is invalid or duplicated",
            ));
        }
        if prior_patch.is_some_and(|prior| prior >= patch.patch_id.as_str()) {
            return Err(DeployError::new(
                "overlay evaluation patches are not sorted and unique",
            ));
        }
        prior_patch = Some(&patch.patch_id);
        validate_patch_semantics(patch)?;
        match evaluation.schema_version {
            2 if !matches!(
                patch.placement.as_deref(),
                Some("overlay-replacement" | "direct-src")
            ) =>
            {
                return Err(DeployError::new(
                    "overlay evaluation patch placement is invalid",
                ));
            }
            1 if patch
                .placement
                .as_deref()
                .is_some_and(|value| !value.is_empty()) =>
            {
                return Err(DeployError::new(
                    "overlay evaluation v1 patch cannot declare placement",
                ));
            }
            _ => {}
        }
        if evaluation.schema_version == 2 && patch.placement.as_deref() == Some("direct-src") {
            continue;
        }
        for path in patch.reviewed_payload_hashes.keys() {
            if payload_owners
                .insert(path.as_str(), patch.patch_id.as_str())
                .is_some()
            {
                return Err(DeployError::new(
                    "overlay evaluation payload has duplicate patch owners",
                ));
            }
        }
    }

    for patch in &evaluation.patches {
        if patch.declared_state != "active" {
            continue;
        }
        if evaluation.schema_version == 2 && patch.placement.as_deref() == Some("direct-src") {
            if patch.selected || patch.materialized {
                return Err(DeployError::new(
                    "direct-source patch cannot be selected or materialized by overlays",
                ));
            }
            continue;
        }
        let mut selected_count = 0usize;
        let mut first_kind = None::<&str>;
        for path in patch.reviewed_payload_hashes.keys() {
            let kind = selection_kind.get(path.as_str()).ok_or_else(|| {
                DeployError::new("active patch payload is absent from manifest selection")
            })?;
            if first_kind.is_some_and(|prior| prior != *kind) {
                return Err(DeployError::new(
                    "overlay evaluation patch has partial or mixed selection",
                ));
            }
            first_kind = Some(kind);
            if *kind == "selected files" {
                selected_count += 1;
            }
        }
        if patch.selected != (selected_count == patch.reviewed_payload_hashes.len()) {
            return Err(DeployError::new(
                "overlay evaluation patch selected state does not match payload paths",
            ));
        }
        if evaluation.deliverable && evaluation.purpose == "deploy" {
            let should_materialize = patch.applicable
                && patch.selected
                && patch.effective_state.as_deref() == Some("ready");
            if patch.materialized != should_materialize {
                return Err(DeployError::new(
                    "overlay evaluation patch materialized state does not match deploy selection",
                ));
            }
        }
    }

    if evaluation.schema_version == 1
        && selection_kind
            .keys()
            .any(|path| !payload_owners.contains_key(path))
    {
        return Err(DeployError::new(
            "overlay evaluation v1 manifest path has no patch owner",
        ));
    }
    if let Some(intent) = evaluation.review_intent.as_deref()
        && (trim_space(intent).is_empty()
            || !matches!(evaluation.purpose.as_str(), "check" | "build" | "dev")
            || evaluation.deliverable)
    {
        return Err(DeployError::new(
            "overlay evaluation review intent combination is invalid",
        ));
    }
    if evaluation.deliverable
        && (evaluation.review_intent.is_some()
            || evaluation.materialized_root_sha256.is_none()
            || evaluation.findings.iter().any(error_finding))
    {
        return Err(DeployError::new(
            "deliverable overlay evaluation has invalid top-level state",
        ));
    }
    Ok(())
}

fn validate_patch_semantics(patch: &PatchEvidence) -> Result<(), DeployError> {
    if !matches!(patch.declared_state.as_str(), "active" | "retired") {
        return Err(DeployError::new(
            "overlay evaluation patch declared state is invalid",
        ));
    }
    if patch
        .effective_state
        .as_deref()
        .is_some_and(|state| !matches!(state, "ready" | "review-required" | "invalid"))
    {
        return Err(DeployError::new(
            "overlay evaluation patch effective state is invalid",
        ));
    }
    for hashes in [
        &patch.reviewed_vendor_hashes,
        &patch.current_vendor_hashes,
        &patch.reviewed_payload_hashes,
        &patch.current_payload_hashes,
    ] {
        validate_hash_map(hashes)?;
    }
    if patch.reviewed_payload_hashes.is_empty() {
        return Err(DeployError::new(
            "overlay evaluation patch reviewed payload hashes are empty",
        ));
    }
    validate_findings(&patch.findings)?;
    let has_error = patch.findings.iter().any(error_finding);
    if patch.declared_state == "active" {
        match patch.effective_state.as_deref() {
            Some("ready") => {
                if !patch.findings.is_empty()
                    || patch.reviewed_vendor_hashes != patch.current_vendor_hashes
                    || patch.reviewed_payload_hashes != patch.current_payload_hashes
                {
                    return Err(DeployError::new(
                        "ready patch evidence and reviewed/current hashes do not match",
                    ));
                }
            }
            Some("review-required") => {
                if patch.findings.is_empty()
                    || has_error
                    || !same_hash_keys(
                        &patch.reviewed_payload_hashes,
                        &patch.current_payload_hashes,
                    )
                {
                    return Err(DeployError::new(
                        "review-required patch evidence is invalid",
                    ));
                }
            }
            Some("invalid") if !has_error => {
                return Err(DeployError::new("invalid patch requires an error finding"));
            }
            Some("invalid") => {}
            _ => {
                return Err(DeployError::new(
                    "active patch requires a recognized effective state",
                ));
            }
        }
        if patch.effective_state.as_deref() != Some("invalid")
            && patch.current_payload_hashes.is_empty()
        {
            return Err(DeployError::new(
                "ready or review-required patch needs current payload hashes",
            ));
        }
    } else {
        if patch.applicable || patch.materialized {
            return Err(DeployError::new(
                "retired patch cannot be applicable or materialized",
            ));
        }
        match patch.effective_state.as_deref() {
            None if !patch.selected
                && patch.current_payload_hashes.is_empty()
                && patch.findings.is_empty() => {}
            Some("invalid") if has_error => {}
            _ => {
                return Err(DeployError::new(
                    "retired patch contains invalid current state",
                ));
            }
        }
    }
    if patch.effective_state.as_deref() == Some("invalid") && patch.materialized {
        return Err(DeployError::new("invalid patch cannot be materialized"));
    }
    if (!patch.applicable || !patch.selected) && patch.materialized {
        return Err(DeployError::new(
            "non-applicable or unselected patch cannot be materialized",
        ));
    }
    if patch.materialized
        && (patch.declared_state != "active"
            || !matches!(
                patch.effective_state.as_deref(),
                Some("ready" | "review-required")
            ))
    {
        return Err(DeployError::new(
            "overlay evaluation patch materialized state is invalid",
        ));
    }
    Ok(())
}

fn validate_canonical_path_set(label: &str, paths: &[String]) -> Result<(), DeployError> {
    let mut previous = None::<&str>;
    for path in paths {
        if !is_canonical_overlay_payload_path(path)
            || previous.is_some_and(|prior| prior >= path.as_str())
        {
            return Err(DeployError::new(format!(
                "overlay evaluation {label} must contain sorted unique canonical Shopify paths"
            )));
        }
        previous = Some(path);
    }
    Ok(())
}

fn validate_hash_map(hashes: &BTreeMap<String, String>) -> Result<(), DeployError> {
    if hashes
        .iter()
        .any(|(path, sha)| !is_canonical_overlay_payload_path(path) || !full_sha256(sha))
    {
        return Err(DeployError::new(
            "overlay evaluation hash map contains an invalid path or SHA-256",
        ));
    }
    Ok(())
}

fn validate_findings(findings: &[Finding]) -> Result<(), DeployError> {
    if findings.iter().any(|finding| {
        !matches!(finding.severity.as_str(), "warning" | "error")
            || trim_space(&finding.code).is_empty()
            || trim_space(&finding.message).is_empty()
    }) {
        return Err(DeployError::new("overlay evaluation finding is invalid"));
    }
    Ok(())
}

fn same_hash_keys(left: &BTreeMap<String, String>, right: &BTreeMap<String, String>) -> bool {
    left.len() == right.len() && left.keys().eq(right.keys())
}

fn lower_kebab(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn safe_ascii_segment(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && trim_space(value) == value
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn require_runtime_artifact<'a>(
    runtime: &'a Run,
    path: &str,
    role: &str,
) -> Result<&'a super::runtime::ArtifactRecord, DeployError> {
    let artifact = runtime
        .artifacts()
        .iter()
        .find(|artifact| artifact.path() == path)
        .ok_or_else(|| DeployError::new("deploy runtime artifact is not registered"))?;
    if artifact.role() != role
        || artifact.evidence_eligibility() != "feature-evidence"
        || artifact.sensitivity() != "passed"
        || artifact.content_type() != "application/json"
    {
        return Err(DeployError::new(
            "deploy runtime artifact metadata is invalid",
        ));
    }
    Ok(artifact)
}

fn strong_read_registered(
    target: &Path,
    artifact: &super::runtime::ArtifactRecord,
    limit: u64,
) -> Result<Vec<u8>, DeployError> {
    #[cfg(unix)]
    {
        strong_read_registered_with(
            &RealEvidenceFilesystem,
            target,
            limit,
            artifact.sha256(),
            artifact.size_bytes(),
        )
    }
    #[cfg(not(unix))]
    {
        let _ = (target, artifact, limit);
        Err(DeployError::new(
            "strong deploy evidence reader is supported only on Unix",
        ))
    }
}

fn strong_read_registered_with<FileSystem>(
    filesystem: &FileSystem,
    target: &Path,
    limit: u64,
    expected_sha256: &str,
    expected_size: i64,
) -> Result<Vec<u8>, DeployError>
where
    FileSystem: EvidenceFilesystem,
{
    let before = filesystem
        .lstat_identity(target)
        .map_err(|_| DeployError::new("inspect deploy evidence"))?;
    if before.symlink || !before.regular {
        return Err(DeployError::new("deploy evidence must be a regular file"));
    }
    let mut file = filesystem
        .open_reader(target)
        .map_err(|_| DeployError::new("open deploy evidence"))?;
    let opened = file
        .metadata_identity()
        .map_err(|_| DeployError::new("inspect opened deploy evidence"))?;
    if !before.same_file_and_metadata(&opened) {
        return Err(DeployError::new("deploy evidence changed during open"));
    }
    let mut body = Vec::new();
    file.by_ref()
        .take(limit + 1)
        .read_to_end(&mut body)
        .map_err(|_| DeployError::new("read deploy evidence"))?;
    if u64::try_from(body.len()).unwrap_or(u64::MAX) > limit {
        return Err(DeployError::new("deploy report size is invalid"));
    }
    if hex_digest(&body) != expected_sha256 || i64::try_from(body.len()).ok() != Some(expected_size)
    {
        return Err(DeployError::new(
            "deploy report bytes do not match runtime manifest",
        ));
    }
    let after = filesystem
        .lstat_identity(target)
        .map_err(|_| DeployError::new("reinspect deploy evidence"))?;
    let opened_after = file
        .metadata_identity()
        .map_err(|_| DeployError::new("reinspect opened deploy evidence"))?;
    if !opened.same_file_and_metadata(&after) || !opened.same_file_and_metadata(&opened_after) {
        return Err(DeployError::new("deploy evidence changed during read"));
    }
    Ok(body)
}

fn weak_read_with<FileSystem>(
    filesystem: &FileSystem,
    target: &Path,
    limit: u64,
) -> Result<Vec<u8>, DeployError>
where
    FileSystem: EvidenceFilesystem,
{
    let identity = filesystem
        .lstat_identity(target)
        .map_err(|_| DeployError::new("deploy evaluation must be a regular file"))?;
    if identity.symlink || !identity.regular {
        return Err(DeployError::new("deploy evaluation must be a regular file"));
    }
    let mut file = filesystem
        .open_reader(target)
        .map_err(|_| DeployError::new("open runtime artifact"))?;
    let mut body = Vec::new();
    file.by_ref()
        .take(limit + 1)
        .read_to_end(&mut body)
        .map_err(|_| DeployError::new("read runtime artifact"))?;
    if u64::try_from(body.len()).unwrap_or(u64::MAX) > limit {
        return Err(DeployError::new("runtime artifact size is invalid"));
    }
    Ok(body)
}

fn normal_segments(path: &Path) -> Result<Vec<&str>, DeployError> {
    path.components()
        .map(|component| match component {
            Component::Normal(value) => value
                .to_str()
                .ok_or_else(|| DeployError::new("runtime evidence path is not UTF-8")),
            Component::CurDir => Ok("."),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                Err(DeployError::new("runtime evidence path is invalid"))
            }
        })
        .collect()
}

fn reject_symlinks_below(root: &Path, target: &Path) -> Result<(), DeployError> {
    let relative = target
        .strip_prefix(root)
        .map_err(|_| DeployError::new("runtime evidence path escapes the project root"))?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err(DeployError::new("runtime evidence path is invalid"));
        };
        current.push(segment);
        let metadata = fs::symlink_metadata(&current)
            .map_err(|_| DeployError::new("inspect runtime evidence path"))?;
        if metadata.file_type().is_symlink() {
            return Err(DeployError::new("runtime evidence path contains a symlink"));
        }
    }
    Ok(())
}

fn full_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn create_artifact_with_materializer<Materializer>(
    root: &Path,
    store: &str,
    out: &Path,
    runtime: &mut Run,
    materialize_theme: Materializer,
) -> (DeployArtifactReport, Option<DeployError>)
where
    Materializer:
        FnOnce(&CompositionPlan, &Path) -> Result<MaterializationOutcome, MaterializationError>,
{
    let plan = match inspect_composition_for_purpose(root, store, CompositionPurpose::Deploy) {
        Ok(plan) => plan,
        Err(error) => return (empty_report(), Some(display_error(error))),
    };
    let artifact_root = if out.is_absolute() {
        out.to_path_buf()
    } else {
        plan.repository().project_root.join(out)
    };
    let (outcome, cleanup_warning, operation_error) = match materialize_theme(&plan, &artifact_root)
    {
        Ok(outcome) => (outcome, None, None),
        Err(error) => {
            let context = error.to_string();
            match error {
                MaterializationError::PublishedCleanup { outcome, .. } => (
                    *outcome,
                    Some(context.clone()),
                    Some(DeployError::new(context)),
                ),
                MaterializationError::Failed { .. }
                | MaterializationError::RollbackFailed { .. } => {
                    return (empty_report(), Some(DeployError::new(context)));
                }
            }
        }
    };
    let evaluation = plan.expected_evaluation().clone();
    let evidence = plan.evidence();
    let mut report = DeployArtifactReport {
        store: store.to_owned(),
        shopify_store: evidence.shopify_store.clone(),
        store_status: Some(evidence.store_status.as_str().to_owned()),
        source_root: evidence.source_root.clone(),
        store_root: evidence.store_root.clone(),
        output_root: path_string(out),
        overlay_jsons: go_int(evidence.overlay_jsons),
        registry_stores: go_int(evidence.registry_stores),
        allowed_root_dirs: evidence.allowed_root_dirs.clone(),
        theme_root_dirs: Vec::new(),
        overlays_enabled: true,
        overlays_root: Some(path_string(
            &plan.repository().project_root.join("overlays"),
        )),
        overlays_manifest_id: Some(evaluation.manifest_id.clone()),
        overlays_mode: Some(evaluation.include_mode.clone()),
        overlay_file_count: go_int(evaluation.selected_files.len()),
        overlay_files: evaluation.selected_files.clone(),
        overlay_evaluation: evaluation.clone(),
        overlay_governance: empty_governance(),
        artifact_root_algorithm: outcome.hash_algorithm().to_owned(),
        artifact_root_sha256: outcome.root_sha256().to_owned(),
        control_file_leaks: Vec::new(),
        artifact_published: outcome.committed(),
        cleanup_warning,
        remote_write: false,
        runtime_root: Some(runtime.relative_path().to_owned()),
        report_path: Some(format!("{}/reports/{REPORT_NAME}", runtime.relative_path())),
    };
    report.theme_root_dirs = match theme_root_dirs(&artifact_root) {
        Ok(directories) => directories,
        Err(error) => {
            return (
                report,
                Some(join_optional(operation_error, display_error(error))),
            );
        }
    };

    match produce_governance(runtime, &artifact_root, &evaluation, &outcome) {
        Ok(governance) => {
            report.artifact_root_algorithm = governance.artifact_root_hash_algorithm.clone();
            report.artifact_root_sha256 =
                governance.artifact_root_sha256.clone().unwrap_or_default();
            report.control_file_leaks = governance.control_file_leaks.clone();
            report.overlay_governance = governance;
            (report, operation_error)
        }
        Err(error) => (report, Some(join_optional(operation_error, error))),
    }
}

fn produce_governance(
    runtime: &mut Run,
    artifact_root: &Path,
    evaluation: &EvaluationEvidence,
    outcome: &MaterializationOutcome,
) -> Result<DeployOverlayGovernance, DeployError> {
    validate_deliverable_evaluation(evaluation, outcome)?;
    let canonical = evaluation_to_compact_json(evaluation).map_err(display_error)?;
    let evaluation_sha = hex_digest(canonical.as_bytes());
    if runtime.capability() != CAPABILITY || runtime.store_id() != evaluation.store {
        return Err(DeployError::new(
            "deploy evaluation runtime identity mismatch",
        ));
    }
    let relative = format!("evaluations/{evaluation_sha}.json");
    let artifact = runtime
        .write_artifact(
            &relative,
            ArtifactOptions {
                role: ArtifactRole::Evaluation,
                evidence_eligibility: EvidenceEligibility::FeatureEvidence,
                sensitivity: Sensitivity::Passed,
                content_type: ContentType::ApplicationJson,
            },
            canonical.as_bytes(),
        )
        .map_err(display_error)?;
    if artifact.sha256() != evaluation_sha
        || artifact.size_bytes() != i64::try_from(canonical.len()).unwrap_or(-1)
    {
        return Err(DeployError::new("runtime evaluation identity mismatch"));
    }
    let persisted = fs::read(runtime.path().join(&relative))
        .map_err(|_| DeployError::new("read persisted deploy evaluation"))?;
    if persisted != canonical.as_bytes() || hex_digest(&persisted) != evaluation_sha {
        return Err(DeployError::new(
            "persisted evaluation does not equal the materialization result",
        ));
    }

    let artifact_tree = freeze_tree(artifact_root, TreeKind::Source).map_err(display_error)?;
    let actual_root = artifact_tree
        .root_sha256
        .ok_or_else(|| DeployError::new("deploy artifact root identity is unavailable"))?;
    if actual_root != outcome.root_sha256()
        || evaluation.materialized_root_sha256.as_deref() != Some(actual_root.as_str())
    {
        return Err(DeployError::new(
            "actual deploy artifact root does not match persisted evaluation",
        ));
    }
    let evaluation_ref = format!("{}/{}", runtime.relative_path(), relative);
    Ok(governance_from_evaluation(
        evaluation,
        evaluation_ref,
        evaluation_sha,
    ))
}

fn validate_deliverable_evaluation(
    evaluation: &EvaluationEvidence,
    outcome: &MaterializationOutcome,
) -> Result<(), DeployError> {
    validate_deliverable_evaluation_identity(evaluation)?;
    if !outcome.deliverable()
        || evaluation.materialized_root_sha256.as_deref() != Some(outcome.root_sha256())
    {
        return Err(DeployError::new(
            "deploy governance requires a deliverable materialized evaluation",
        ));
    }
    Ok(())
}

fn governance_from_evaluation(
    evaluation: &EvaluationEvidence,
    evaluation_ref: String,
    evaluation_sha256: String,
) -> DeployOverlayGovernance {
    let mut patches = evaluation
        .patches
        .iter()
        .map(governance_patch)
        .collect::<Vec<_>>();
    patches.sort_by(|left, right| left.patch_id.cmp(&right.patch_id));
    let mut blocking = BTreeSet::new();
    for finding in evaluation.findings.iter().chain(
        evaluation
            .patches
            .iter()
            .flat_map(|patch| patch.findings.iter()),
    ) {
        if error_finding(finding) {
            blocking.insert(finding.code.clone());
        }
    }
    DeployOverlayGovernance {
        schema_version: 1,
        store: evaluation.store.clone(),
        manifest_schema_version: evaluation.manifest_schema_version,
        manifest_id: evaluation.manifest_id.clone(),
        include_mode: evaluation.include_mode.clone(),
        registry_schema_version: evaluation.registry_schema_version,
        evaluation_schema_version: evaluation.schema_version,
        evaluation_purpose: evaluation.purpose.clone(),
        evaluation_ref,
        evaluation_sha256,
        selected_files: evaluation.selected_files.clone(),
        excluded_files: evaluation.excluded_files.clone(),
        scope_excluded_files: evaluation.scope_excluded_files.clone(),
        patches,
        deliverable: evaluation.deliverable,
        artifact_root_hash_algorithm: evaluation.materialized_root_hash_algorithm.clone(),
        blocking_findings: blocking.into_iter().collect(),
        control_file_leaks: Vec::new(),
        artifact_root_sha256: evaluation.materialized_root_sha256.clone(),
    }
}

fn governance_patch(patch: &PatchEvidence) -> GovernancePatch {
    GovernancePatch {
        patch_id: patch.patch_id.clone(),
        declared_state: patch.declared_state.clone(),
        effective_state: patch.effective_state.clone(),
        applicable: patch.applicable,
        selected: patch.selected,
        materialized: patch.materialized,
        reviewed_vendor_hashes: patch.reviewed_vendor_hashes.clone(),
        current_vendor_hashes: patch.current_vendor_hashes.clone(),
        reviewed_payload_hashes: patch.reviewed_payload_hashes.clone(),
        current_payload_hashes: patch.current_payload_hashes.clone(),
    }
}

fn validate_source_stable(root: &Path, runtime: &Run) -> Option<DeployError> {
    if runtime.source_worktree_dirty() || runtime.source_detached() {
        return None;
    }
    let current = match inspect_source(root) {
        Ok(current) => current,
        Err(error) => {
            return Some(DeployError::with_exit_code(
                format!("reinspect source after deploy-plan build: {error}"),
                error.exit_code(),
            ));
        }
    };
    if current.commit != runtime.source_commit() || current.worktree_dirty || current.detached {
        return Some(DeployError::new("source changed during deploy-plan build"));
    }
    None
}

fn theme_root_dirs(root: &Path) -> Result<Vec<ThemeRootName>, DeployError> {
    #[cfg(unix)]
    {
        let mut directories = Vec::<ThemeRootName>::new();
        for entry in fs::read_dir(root).map_err(display_error)? {
            let entry = entry.map_err(display_error)?;
            if entry.file_type().map_err(display_error)?.is_dir() {
                directories.push(ThemeRootName {
                    raw: entry.file_name().as_os_str().as_bytes().to_vec(),
                });
            }
        }
        directories.sort_by(|left, right| left.raw.cmp(&right.raw));
        Ok(directories)
    }
    #[cfg(not(unix))]
    {
        let mut directories = Vec::new();
        for entry in fs::read_dir(root).map_err(display_error)? {
            let entry = entry.map_err(display_error)?;
            if entry.file_type().map_err(display_error)?.is_dir() {
                directories.push(ThemeRootName {
                    raw: entry
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                        .into_bytes(),
                });
            }
        }
        directories.sort_by(|left, right| left.raw.cmp(&right.raw));
        Ok(directories)
    }
}

fn empty_report() -> DeployArtifactReport {
    DeployArtifactReport {
        store: String::new(),
        shopify_store: None,
        store_status: None,
        source_root: String::new(),
        store_root: String::new(),
        output_root: String::new(),
        overlay_jsons: 0,
        registry_stores: 0,
        allowed_root_dirs: Vec::new(),
        theme_root_dirs: Vec::new(),
        overlays_enabled: false,
        overlays_root: None,
        overlays_manifest_id: None,
        overlays_mode: None,
        overlay_file_count: 0,
        overlay_files: Vec::new(),
        overlay_evaluation: empty_evaluation(),
        overlay_governance: empty_governance(),
        artifact_root_algorithm: String::new(),
        artifact_root_sha256: String::new(),
        control_file_leaks: Vec::new(),
        artifact_published: false,
        cleanup_warning: None,
        remote_write: false,
        runtime_root: None,
        report_path: None,
    }
}

fn empty_evaluation() -> EvaluationEvidence {
    EvaluationEvidence {
        schema_version: 0,
        store: String::new(),
        purpose: String::new(),
        manifest_schema_version: 0,
        manifest_id: String::new(),
        include_mode: String::new(),
        registry_schema_version: 0,
        theme_identity: ThemeIdentity::default(),
        review_intent: None,
        selected_files: Vec::new(),
        excluded_files: Vec::new(),
        scope_excluded_files: Vec::new(),
        patches: Vec::new(),
        findings: Vec::new(),
        deliverable: false,
        materialized_root_hash_algorithm: String::new(),
        materialized_root_sha256: None,
    }
}

fn empty_governance() -> DeployOverlayGovernance {
    DeployOverlayGovernance {
        schema_version: 0,
        store: String::new(),
        manifest_schema_version: 0,
        manifest_id: String::new(),
        include_mode: String::new(),
        registry_schema_version: 0,
        evaluation_schema_version: 0,
        evaluation_purpose: String::new(),
        evaluation_ref: String::new(),
        evaluation_sha256: String::new(),
        selected_files: Vec::new(),
        excluded_files: Vec::new(),
        scope_excluded_files: Vec::new(),
        patches: Vec::new(),
        deliverable: false,
        artifact_root_hash_algorithm: String::new(),
        blocking_findings: Vec::new(),
        control_file_leaks: Vec::new(),
        artifact_root_sha256: None,
    }
}

fn error_finding(finding: &Finding) -> bool {
    finding.severity == "error"
}

fn hex_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut output, "{byte:02x}").expect("write SHA-256 hex");
    }
    output
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn go_int(value: usize) -> i64 {
    i64::try_from(value).expect("Rust collection length fits the source platform int")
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::{self, Cursor};
    use std::process::Command;
    use std::rc::Rc;

    struct ScriptedFilesystem {
        events: Rc<RefCell<Vec<&'static str>>>,
        lstats: RefCell<VecDeque<io::Result<FileIdentity>>>,
        reader: RefCell<Option<ScriptedReader>>,
    }

    struct ScriptedReader {
        events: Rc<RefCell<Vec<&'static str>>>,
        body: Cursor<Vec<u8>>,
        stats: RefCell<VecDeque<io::Result<FileIdentity>>>,
        read_recorded: bool,
    }

    impl Read for ScriptedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if !self.read_recorded {
                self.events.borrow_mut().push("read");
                self.read_recorded = true;
            }
            self.body.read(buffer)
        }
    }

    impl EvidenceReader for ScriptedReader {
        fn metadata_identity(&self) -> io::Result<FileIdentity> {
            self.events.borrow_mut().push("stat");
            self.stats
                .borrow_mut()
                .pop_front()
                .expect("scripted reader stat")
        }
    }

    impl EvidenceFilesystem for ScriptedFilesystem {
        type Reader = ScriptedReader;

        fn lstat_identity(&self, _target: &Path) -> io::Result<FileIdentity> {
            self.events.borrow_mut().push("lstat");
            self.lstats
                .borrow_mut()
                .pop_front()
                .expect("scripted lstat")
        }

        fn open_reader(&self, _target: &Path) -> io::Result<Self::Reader> {
            self.events.borrow_mut().push("open");
            self.reader
                .borrow_mut()
                .take()
                .ok_or_else(|| io::Error::other("scripted reader already opened"))
        }
    }

    fn scripted_filesystem(
        body: &[u8],
        lstats: Vec<FileIdentity>,
        stats: Vec<FileIdentity>,
    ) -> ScriptedFilesystem {
        let events = Rc::new(RefCell::new(Vec::new()));
        ScriptedFilesystem {
            events: Rc::clone(&events),
            lstats: RefCell::new(lstats.into_iter().map(Ok).collect()),
            reader: RefCell::new(Some(ScriptedReader {
                events,
                body: Cursor::new(body.to_vec()),
                stats: RefCell::new(stats.into_iter().map(Ok).collect()),
                read_recorded: false,
            })),
        }
    }

    fn file_identity(inode: u64, mode: u32, size: u64, mtime_nsec: i64) -> FileIdentity {
        FileIdentity {
            device: 7,
            inode,
            mode,
            size,
            mtime_seconds: 11,
            mtime_nanoseconds: mtime_nsec,
            regular: true,
            symlink: false,
        }
    }

    #[test]
    fn strong_reader_checks_registered_bytes_before_post_read_identity() {
        let body = b"synthetic report";
        let stable = file_identity(9, 0o100644, body.len() as u64, 13);
        let replaced = file_identity(10, 0o100600, body.len() as u64, 17);
        let filesystem = scripted_filesystem(
            body,
            vec![stable.clone(), replaced],
            vec![stable.clone(), stable],
        );

        let error = strong_read_registered_with(
            &filesystem,
            Path::new("report.json"),
            1024,
            &"0".repeat(64),
            body.len() as i64,
        )
        .expect_err("registered hash mismatch must win before post-read probes");

        assert!(
            error
                .to_string()
                .contains("bytes do not match runtime manifest")
        );
        assert_eq!(
            *filesystem.events.borrow(),
            ["lstat", "open", "stat", "read"]
        );
    }

    #[test]
    fn strong_reader_rejects_each_replacement_window_and_metadata_only_drift() {
        let body = b"synthetic report";
        let sha = hex_digest(body);
        let stable = file_identity(9, 0o100644, body.len() as u64, 13);
        let replaced = file_identity(10, 0o100644, body.len() as u64, 13);
        let mode_drift = file_identity(9, 0o100600, body.len() as u64, 13);

        let cases = [
            (
                "open replacement",
                vec![stable.clone()],
                vec![replaced.clone()],
                vec!["lstat", "open", "stat"],
            ),
            (
                "path replacement after read",
                vec![stable.clone(), replaced.clone()],
                vec![stable.clone(), stable.clone()],
                vec!["lstat", "open", "stat", "read", "lstat", "stat"],
            ),
            (
                "opened inode replacement after read",
                vec![stable.clone(), stable.clone()],
                vec![stable.clone(), replaced.clone()],
                vec!["lstat", "open", "stat", "read", "lstat", "stat"],
            ),
            (
                "mode-only drift",
                vec![stable.clone(), mode_drift],
                vec![stable.clone(), stable.clone()],
                vec!["lstat", "open", "stat", "read", "lstat", "stat"],
            ),
        ];

        for (name, lstats, stats, expected_events) in cases {
            let filesystem = scripted_filesystem(body, lstats, stats);
            let error = strong_read_registered_with(
                &filesystem,
                Path::new("report.json"),
                1024,
                &sha,
                body.len() as i64,
            )
            .expect_err(name);
            assert!(
                error.to_string().contains("changed during"),
                "{name}: {error}"
            );
            assert_eq!(*filesystem.events.borrow(), expected_events, "{name}");
        }
    }

    #[test]
    fn weak_evaluation_reader_stops_after_lstat_open_and_bounded_read() {
        let body = b"synthetic evaluation";
        let stable = file_identity(9, 0o100644, body.len() as u64, 13);
        let filesystem = scripted_filesystem(body, vec![stable], Vec::new());

        let actual = weak_read_with(&filesystem, Path::new("evaluation.json"), 1024)
            .expect("weak evaluation read");

        assert_eq!(actual, body);
        assert_eq!(*filesystem.events.borrow(), ["lstat", "open", "read"]);
    }

    #[test]
    fn strong_and_weak_readers_stop_at_their_bounded_read_limit() {
        let body = b"12345";
        let stable = file_identity(9, 0o100644, body.len() as u64, 13);
        let strong = scripted_filesystem(
            body,
            vec![stable.clone(), stable.clone()],
            vec![stable.clone(), stable.clone()],
        );
        let strong_error = strong_read_registered_with(
            &strong,
            Path::new("report.json"),
            4,
            &hex_digest(body),
            body.len() as i64,
        )
        .expect_err("strong reader must reject limit plus one");
        assert!(strong_error.to_string().contains("report size"));
        assert_eq!(*strong.events.borrow(), ["lstat", "open", "stat", "read"]);

        let weak = scripted_filesystem(body, vec![stable], Vec::new());
        let weak_error = weak_read_with(&weak, Path::new("evaluation.json"), 4)
            .expect_err("weak reader must reject limit plus one");
        assert!(weak_error.to_string().contains("artifact size"));
        assert_eq!(*weak.events.borrow(), ["lstat", "open", "read"]);
    }

    #[cfg(unix)]
    #[test]
    fn published_cleanup_keeps_artifact_and_evidence_but_finishes_failed() {
        let (_fixture, root) = initialized_deploy_fixture();

        let output = run_deploy_plan_arguments_with_materializer(
            vec![
                OsString::from("--root"),
                root.as_os_str().to_owned(),
                OsString::from("--store"),
                OsString::from("alpha-store"),
                OsString::from("--out"),
                OsString::from("dist/alpha-store"),
                OsString::from("--run-id"),
                OsString::from("cleanup-warning"),
                OsString::from("--json"),
            ],
            |plan, target| {
                let outcome = materialize(plan, target)?;
                Err(MaterializationError::PublishedCleanup {
                    outcome: Box::new(outcome),
                    context: "synthetic retained cleanup object".to_owned(),
                    guidance: "inspect the synthetic recovery path".to_owned(),
                    recovery_paths: vec![root.join("dist/.synthetic-retained")],
                })
            },
        )
        .expect("run cleanup-injected deploy plan");

        assert!(output.report.artifact_published);
        assert!(
            output
                .report
                .cleanup_warning
                .as_deref()
                .is_some_and(|warning| { warning.contains("materialize cleanup after commit") })
        );
        assert!(output.result_error.as_ref().is_some_and(|error| {
            error
                .to_string()
                .contains("materialize cleanup after commit")
        }));
        assert_eq!(
            output.result_error.as_ref().map(DeployError::exit_code),
            Some(1)
        );
        let merged: serde_json::Value =
            serde_json::from_str(&output.machine_json).expect("cleanup merged JSON");
        assert_eq!(merged["artifact_published"], true);
        assert!(
            merged["cleanup_warning"]
                .as_str()
                .is_some_and(|warning| warning.contains("materialize cleanup after commit"))
        );
        assert!(root.join("dist/alpha-store/layout/theme.liquid").is_file());
        let runtime = Run::load(&root, CAPABILITY, "alpha-store", "cleanup-warning")
            .expect("load cleanup runtime");
        assert_eq!(runtime.status(), "failed");
        assert_eq!(runtime.artifacts().len(), 2);
        let error = read_evidence(
            &root,
            "alpha-store",
            Path::new(".runtime/deploy-plan/alpha-store/cleanup-warning/reports/deploy-plan.json"),
        )
        .expect_err("failed cleanup runtime cannot be consumed as succeeded evidence");
        assert!(error.to_string().contains("status"));
    }

    #[cfg(unix)]
    #[test]
    fn theme_root_scan_failure_precedes_evaluation_write_but_still_finalizes_report() {
        let (_fixture, root) = initialized_deploy_fixture();
        let output = run_deploy_plan_arguments_with_materializer(
            vec![
                OsString::from("--root"),
                root.as_os_str().to_owned(),
                OsString::from("--store"),
                OsString::from("alpha-store"),
                OsString::from("--out"),
                OsString::from("dist/alpha-store"),
                OsString::from("--run-id"),
                OsString::from("theme-root-failure"),
                OsString::from("--json"),
            ],
            |plan, target| {
                let outcome = materialize(plan, target)?;
                let retained = target.with_extension("synthetic-retained");
                fs::rename(target, &retained).expect("retain committed artifact directory");
                fs::write(target, b"synthetic non-directory").expect("replace artifact with file");
                Ok(outcome)
            },
        )
        .expect("run theme-root failure deploy plan");

        assert!(output.report.artifact_published);
        assert_eq!(output.report.overlay_governance.schema_version, 0);
        assert!(output.result_error.is_some());
        let runtime = Run::load(&root, CAPABILITY, "alpha-store", "theme-root-failure")
            .expect("load theme-root failure runtime");
        assert_eq!(runtime.status(), "failed");
        assert_eq!(runtime.artifacts().len(), 1);
        assert_eq!(runtime.artifacts()[0].path(), "reports/deploy-plan.json");
        assert!(
            !runtime
                .path()
                .join("evaluations")
                .try_exists()
                .expect("inspect absent evaluation directory")
        );
    }

    #[cfg(unix)]
    fn initialized_deploy_fixture() -> (tempfile::TempDir, PathBuf) {
        let fixture = tempfile::tempdir().expect("deploy fixture");
        let root = fixture.path().join("project");
        copy_fixture_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        fs::write(root.join(".gitignore"), b".runtime/\ndist/\n")
            .expect("write deploy fixture ignore rules");
        run_local_git(&root, &["init", "--quiet"]);
        run_local_git(&root, &["config", "user.name", "Example Author"]);
        run_local_git(&root, &["config", "user.email", "dev@example.invalid"]);
        run_local_git(&root, &["add", "."]);
        run_local_git(&root, &["commit", "--quiet", "-m", "test fixture"]);
        (fixture, root)
    }

    #[cfg(unix)]
    fn run_local_git(root: &Path, arguments: &[&str]) {
        let status = Command::new("git")
            .args(arguments)
            .current_dir(root)
            .status()
            .expect("run local fixture Git");
        assert!(status.success(), "local fixture Git failed: {arguments:?}");
    }

    #[cfg(unix)]
    fn copy_fixture_tree(source: &Path, destination: &Path) {
        fs::create_dir_all(destination).expect("create cleanup fixture destination");
        for entry in fs::read_dir(source).expect("read cleanup fixture") {
            let entry = entry.expect("read cleanup fixture entry");
            let target = destination.join(entry.file_name());
            if entry.file_type().expect("cleanup fixture type").is_dir() {
                copy_fixture_tree(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).expect("copy cleanup fixture file");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn theme_root_names_sort_raw_bytes_do_not_follow_symlinks_and_serialize_like_go() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().expect("theme root fixture");
        fs::create_dir(root.path().join("zeta")).expect("second UTF-8 directory");
        fs::create_dir(root.path().join("alpha")).expect("UTF-8 directory");
        fs::write(root.path().join("regular"), b"not a directory").expect("regular file");
        symlink(root.path().join("alpha"), root.path().join("linked")).expect("directory symlink");

        let names = theme_root_dirs(root.path()).expect("scan root names");
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].raw_bytes(), b"alpha");
        assert_eq!(names[1].raw_bytes(), b"zeta");

        let mut raw_names = vec![
            ThemeRootName {
                raw: vec![b'z', 0x80, b'a', 0xff],
            },
            ThemeRootName {
                raw: b"alpha".to_vec(),
            },
        ];
        raw_names.sort_by(|left, right| left.raw.cmp(&right.raw));
        assert_eq!(
            serde_json::to_string(&raw_names).expect("serialize raw names"),
            "[\"alpha\",\"z\u{fffd}a\u{fffd}\"]"
        );
    }

    #[test]
    fn go_lossy_utf8_replaces_each_truncated_byte_independently() {
        assert_eq!(go_lossy_utf8(&[0xf0, 0x9f, 0x92]), "���");
    }

    #[test]
    fn deliverable_evaluation_semantics_reject_schema_path_patch_and_finding_drift() {
        let baseline = valid_deliverable_evaluation();
        validate_deliverable_evaluation_identity(&baseline).expect("valid semantic baseline");

        assert_semantic_rejection(&baseline, |value| value.schema_version = 3);
        assert_semantic_rejection(&baseline, |value| {
            value.selected_files = vec!["assets/z.js".to_owned(), "assets/a.js".to_owned()];
        });
        assert_semantic_rejection(&baseline, |value| {
            value.selected_files = vec!["assets/a.js".to_owned()];
            value.excluded_files = vec!["assets/a.js".to_owned()];
        });
        assert_semantic_rejection(&baseline, |value| {
            value.theme_identity.name = "  ".to_owned();
        });
        assert_semantic_rejection(&baseline, |value| {
            attach_valid_patch(value);
            value.patches[0].current_payload_hashes.insert(
                "sections/neutral.liquid".to_owned(),
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
            );
        });
        assert_semantic_rejection(&baseline, |value| {
            attach_valid_patch(value);
            value.patches[0].declared_state = "retired".to_owned();
            value.patches[0].effective_state = None;
            value.patches[0].applicable = true;
            value.patches[0].selected = false;
            value.patches[0].materialized = false;
            value.selected_files.clear();
        });
        assert_semantic_rejection(&baseline, |value| {
            attach_valid_patch(value);
            value.patches.push(value.patches[0].clone());
        });
        assert_semantic_rejection(&baseline, |value| {
            value.findings.push(Finding {
                severity: "info".to_owned(),
                code: "neutral_finding".to_owned(),
                path: String::new(),
                message: "synthetic context".to_owned(),
            });
        });
    }

    fn assert_semantic_rejection(
        baseline: &EvaluationEvidence,
        mutate: impl FnOnce(&mut EvaluationEvidence),
    ) {
        let mut value = baseline.clone();
        mutate(&mut value);
        assert!(
            validate_deliverable_evaluation_identity(&value).is_err(),
            "semantic drift was accepted: {value:?}"
        );
    }

    fn valid_deliverable_evaluation() -> EvaluationEvidence {
        EvaluationEvidence {
            schema_version: 2,
            store: "alpha-store".to_owned(),
            purpose: "deploy".to_owned(),
            manifest_schema_version: 2,
            manifest_id: "neutral-overlay".to_owned(),
            include_mode: "all".to_owned(),
            registry_schema_version: 2,
            theme_identity: ThemeIdentity {
                name: "Neutral Theme".to_owned(),
                author: "Example Author".to_owned(),
                version: "1.0.0".to_owned(),
                source_path: "src/config/settings_schema.json".to_owned(),
                source_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_owned(),
            },
            review_intent: None,
            selected_files: Vec::new(),
            excluded_files: Vec::new(),
            scope_excluded_files: Vec::new(),
            patches: Vec::new(),
            findings: Vec::new(),
            deliverable: true,
            materialized_root_hash_algorithm: HASH_ALGORITHM.to_owned(),
            materialized_root_sha256: Some(
                "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".to_owned(),
            ),
        }
    }

    fn attach_valid_patch(value: &mut EvaluationEvidence) {
        let hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
        value.selected_files = vec!["sections/neutral.liquid".to_owned()];
        value.patches = vec![PatchEvidence {
            patch_id: "neutral-patch".to_owned(),
            declared_state: "active".to_owned(),
            placement: Some("overlay-replacement".to_owned()),
            effective_state: Some("ready".to_owned()),
            applicable: true,
            selected: true,
            materialized: true,
            reviewed_vendor_hashes: BTreeMap::new(),
            current_vendor_hashes: BTreeMap::new(),
            reviewed_payload_hashes: BTreeMap::from([(
                "sections/neutral.liquid".to_owned(),
                hash.clone(),
            )]),
            current_payload_hashes: BTreeMap::from([("sections/neutral.liquid".to_owned(), hash)]),
            findings: Vec::new(),
        }];
    }
}
