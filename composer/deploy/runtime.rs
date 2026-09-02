//! Runtime manifest and artifact substrate for deploy capabilities.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::fd::IntoRawFd;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::project::resolve_project_store;

use super::unicode15::{equal_fold_ascii_key, trim_space};

const MANIFEST_NAME: &str = "run-manifest.json";
const SCHEMA_VERSION: i64 = 1;
const CAPABILITIES: [&str; 5] = [
    "deploy",
    "deploy-plan",
    "deploy-lineage",
    "backfill-plan",
    "dev-json-backfill",
];
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Categorized runtime failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuntimeError {
    context: String,
}

impl RuntimeError {
    pub(crate) fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for RuntimeError {}

impl From<io::Error> for RuntimeError {
    fn from(error: io::Error) -> Self {
        Self::new(error.to_string())
    }
}

/// UTC instant returned by an injectable runtime clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeInstant {
    unix_seconds: i64,
    nanoseconds: u32,
}

impl RuntimeInstant {
    pub fn from_unix(unix_seconds: i64, nanoseconds: u32) -> Result<Self, String> {
        if nanoseconds >= 1_000_000_000 {
            return Err("nanoseconds must be below one second".to_owned());
        }
        let instant = Self {
            unix_seconds,
            nanoseconds,
        };
        instant
            .calendar_parts()
            .map_err(|error| error.to_string())?;
        Ok(instant)
    }

    fn rfc3339_nano(self) -> Result<String, RuntimeError> {
        let (year, month, day, hour, minute, second) = self.calendar_parts()?;
        let mut rendered =
            format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
        if self.nanoseconds != 0 {
            let fraction = format!("{:09}", self.nanoseconds);
            rendered.push('.');
            rendered.push_str(fraction.trim_end_matches('0'));
        }
        rendered.push('Z');
        Ok(rendered)
    }

    fn run_id_base(self) -> Result<String, RuntimeError> {
        let (year, month, day, hour, minute, second) = self.calendar_parts()?;
        Ok(format!(
            "{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z-{:09}",
            self.nanoseconds
        ))
    }

    fn calendar_parts(self) -> Result<(i64, i64, i64, i64, i64, i64), RuntimeError> {
        let days = self.unix_seconds.div_euclid(86_400);
        let seconds = self.unix_seconds.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        if !(0..=9_999).contains(&year) {
            return Err(RuntimeError::new("runtime timestamp year is out of range"));
        }
        Ok((
            year,
            month,
            day,
            seconds / 3_600,
            seconds % 3_600 / 60,
            seconds % 60,
        ))
    }
}

/// Clock seam used for deterministic runtime identity and completion tests.
pub trait RuntimeClock: Send {
    fn now(&mut self) -> Result<RuntimeInstant, String>;
}

pub(crate) trait RuntimeManifestWriter: Send {
    fn write(&self, target: &Path, bytes: &[u8]) -> Result<(), RuntimeError>;
}

#[derive(Debug)]
struct SystemRuntimeManifestWriter;

impl RuntimeManifestWriter for SystemRuntimeManifestWriter {
    fn write(&self, target: &Path, bytes: &[u8]) -> Result<(), RuntimeError> {
        atomic_write(target, bytes)
    }
}

#[derive(Debug)]
struct SystemRuntimeClock;

impl RuntimeClock for SystemRuntimeClock {
    fn now(&mut self) -> Result<RuntimeInstant, String> {
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("read UTC clock: {error}"))?;
        RuntimeInstant::from_unix(
            i64::try_from(duration.as_secs())
                .map_err(|_| "UTC clock seconds exceed supported range".to_owned())?,
            duration.subsec_nanos(),
        )
    }
}

/// Runtime creation inputs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunOptions {
    pub root: PathBuf,
    pub capability: String,
    pub store_id: String,
    pub run_id: String,
    pub source_commit: String,
    pub source_worktree_dirty: bool,
    pub source_detached: bool,
    pub remote_write: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactRole {
    Input,
    Report,
    Evaluation,
    Snapshot,
    Readback,
    Diagnostic,
    RecoveryJournal,
}

impl ArtifactRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Report => "report",
            Self::Evaluation => "evaluation",
            Self::Snapshot => "snapshot",
            Self::Readback => "readback",
            Self::Diagnostic => "diagnostic",
            Self::RecoveryJournal => "recovery-journal",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EvidenceEligibility {
    FeatureEvidence,
    RuntimeOnly,
    Prohibited,
}

impl EvidenceEligibility {
    fn as_str(self) -> &'static str {
        match self {
            Self::FeatureEvidence => "feature-evidence",
            Self::RuntimeOnly => "runtime-only",
            Self::Prohibited => "prohibited",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sensitivity {
    Passed,
    Blocked,
}

impl Sensitivity {
    fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum ContentType {
    #[serde(rename = "application/json")]
    ApplicationJson,
    #[serde(rename = "application/jsonl")]
    ApplicationJsonl,
    #[serde(rename = "application/octet-stream")]
    ApplicationOctetStream,
    #[serde(rename = "text/markdown")]
    TextMarkdown,
    #[serde(rename = "text/plain")]
    TextPlain,
    #[serde(rename = "image/png")]
    ImagePng,
    #[serde(rename = "image/jpeg")]
    ImageJpeg,
}

impl ContentType {
    fn as_str(self) -> &'static str {
        match self {
            Self::ApplicationJson => "application/json",
            Self::ApplicationJsonl => "application/jsonl",
            Self::ApplicationOctetStream => "application/octet-stream",
            Self::TextMarkdown => "text/markdown",
            Self::TextPlain => "text/plain",
            Self::ImagePng => "image/png",
            Self::ImageJpeg => "image/jpeg",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Planned,
    Executing,
    Succeeded,
    Blocked,
    Failed,
}

impl RunStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Executing => "executing",
            Self::Succeeded => "succeeded",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
        }
    }

    fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Blocked | Self::Failed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArtifactOptions {
    pub role: ArtifactRole,
    pub evidence_eligibility: EvidenceEligibility,
    pub sensitivity: Sensitivity,
    pub content_type: ContentType,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ArtifactRecord {
    path: String,
    role: String,
    sha256: String,
    size_bytes: i64,
    evidence_eligibility: String,
    sensitivity: String,
    content_type: String,
}

impl ArtifactRecord {
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn size_bytes(&self) -> i64 {
        self.size_bytes
    }

    pub fn role(&self) -> &str {
        &self.role
    }

    pub fn evidence_eligibility(&self) -> &str {
        &self.evidence_eligibility
    }

    pub fn sensitivity(&self) -> &str {
        &self.sensitivity
    }

    pub fn content_type(&self) -> &str {
        &self.content_type
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct Manifest {
    schema_version: i64,
    run_id: String,
    capability: String,
    store: String,
    source_commit: String,
    source_worktree_dirty: bool,
    source_detached: bool,
    created_at: String,
    completed_at: Option<String>,
    status: String,
    remote_write: bool,
    artifacts: Option<Vec<ArtifactRecord>>,
    cannot_claim: Option<Vec<String>>,
    error: Option<String>,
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
                formatter.write_str("null or a value of the requested type")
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

impl<'de> Deserialize<'de> for ArtifactRecord {
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        struct ArtifactVisitor;

        impl<'de> Visitor<'de> for ArtifactVisitor {
            type Value = ArtifactRecord;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a runtime artifact object")
            }

            fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
            where
                Access: MapAccess<'de>,
            {
                let mut record = ArtifactRecord {
                    path: String::new(),
                    role: String::new(),
                    sha256: String::new(),
                    size_bytes: 0,
                    evidence_eligibility: String::new(),
                    sensitivity: String::new(),
                    content_type: String::new(),
                };
                while let Some(key) = access.next_key::<String>()? {
                    if equal_fold_ascii_key(&key, "path") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            record.path = value;
                        }
                    } else if equal_fold_ascii_key(&key, "role") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            record.role = value;
                        }
                    } else if equal_fold_ascii_key(&key, "sha256") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            record.sha256 = value;
                        }
                    } else if equal_fold_ascii_key(&key, "size_bytes") {
                        if let Some(value) = access.next_value::<NullNoop<i64>>()?.0 {
                            record.size_bytes = value;
                        }
                    } else if equal_fold_ascii_key(&key, "evidence_eligibility") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            record.evidence_eligibility = value;
                        }
                    } else if equal_fold_ascii_key(&key, "sensitivity") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            record.sensitivity = value;
                        }
                    } else if equal_fold_ascii_key(&key, "content_type") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            record.content_type = value;
                        }
                    } else {
                        access.next_value::<de::IgnoredAny>()?;
                    }
                }
                Ok(record)
            }
        }

        deserializer.deserialize_map(ArtifactVisitor)
    }
}

impl<'de> Deserialize<'de> for Manifest {
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        struct ManifestVisitor;

        impl<'de> Visitor<'de> for ManifestVisitor {
            type Value = Manifest;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a runtime manifest object")
            }

            fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
            where
                Access: MapAccess<'de>,
            {
                let mut manifest = Manifest {
                    schema_version: 0,
                    run_id: String::new(),
                    capability: String::new(),
                    store: String::new(),
                    source_commit: String::new(),
                    source_worktree_dirty: false,
                    source_detached: false,
                    created_at: "0001-01-01T00:00:00Z".to_owned(),
                    completed_at: None,
                    status: String::new(),
                    remote_write: false,
                    artifacts: None,
                    cannot_claim: None,
                    error: None,
                };
                while let Some(key) = access.next_key::<String>()? {
                    if equal_fold_ascii_key(&key, "schema_version") {
                        if let Some(value) = access.next_value::<NullNoop<i64>>()?.0 {
                            manifest.schema_version = value;
                        }
                    } else if equal_fold_ascii_key(&key, "run_id") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            manifest.run_id = value;
                        }
                    } else if equal_fold_ascii_key(&key, "capability") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            manifest.capability = value;
                        }
                    } else if equal_fold_ascii_key(&key, "store") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            manifest.store = value;
                        }
                    } else if equal_fold_ascii_key(&key, "source_commit") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            manifest.source_commit = value;
                        }
                    } else if equal_fold_ascii_key(&key, "source_worktree_dirty") {
                        if let Some(value) = access.next_value::<NullNoop<bool>>()?.0 {
                            manifest.source_worktree_dirty = value;
                        }
                    } else if equal_fold_ascii_key(&key, "source_detached") {
                        if let Some(value) = access.next_value::<NullNoop<bool>>()?.0 {
                            manifest.source_detached = value;
                        }
                    } else if equal_fold_ascii_key(&key, "created_at") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            manifest.created_at = value;
                        }
                    } else if equal_fold_ascii_key(&key, "completed_at") {
                        manifest.completed_at = access.next_value::<Option<String>>()?;
                    } else if equal_fold_ascii_key(&key, "status") {
                        if let Some(value) = access.next_value::<NullNoop<String>>()?.0 {
                            manifest.status = value;
                        }
                    } else if equal_fold_ascii_key(&key, "remote_write") {
                        if let Some(value) = access.next_value::<NullNoop<bool>>()?.0 {
                            manifest.remote_write = value;
                        }
                    } else if equal_fold_ascii_key(&key, "artifacts") {
                        manifest.artifacts = access.next_value::<Option<Vec<ArtifactRecord>>>()?;
                    } else if equal_fold_ascii_key(&key, "cannot_claim") {
                        manifest.cannot_claim = access.next_value::<Option<Vec<String>>>()?;
                    } else if equal_fold_ascii_key(&key, "error") {
                        manifest.error = access.next_value::<Option<String>>()?;
                    } else {
                        access.next_value::<de::IgnoredAny>()?;
                    }
                }
                Ok(manifest)
            }
        }

        deserializer.deserialize_map(ManifestVisitor)
    }
}

/// Mutable runtime run whose disk manifest mirrors its in-memory state only at
/// explicit writer boundaries.
pub struct Run {
    root: PathBuf,
    path: PathBuf,
    relative_path: String,
    manifest_path: PathBuf,
    manifest: Manifest,
    clock: Box<dyn RuntimeClock>,
    manifest_writer: Box<dyn RuntimeManifestWriter>,
}

impl fmt::Debug for Run {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Run")
            .field("root", &self.root)
            .field("path", &self.path)
            .field("relative_path", &self.relative_path)
            .field("manifest_path", &self.manifest_path)
            .field("manifest", &self.manifest)
            .finish_non_exhaustive()
    }
}

impl Run {
    pub fn create(options: RunOptions) -> Result<Self, RuntimeError> {
        Self::create_with_clock(options, Box::new(SystemRuntimeClock))
    }

    pub fn create_with_clock(
        options: RunOptions,
        clock: Box<dyn RuntimeClock>,
    ) -> Result<Self, RuntimeError> {
        Self::create_with_dependencies(options, clock, Box::new(SystemRuntimeManifestWriter))
    }

    #[cfg(test)]
    pub(crate) fn create_with_clock_and_manifest_writer(
        options: RunOptions,
        clock: Box<dyn RuntimeClock>,
        manifest_writer: Box<dyn RuntimeManifestWriter>,
    ) -> Result<Self, RuntimeError> {
        Self::create_with_dependencies(options, clock, manifest_writer)
    }

    fn create_with_dependencies(
        options: RunOptions,
        mut clock: Box<dyn RuntimeClock>,
        manifest_writer: Box<dyn RuntimeManifestWriter>,
    ) -> Result<Self, RuntimeError> {
        let root = absolute_clean_path(&options.root)?;
        let capability = trim_space(&options.capability).to_owned();
        validate_capability(&capability)?;
        let store_id = options.store_id;
        validate_token(&store_id, "store")?;
        let requested_run_id = trim_space(&options.run_id).to_owned();
        let auto_run_id = requested_run_id.is_empty();
        let base_run_id = if auto_run_id {
            clock.now().map_err(RuntimeError::new)?.run_id_base()?
        } else {
            requested_run_id
        };
        validate_token(&base_run_id, "run id")?;

        resolve_project_store(&root, &store_id)
            .map_err(|error| RuntimeError::new(error.to_string()))?;
        let base_relative_path = format!(".runtime/{capability}/{store_id}/{base_run_id}");
        let base_path = root.join(Path::new(&base_relative_path));
        validate_output(&root, &base_path)?;
        let source_commit = trim_space(&options.source_commit).to_owned();
        validate_commit(&source_commit)?;

        let parent = root.join(".runtime").join(&capability).join(&store_id);
        reject_symlinks_below(&root, &parent)?;
        create_dir_all_mode(&parent, 0o755)?;
        reject_symlinks_below(&root, &parent)?;

        let (run_id, path) = if auto_run_id {
            create_generated_run_dir(&parent, &base_run_id)?
        } else {
            let path = parent.join(&base_run_id);
            create_dir_mode(&path, 0o755).map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    RuntimeError::new(format!("runtime run id collision: {base_relative_path}"))
                } else {
                    RuntimeError::new(format!("create runtime run: {error}"))
                }
            })?;
            (base_run_id, path)
        };

        let created_at = match clock.now() {
            Ok(instant) => instant.rfc3339_nano(),
            Err(error) => Err(RuntimeError::new(error)),
        };
        let created_at = match created_at {
            Ok(value) => value,
            Err(error) => {
                let _ = fs::remove_dir_all(&path);
                return Err(error);
            }
        };
        let relative_path = format!(".runtime/{capability}/{store_id}/{run_id}");
        let manifest_path = path.join(MANIFEST_NAME);
        let manifest = Manifest {
            schema_version: SCHEMA_VERSION,
            run_id,
            capability,
            store: store_id,
            source_commit,
            source_worktree_dirty: options.source_worktree_dirty,
            source_detached: options.source_detached,
            created_at,
            completed_at: None,
            status: RunStatus::Planned.as_str().to_owned(),
            remote_write: options.remote_write,
            artifacts: Some(Vec::new()),
            cannot_claim: Some(Vec::new()),
            error: None,
        };
        let run = Self {
            root,
            path,
            relative_path,
            manifest_path,
            manifest,
            clock,
            manifest_writer,
        };
        if let Err(error) = run.write_manifest() {
            let _ = fs::remove_dir_all(&run.path);
            return Err(error);
        }
        Ok(run)
    }

    pub fn load(
        root: impl AsRef<Path>,
        capability: &str,
        store_id: &str,
        run_id: &str,
    ) -> Result<Self, RuntimeError> {
        Self::load_with_clock(
            root,
            capability,
            store_id,
            run_id,
            Box::new(SystemRuntimeClock),
        )
    }

    pub fn load_with_clock(
        root: impl AsRef<Path>,
        capability: &str,
        store_id: &str,
        run_id: &str,
        mut clock: Box<dyn RuntimeClock>,
    ) -> Result<Self, RuntimeError> {
        let root = absolute_clean_path(root.as_ref())?;
        let capability = trim_space(capability).to_owned();
        validate_capability(&capability)?;
        validate_token(store_id, "store")?;
        let mut run_id = trim_space(run_id).to_owned();
        if run_id.is_empty() {
            run_id = clock.now().map_err(RuntimeError::new)?.run_id_base()?;
        }
        validate_token(&run_id, "run id")?;
        resolve_project_store(&root, store_id)
            .map_err(|error| RuntimeError::new(error.to_string()))?;
        let relative_path = format!(".runtime/{capability}/{store_id}/{run_id}");
        let path = root.join(Path::new(&relative_path));
        validate_output(&root, &path)?;
        let manifest_path = path.join(MANIFEST_NAME);
        reject_symlinks_below(&root, &manifest_path)?;
        let bytes = fs::read(&manifest_path)
            .map_err(|error| RuntimeError::new(format!("read runtime manifest: {error}")))?;
        let manifest = decode_manifest(&bytes)?;
        if manifest.schema_version != SCHEMA_VERSION
            || manifest.capability != capability
            || manifest.store != store_id
            || manifest.run_id != run_id
        {
            return Err(RuntimeError::new(
                "runtime manifest identity does not match requested capability/store/run-id",
            ));
        }
        Ok(Self {
            root,
            path,
            relative_path,
            manifest_path,
            manifest,
            clock,
            manifest_writer: Box::new(SystemRuntimeManifestWriter),
        })
    }

    pub fn run_id(&self) -> &str {
        &self.manifest.run_id
    }

    pub fn capability(&self) -> &str {
        &self.manifest.capability
    }

    pub fn store_id(&self) -> &str {
        &self.manifest.store
    }

    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    pub fn status(&self) -> &str {
        &self.manifest.status
    }

    pub fn remote_write(&self) -> bool {
        self.manifest.remote_write
    }

    pub fn source_commit(&self) -> &str {
        &self.manifest.source_commit
    }

    pub fn source_worktree_dirty(&self) -> bool {
        self.manifest.source_worktree_dirty
    }

    pub fn source_detached(&self) -> bool {
        self.manifest.source_detached
    }

    pub fn cannot_claim(&self) -> Option<&[String]> {
        self.manifest.cannot_claim.as_deref()
    }

    pub fn error(&self) -> Option<&str> {
        self.manifest.error.as_deref()
    }

    pub fn artifacts(&self) -> &[ArtifactRecord] {
        self.manifest.artifacts.as_deref().unwrap_or_default()
    }

    pub fn write_artifact(
        &mut self,
        relative_path: &str,
        options: ArtifactOptions,
        bytes: &[u8],
    ) -> Result<ArtifactRecord, RuntimeError> {
        self.require_mutable()?;
        validate_artifact_options(options)?;
        let relative_path = validate_artifact_path(relative_path)?;
        if self
            .manifest
            .artifacts
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|artifact| artifact.path == relative_path)
        {
            return Err(RuntimeError::new(format!(
                "runtime artifact path is already registered: {relative_path}"
            )));
        }
        let target = self.path.join(Path::new(&relative_path));
        reject_symlinks_below(&self.path, &target)?;
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                return Err(RuntimeError::new(format!(
                    "runtime artifact target collision: {relative_path}"
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(RuntimeError::new(format!("inspect artifact: {error}"))),
        }
        let parent = target
            .parent()
            .ok_or_else(|| RuntimeError::new("runtime artifact has no parent"))?;
        create_dir_all_mode(parent, 0o755)?;
        reject_symlinks_below(&self.path, parent)?;
        atomic_write(&target, bytes)?;

        let record = ArtifactRecord {
            path: relative_path,
            role: options.role.as_str().to_owned(),
            sha256: sha256_hex(bytes),
            size_bytes: i64::try_from(bytes.len())
                .map_err(|_| RuntimeError::new("runtime artifact size overflow"))?,
            evidence_eligibility: options.evidence_eligibility.as_str().to_owned(),
            sensitivity: options.sensitivity.as_str().to_owned(),
            content_type: options.content_type.as_str().to_owned(),
        };
        self.commit_artifact(record.clone());
        self.write_manifest()?;
        Ok(record)
    }

    pub fn register_artifact(
        &mut self,
        relative_path: &str,
        options: ArtifactOptions,
    ) -> Result<ArtifactRecord, RuntimeError> {
        self.require_mutable()?;
        validate_artifact_options(options)?;
        let relative_path = validate_artifact_path(relative_path)?;
        if self
            .manifest
            .artifacts
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|artifact| artifact.path == relative_path)
        {
            return Err(RuntimeError::new(format!(
                "runtime artifact path is already registered: {relative_path}"
            )));
        }
        let target = self.path.join(Path::new(&relative_path));
        reject_symlinks_below(&self.path, &target)?;
        let bytes = fs::read(&target).map_err(|error| {
            RuntimeError::new(format!("read runtime artifact {relative_path}: {error}"))
        })?;
        let record = ArtifactRecord {
            path: relative_path,
            role: options.role.as_str().to_owned(),
            sha256: sha256_hex(&bytes),
            size_bytes: i64::try_from(bytes.len())
                .map_err(|_| RuntimeError::new("runtime artifact size overflow"))?,
            evidence_eligibility: options.evidence_eligibility.as_str().to_owned(),
            sensitivity: options.sensitivity.as_str().to_owned(),
            content_type: options.content_type.as_str().to_owned(),
        };
        self.commit_artifact(record.clone());
        self.write_manifest()?;
        Ok(record)
    }

    pub fn validate_manifest_parity(&self) -> Result<(), RuntimeError> {
        reject_symlinks_below(&self.root, &self.manifest_path)?;
        let actual = fs::read(&self.manifest_path)
            .map_err(|error| RuntimeError::new(format!("read runtime manifest: {error}")))?;
        let expected = manifest_bytes(&self.manifest)?;
        if actual != expected {
            return Err(RuntimeError::new("runtime manifest parity mismatch"));
        }
        Ok(())
    }

    pub fn validate_artifacts(&self) -> Result<(), RuntimeError> {
        for artifact in self.manifest.artifacts.as_deref().unwrap_or_default() {
            let relative = validate_artifact_path(&artifact.path)?;
            let target = self.path.join(relative);
            reject_symlinks_below(&self.path, &target)?;
            let bytes = fs::read(&target).map_err(|error| {
                RuntimeError::new(format!("read runtime artifact {}: {error}", artifact.path))
            })?;
            if sha256_hex(&bytes) != artifact.sha256
                || i64::try_from(bytes.len()).ok() != Some(artifact.size_bytes)
            {
                return Err(RuntimeError::new(format!(
                    "runtime artifact identity mismatch: {}",
                    artifact.path
                )));
            }
        }
        Ok(())
    }

    pub fn finish(
        &mut self,
        status: RunStatus,
        cannot_claim: Vec<String>,
        error: Option<String>,
    ) -> Result<(), RuntimeError> {
        self.require_mutable()?;
        if !status.is_terminal() {
            return Err(RuntimeError::new(
                "runtime finish status must be succeeded, blocked, or failed",
            ));
        }
        let error = error
            .map(|value| trim_space(&value).to_owned())
            .filter(|value| !value.is_empty());
        match status {
            RunStatus::Succeeded if error.is_some() => {
                return Err(RuntimeError::new(
                    "successful runtime cannot contain an error",
                ));
            }
            RunStatus::Blocked | RunStatus::Failed if error.is_none() => {
                return Err(RuntimeError::new(
                    "blocked or failed runtime requires an error",
                ));
            }
            _ => {}
        }
        let completed_at = self
            .clock
            .now()
            .map_err(RuntimeError::new)?
            .rfc3339_nano()?;
        self.manifest.completed_at = Some(completed_at);
        self.manifest.status = status.as_str().to_owned();
        self.manifest.cannot_claim = Some(normalize_claims(cannot_claim));
        self.manifest.error = error;
        self.write_manifest()
    }

    fn require_mutable(&self) -> Result<(), RuntimeError> {
        if is_terminal_status(&self.manifest.status) {
            return Err(RuntimeError::new("runtime run is already terminal"));
        }
        Ok(())
    }

    fn commit_artifact(&mut self, record: ArtifactRecord) {
        let artifacts = self.manifest.artifacts.get_or_insert_with(Vec::new);
        artifacts.push(record);
        artifacts.sort_by(|left, right| left.path.cmp(&right.path));
        if self.manifest.status == RunStatus::Planned.as_str() {
            self.manifest.status = RunStatus::Executing.as_str().to_owned();
        }
    }

    fn write_manifest(&self) -> Result<(), RuntimeError> {
        let bytes = manifest_bytes(&self.manifest)?;
        self.manifest_writer.write(&self.manifest_path, &bytes)
    }
}

fn normalize_claims(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for value in values {
        let value = trim_space(&value);
        if !value.is_empty() && seen.insert(value.to_owned()) {
            normalized.push(value.to_owned());
        }
    }
    normalized
}

fn is_terminal_status(value: &str) -> bool {
    matches!(value, "succeeded" | "blocked" | "failed")
}

pub fn snapshot_content_type(path: &str) -> ContentType {
    match Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "json" => ContentType::ApplicationJson,
        "jsonl" => ContentType::ApplicationJsonl,
        "md" | "markdown" => ContentType::TextMarkdown,
        "liquid" | "css" | "js" | "mjs" | "cjs" | "txt" | "svg" | "xml" | "html" | "htm" => {
            ContentType::TextPlain
        }
        "png" => ContentType::ImagePng,
        "jpg" | "jpeg" => ContentType::ImageJpeg,
        _ => ContentType::ApplicationOctetStream,
    }
}

fn validate_artifact_options(options: ArtifactOptions) -> Result<(), RuntimeError> {
    if options.sensitivity == Sensitivity::Blocked
        && options.evidence_eligibility != EvidenceEligibility::Prohibited
    {
        return Err(RuntimeError::new(
            "blocked runtime artifact must be prohibited evidence",
        ));
    }
    if options.content_type == ContentType::ApplicationOctetStream
        && options.evidence_eligibility == EvidenceEligibility::FeatureEvidence
    {
        return Err(RuntimeError::new(
            "octet-stream runtime artifact cannot be feature evidence",
        ));
    }
    Ok(())
}

fn validate_artifact_path(value: &str) -> Result<String, RuntimeError> {
    let value = trim_space(value);
    if value.is_empty() || value == MANIFEST_NAME || value.starts_with('/') {
        return Err(RuntimeError::new("runtime artifact path is unsafe"));
    }
    let mut count = 0usize;
    for segment in value.split('/') {
        validate_token(segment, "runtime artifact path segment")?;
        count += 1;
    }
    if count == 0 || value.contains('\\') {
        return Err(RuntimeError::new("runtime artifact path is unsafe"));
    }
    Ok(value.to_owned())
}

fn validate_capability(value: &str) -> Result<(), RuntimeError> {
    if !CAPABILITIES.contains(&value) {
        return Err(RuntimeError::new(format!(
            "unsupported runtime capability: {value}"
        )));
    }
    Ok(())
}

fn validate_token(value: &str, label: &str) -> Result<(), RuntimeError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.starts_with('.')
        || trim_space(value) != value
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    {
        return Err(RuntimeError::new(format!("{label} is unsafe")));
    }
    Ok(())
}

fn validate_commit(value: &str) -> Result<(), RuntimeError> {
    if value.len() != 40
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(RuntimeError::new(
            "runtime source commit must be a full lowercase SHA",
        ));
    }
    Ok(())
}

fn create_generated_run_dir(parent: &Path, base: &str) -> Result<(String, PathBuf), RuntimeError> {
    let mut attempt = 0u64;
    loop {
        let candidate = if attempt == 0 {
            base.to_owned()
        } else {
            format!("{base}-{attempt}")
        };
        let path = parent.join(&candidate);
        match create_dir_mode(&path, 0o755) {
            Ok(()) => return Ok((candidate, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                attempt = attempt
                    .checked_add(1)
                    .ok_or_else(|| RuntimeError::new("runtime collision counter overflow"))?;
            }
            Err(error) => {
                return Err(RuntimeError::new(format!(
                    "create generated runtime run: {error}"
                )));
            }
        }
    }
}

fn manifest_bytes(manifest: &Manifest) -> Result<Vec<u8>, RuntimeError> {
    let bytes = serde_json::to_string_pretty(manifest)
        .map_err(|error| RuntimeError::new(format!("serialize runtime manifest: {error}")))?;
    let mut bytes = go_escape_json_html(&bytes).into_bytes();
    bytes.push(b'\n');
    Ok(bytes)
}

fn decode_manifest(bytes: &[u8]) -> Result<Manifest, RuntimeError> {
    let decoded = String::from_utf8_lossy(bytes);
    let decoded = replace_lone_surrogate_escapes(&decoded);
    let mut deserializer = serde_json::Deserializer::from_str(&decoded);
    let manifest = Manifest::deserialize(&mut deserializer)
        .map_err(|error| RuntimeError::new(format!("parse runtime manifest: {error}")))?;
    deserializer
        .end()
        .map_err(|error| RuntimeError::new(format!("parse runtime manifest: {error}")))?;
    Ok(manifest)
}

fn go_escape_json_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '<' => escaped.push_str("\\u003c"),
            '>' => escaped.push_str("\\u003e"),
            '&' => escaped.push_str("\\u0026"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            _ => escaped.push(character),
        }
    }
    escaped
}

pub(crate) fn replace_lone_surrogate_escapes(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    let mut in_string = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'"' {
            in_string = !in_string;
            output.push(byte);
            index += 1;
            continue;
        }
        if in_string && byte == b'\\' {
            if index + 5 < bytes.len()
                && bytes[index + 1] == b'u'
                && let Some(unit) = parse_hex_quad(&bytes[index + 2..index + 6])
            {
                if (0xd800..=0xdbff).contains(&unit) {
                    if index + 11 < bytes.len()
                        && bytes[index + 6] == b'\\'
                        && bytes[index + 7] == b'u'
                        && parse_hex_quad(&bytes[index + 8..index + 12])
                            .is_some_and(|low| (0xdc00..=0xdfff).contains(&low))
                    {
                        output.extend_from_slice(&bytes[index..index + 12]);
                        index += 12;
                        continue;
                    }
                    output.extend_from_slice(b"\\ufffd");
                    index += 6;
                    continue;
                }
                if (0xdc00..=0xdfff).contains(&unit) {
                    output.extend_from_slice(b"\\ufffd");
                    index += 6;
                    continue;
                }
                output.extend_from_slice(&bytes[index..index + 6]);
                index += 6;
                continue;
            }
            output.push(byte);
            index += 1;
            if index < bytes.len() {
                output.push(bytes[index]);
                index += 1;
            }
            continue;
        }
        output.push(byte);
        index += 1;
    }
    String::from_utf8(output).expect("input was valid UTF-8 and replacements are ASCII")
}

fn parse_hex_quad(bytes: &[u8]) -> Option<u16> {
    if bytes.len() != 4 {
        return None;
    }
    bytes.iter().try_fold(0u16, |value, byte| {
        let digit = match byte {
            b'0'..=b'9' => u16::from(byte - b'0'),
            b'a'..=b'f' => u16::from(byte - b'a' + 10),
            b'A'..=b'F' => u16::from(byte - b'A' + 10),
            _ => return None,
        };
        Some(value * 16 + digit)
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut encoded = String::with_capacity(64);
    for byte in digest {
        use fmt::Write as _;
        write!(&mut encoded, "{byte:02x}").expect("writing to String cannot fail");
    }
    encoded
}

fn absolute_clean_path(path: &Path) -> Result<PathBuf, RuntimeError> {
    let joined = if path.as_os_str().is_empty() {
        std::env::current_dir()
            .map_err(|error| RuntimeError::new(format!("resolve runtime root: {error}")))?
    } else if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| RuntimeError::new(format!("resolve runtime root: {error}")))?
            .join(path)
    };
    let mut clean = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::Prefix(prefix) => clean.push(prefix.as_os_str()),
            Component::RootDir => clean.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            Component::Normal(segment) => clean.push(segment),
        }
    }
    Ok(clean)
}

fn validate_output(root: &Path, target: &Path) -> Result<(), RuntimeError> {
    let target = absolute_clean_path(target)?;
    let relative = target
        .strip_prefix(root)
        .map_err(|_| RuntimeError::new("runtime output is outside the project root"))?;
    let parts = relative.components().collect::<Vec<_>>();
    if parts.len() < 4
        || parts[0].as_os_str() != ".runtime"
        || parts[1].as_os_str() == "shopify-ops"
    {
        return Err(canonical_path_error());
    }
    let capability = parts[1]
        .as_os_str()
        .to_str()
        .ok_or_else(canonical_path_error)?;
    validate_capability(capability).map_err(|_| canonical_path_error())?;
    for component in &parts[1..4] {
        let value = component
            .as_os_str()
            .to_str()
            .ok_or_else(canonical_path_error)?;
        validate_token(value, "runtime path segment")?;
    }
    reject_symlinks_below(root, &target)
}

fn canonical_path_error() -> RuntimeError {
    RuntimeError::new(
        "runtime output must use .runtime/<capability>/<store>/<run-id>; ops/, .runtime/shopify-ops, and latest.json are retired",
    )
}

fn reject_symlinks_below(base: &Path, target: &Path) -> Result<(), RuntimeError> {
    let relative = target
        .strip_prefix(base)
        .map_err(|_| RuntimeError::new("runtime path escapes project root"))?;
    let mut current = base.to_path_buf();
    if fs::symlink_metadata(&current)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(RuntimeError::new("runtime project root is a symlink"));
    }
    for component in relative.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(RuntimeError::new(format!(
                    "runtime path contains a symlink: {}",
                    current.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(RuntimeError::new(format!(
                    "inspect runtime path {}: {error}",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), RuntimeError> {
    let parent = target
        .parent()
        .ok_or_else(|| RuntimeError::new("atomic target has no parent"))?;
    let (temporary_path, mut file) = create_temporary(parent)?;
    let result = (|| {
        if let Err(error) = set_file_mode(&file, 0o644) {
            close_file_best_effort(file);
            return Err(error);
        }
        if let Err(error) = file.write(bytes) {
            close_file_best_effort(file);
            return Err(RuntimeError::new(format!("write atomic file: {error}")));
        }
        close_file(file)?;
        fs::rename(&temporary_path, target)
            .map_err(|error| RuntimeError::new(format!("rename atomic file: {error}")))?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary_path);
    result
}

fn create_temporary(parent: &Path) -> Result<(PathBuf, File), RuntimeError> {
    for _ in 0..1_024 {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".runtime-artifact-{}-{serial}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(RuntimeError::new(format!(
                    "create atomic temporary file: {error}"
                )));
            }
        }
    }
    Err(RuntimeError::new(
        "create atomic temporary file exhausted collision attempts",
    ))
}

#[cfg(unix)]
fn set_file_mode(file: &File, mode: u32) -> Result<(), RuntimeError> {
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|error| RuntimeError::new(format!("chmod atomic file: {error}")))
}

#[cfg(not(unix))]
fn set_file_mode(_file: &File, _mode: u32) -> Result<(), RuntimeError> {
    Ok(())
}

#[cfg(unix)]
fn close_file(file: File) -> Result<(), RuntimeError> {
    let raw_fd = file.into_raw_fd();
    // SAFETY: `into_raw_fd` transfers the valid descriptor to this function,
    // and `try_close` consumes it even when the OS reports an error.
    unsafe { rustix::io::try_close(raw_fd) }
        .map_err(|error| RuntimeError::new(format!("close atomic file: {error}")))
}

#[cfg(not(unix))]
fn close_file(file: File) -> Result<(), RuntimeError> {
    drop(file);
    Ok(())
}

fn close_file_best_effort(file: File) {
    let _ = close_file(file);
}

#[cfg(unix)]
fn create_dir_all_mode(path: &Path, mode: u32) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(mode).create(path)
}

#[cfg(not(unix))]
fn create_dir_all_mode(path: &Path, _mode: u32) -> io::Result<()> {
    fs::create_dir_all(path)
}

#[cfg(unix)]
fn create_dir_mode(path: &Path, mode: u32) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.mode(mode).create(path)
}

#[cfg(not(unix))]
fn create_dir_mode(path: &Path, _mode: u32) -> io::Result<()> {
    fs::create_dir(path)
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}
