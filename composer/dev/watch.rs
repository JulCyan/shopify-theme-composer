//! Local watch contracts for metadata detection and runtime JSON reconciliation.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, SystemTime};

use cap_std::ambient_authority;
use cap_std::fs::{
    Dir, Metadata, OpenOptions, OpenOptionsExt as _, Permissions, PermissionsExt as _,
};
use serde::ser::SerializeStruct as _;
use serde::{Serialize, Serializer};
use sha2::{Digest as _, Sha256};

use crate::composition::materialize::{
    Identity, IdentityKind, MaterializationError, materialize_preserving,
    open_capability_directory, rename_noreplace_between,
};
use crate::composition::plan::{
    CompositionPurpose, MaterializedOwner, inspect_composition_for_purpose,
};
use crate::composition::tree::{ALLOWED_ROOTS, ensure_same_metadata};
use crate::project::resolve_project_store;

use super::supervisor::{Cancellation, SelectedMessage};
use super::{DevError, DevPlan, GoDuration};

type RuntimeSnapshot = BTreeMap<String, RuntimeJsonFile>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum ChangeKind {
    Create,
    Modify,
    Delete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
enum DecisionStatus {
    #[serde(rename = "applied")]
    Applied,
    #[serde(rename = "no-op")]
    Noop,
    #[serde(rename = "blocked")]
    Blocked,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct RuntimeJsonFile {
    path: String,
    sha256: String,
    #[serde(skip)]
    bytes: Vec<u8>,
}

impl RuntimeJsonFile {
    fn new(path: impl Into<String>, bytes: Vec<u8>) -> Self {
        let sha256 = sha256(&bytes);
        Self {
            path: path.into(),
            sha256,
            bytes,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct RuntimeChange {
    kind: ChangeKind,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    before_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<RuntimeJsonFile>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct RuntimeDecision {
    status: DecisionStatus,
    runtime_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_sha256: Option<String>,
    change_kind: ChangeKind,
    reason: String,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_owner_option"
    )]
    owner: Option<MaterializedOwner>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum WatchEventType {
    Start,
    Rebuild,
    Warning,
    Error,
    Stop,
    RuntimeJsonApplied,
    RuntimeJsonNoop,
    RuntimeJsonBlocked,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct WatchEvent {
    #[serde(rename = "type")]
    event_type: WatchEventType,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime_root: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    rebuilds: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    change_kind: Option<ChangeKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum OwnerlessClass {
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "typed accepted-store row remains frozen while production recognition is deferred"
        )
    )]
    AcceptedStoreJson {
        source_path: String,
    },
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "typed app-owned row remains frozen while production recognition is deferred"
        )
    )]
    AppOwnedPreserve,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CaptureHookPoint {
    AfterDirectoryPreflight,
    AfterFilePreflight,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SourceHookPoint {
    BeforeCreate,
    AfterCreateRenameBeforeVerify,
    BeforeReplace,
    AfterReplacementPriorMove,
    AfterReplacementInstall,
    BeforeReplacementPriorCleanup,
    BeforeDelete,
    AfterDeleteMove,
    BeforeDeleteRecoveryCleanup,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WatchFailure {
    category: String,
    context: String,
}

impl WatchFailure {
    fn new(category: impl Into<String>, context: impl Into<String>) -> Self {
        Self {
            category: category.into(),
            context: context.into(),
        }
    }

    fn category(&self) -> &str {
        &self.category
    }

    fn context(&self) -> &str {
        &self.context
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WatchBuildSuccess {
    owners: Vec<MaterializedOwner>,
    warning: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum WatchBuildFailure {
    Ordinary {
        category: String,
        candidate_owners: Vec<MaterializedOwner>,
    },
    RollbackFailed {
        category: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum TickDisposition {
    Continue(Vec<WatchEvent>),
    Fatal(String),
}

trait WatchOperations {
    fn capture(&mut self) -> Result<RuntimeSnapshot, WatchFailure>;
    fn decide(
        &mut self,
        change: &RuntimeChange,
        owner: Option<&MaterializedOwner>,
    ) -> RuntimeDecision;
    fn begin_recheck(&mut self) {}
    fn recheck(
        &mut self,
        runtime_path: &str,
        owner: Option<&MaterializedOwner>,
    ) -> Result<RuntimeDecision, WatchFailure>;
    fn signature(&mut self) -> Result<Vec<u8>, WatchFailure>;
    fn rebuild(&mut self) -> Result<WatchBuildSuccess, WatchBuildFailure>;
}

struct WatchEngine {
    runtime_root: Option<String>,
    snapshot: RuntimeSnapshot,
    owners: BTreeMap<String, MaterializedOwner>,
    blocked_paths: BTreeSet<String>,
    signature: Vec<u8>,
    debounce: Duration,
    pending: bool,
    blocked_recheck_pending: bool,
    deadline: Option<Duration>,
    rebuilds: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct WatchSettings {
    pub(super) interval: GoDuration,
    pub(super) debounce: GoDuration,
}

pub(super) struct PreparedWatch {
    engine: WatchEngine,
    operations: ProductionWatchOperations,
    interval: Duration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WatchCompletion {
    Cancelled,
    FatalReported,
}

pub(super) fn prepare_watch(
    plan: &DevPlan,
    settings: WatchSettings,
) -> Result<PreparedWatch, DevError> {
    let project_root = plan.toml_path.parent().ok_or_else(|| {
        DevError::new(
            "dev-project-root-invalid",
            "prepared TOML path did not have a project-root parent",
        )
    })?;
    let project = resolve_project_store(project_root, &plan.store).map_err(|error| {
        DevError::new(
            "dev-watch-project-invalid",
            format!("resolve watch project inputs: {error}"),
        )
    })?;
    let roots = [
        project.source_root,
        project.store_root,
        project_root.join("overlays"),
    ];
    let signature = metadata_signature_stream(&roots)
        .map_err(|context| DevError::new("dev-watch-signature-failed", context))?;
    let snapshot = capture_runtime_with_hook(&plan.runtime_root, &mut |_, _| {})
        .map_err(|error| DevError::new(error.category(), error.context()))?;
    let (interval, debounce) =
        normalize_watch_durations(settings.interval.as_nanos(), settings.debounce.as_nanos());
    let operations = ProductionWatchOperations {
        project_root: project_root.to_path_buf(),
        store: plan.store.clone(),
        runtime_root: plan.runtime_root.clone(),
        roots,
        last_snapshot: snapshot.clone(),
        recheck_owner_refresh: RecheckOwnerRefresh::Unresolved,
    };
    let engine = WatchEngine::new(snapshot, plan.runtime_owners.clone(), signature, debounce)
        .with_runtime_root(plan.runtime_root.display().to_string());
    Ok(PreparedWatch {
        engine,
        operations,
        interval,
    })
}

pub(super) fn run_prepared_watch(
    mut prepared: PreparedWatch,
    cancellation: Cancellation,
    messages: mpsc::SyncSender<SelectedMessage>,
) -> WatchCompletion {
    let (event_sender, consumed_events) = mpsc::sync_channel(16);
    let output_messages = messages.clone();
    let output_thread = thread::spawn(move || {
        while let Ok(event) = consumed_events.recv() {
            if let Err(error) = write_watch_event(&event) {
                let _ = output_messages.send(SelectedMessage::FatalWatcher(format!(
                    "dev-watch-output-failed: {error}"
                )));
                return;
            }
        }
    });
    let _ = emit_watch_event(&event_sender, WatchEvent::start());
    let started = std::time::Instant::now();
    loop {
        if cancellation.wait_timeout(prepared.interval) {
            let _ = emit_watch_event(&event_sender, WatchEvent::stop(prepared.engine.rebuilds));
            drop(event_sender);
            let _ = output_thread.join();
            return WatchCompletion::Cancelled;
        }
        match prepared
            .engine
            .tick(started.elapsed(), &mut prepared.operations)
        {
            TickDisposition::Continue(tick_events) => {
                for event in tick_events {
                    if event.is_runtime_decision() {
                        if emit_runtime_decision(&event_sender, event).is_ok() {
                            continue;
                        }
                        let _ = messages.send(SelectedMessage::FatalWatcher(
                            "dev-watch-output-failed: watch event consumer disconnected".to_owned(),
                        ));
                        drop(event_sender);
                        let _ = output_thread.join();
                        return WatchCompletion::FatalReported;
                    } else {
                        let _ = emit_watch_event(&event_sender, event);
                    }
                }
            }
            TickDisposition::Fatal(category) => {
                let _ = messages.send(SelectedMessage::FatalWatcher(category));
                drop(event_sender);
                let _ = output_thread.join();
                return WatchCompletion::FatalReported;
            }
        }
    }
}

fn write_watch_event(event: &WatchEvent) -> io::Result<()> {
    let stderr = io::stderr();
    let mut stderr = stderr.lock();
    if let Some(line) = render_watch_event(event) {
        stderr.write_all(line.as_bytes())?;
    }
    stderr.flush()
}

fn render_watch_event(event: &WatchEvent) -> Option<String> {
    match event.event_type {
        WatchEventType::Start | WatchEventType::Stop => None,
        WatchEventType::Rebuild => Some(format!(
            "watch: rebuilt runtime {} ({})\n",
            event.runtime_root.as_deref().unwrap_or_default(),
            event.rebuilds
        )),
        WatchEventType::Warning => Some(format!(
            "watch: runtime published with cleanup warning: {}\n",
            event.message.as_deref().unwrap_or_default()
        )),
        WatchEventType::Error => Some(format!(
            "watch: rebuild failed: {}\n",
            event.message.as_deref().unwrap_or_default()
        )),
        WatchEventType::RuntimeJsonApplied
        | WatchEventType::RuntimeJsonNoop
        | WatchEventType::RuntimeJsonBlocked => {
            let disposition = match event.event_type {
                WatchEventType::RuntimeJsonApplied => "applied",
                WatchEventType::RuntimeJsonNoop => "no-op",
                WatchEventType::RuntimeJsonBlocked => "blocked",
                _ => unreachable!("matched runtime JSON event"),
            };
            Some(format!(
                "watch: runtime JSON {disposition}: runtime={} source={} change={} reason={}\n",
                event.runtime_path.as_deref().unwrap_or_default(),
                event.source_path.as_deref().unwrap_or_default(),
                event.change_kind.map_or("", |kind| match kind {
                    ChangeKind::Create => "create",
                    ChangeKind::Modify => "modify",
                    ChangeKind::Delete => "delete",
                }),
                event.reason.as_deref().unwrap_or_default(),
            ))
        }
    }
}

struct ProductionWatchOperations {
    project_root: PathBuf,
    store: String,
    runtime_root: PathBuf,
    roots: [PathBuf; 3],
    last_snapshot: RuntimeSnapshot,
    recheck_owner_refresh: RecheckOwnerRefresh,
}

enum RecheckOwnerRefresh {
    Unresolved,
    Loaded(BTreeMap<String, MaterializedOwner>),
    Failed,
}

impl ProductionWatchOperations {
    fn refreshed_owner(
        &mut self,
        runtime_path: &str,
    ) -> Result<Option<MaterializedOwner>, WatchFailure> {
        if matches!(self.recheck_owner_refresh, RecheckOwnerRefresh::Unresolved) {
            self.recheck_owner_refresh = match inspect_composition_for_purpose(
                &self.project_root,
                &self.store,
                CompositionPurpose::Dev,
            ) {
                Ok(plan) => RecheckOwnerRefresh::Loaded(
                    plan.owners()
                        .iter()
                        .cloned()
                        .map(|owner| (owner.runtime_path.clone(), owner))
                        .collect(),
                ),
                Err(error) => {
                    let failure = WatchFailure::new(error.category(), error.to_string());
                    self.recheck_owner_refresh = RecheckOwnerRefresh::Failed;
                    return Err(failure);
                }
            };
        }
        Ok(match &self.recheck_owner_refresh {
            RecheckOwnerRefresh::Loaded(owners) => owners.get(runtime_path).cloned(),
            RecheckOwnerRefresh::Unresolved | RecheckOwnerRefresh::Failed => None,
        })
    }
}

impl WatchOperations for ProductionWatchOperations {
    fn capture(&mut self) -> Result<RuntimeSnapshot, WatchFailure> {
        let snapshot = capture_runtime_with_hook(&self.runtime_root, &mut |_, _| {})?;
        self.last_snapshot = snapshot.clone();
        Ok(snapshot)
    }

    fn decide(
        &mut self,
        change: &RuntimeChange,
        owner: Option<&MaterializedOwner>,
    ) -> RuntimeDecision {
        apply_runtime_change_with_hook(
            &self.project_root,
            change,
            owner,
            OwnerlessClass::Other,
            &mut |_, _| {},
        )
    }

    fn begin_recheck(&mut self) {
        self.recheck_owner_refresh = RecheckOwnerRefresh::Unresolved;
    }

    fn recheck(
        &mut self,
        runtime_path: &str,
        owner: Option<&MaterializedOwner>,
    ) -> Result<RuntimeDecision, WatchFailure> {
        let change = match self.last_snapshot.get(runtime_path) {
            Some(after) => RuntimeChange {
                kind: ChangeKind::Modify,
                path: runtime_path.to_owned(),
                before_sha256: owner.map(|owner| owner.source_sha256.clone()),
                after: Some(after.clone()),
            },
            None => RuntimeChange {
                kind: ChangeKind::Delete,
                path: runtime_path.to_owned(),
                before_sha256: owner.map(|owner| owner.source_sha256.clone()),
                after: None,
            },
        };
        if owner.is_some() || change.kind == ChangeKind::Delete {
            return Ok(self.decide(&change, owner));
        }
        let Some(refreshed_owner) = self.refreshed_owner(runtime_path)? else {
            return Ok(self.decide(&change, None));
        };
        let mut gate_owner = refreshed_owner.clone();
        gate_owner.runtime_sync_writable = false;
        gate_owner.blocked_reason = Some("source_changed_since_materialization".to_owned());
        let mut decision = self.decide(&change, Some(&gate_owner));
        if decision.status != DecisionStatus::Blocked {
            decision.owner = Some(refreshed_owner);
        }
        Ok(decision)
    }

    fn signature(&mut self) -> Result<Vec<u8>, WatchFailure> {
        metadata_signature_stream(&self.roots)
            .map_err(|context| WatchFailure::new("dev-watch-signature-failed", context))
    }

    fn rebuild(&mut self) -> Result<WatchBuildSuccess, WatchBuildFailure> {
        let plan = inspect_composition_for_purpose(
            &self.project_root,
            &self.store,
            CompositionPurpose::Dev,
        )
        .map_err(|error| WatchBuildFailure::Ordinary {
            category: format!("{}: {error}", error.category()),
            candidate_owners: Vec::new(),
        })?;
        match materialize_preserving(&plan, &self.runtime_root) {
            Ok(outcome) => Ok(WatchBuildSuccess {
                owners: outcome.owners().to_vec(),
                warning: None,
            }),
            Err(MaterializationError::PublishedCleanup {
                outcome,
                context,
                guidance,
                recovery_paths,
            }) => Ok(WatchBuildSuccess {
                owners: outcome.owners().to_vec(),
                warning: Some(format!(
                    "{context}; guidance={guidance}; recovery_paths={}",
                    recovery_paths
                        .iter()
                        .map(|path| path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            }),
            Err(error @ MaterializationError::RollbackFailed { .. }) => {
                Err(WatchBuildFailure::RollbackFailed {
                    category: format!("dev-watch-rollback-failed: {error}"),
                })
            }
            Err(error @ MaterializationError::Failed { .. }) => Err(WatchBuildFailure::Ordinary {
                category: error.to_string(),
                candidate_owners: Vec::new(),
            }),
        }
    }
}

impl WatchEngine {
    fn new(
        snapshot: RuntimeSnapshot,
        owners: Vec<MaterializedOwner>,
        signature: Vec<u8>,
        debounce: Duration,
    ) -> Self {
        Self {
            runtime_root: None,
            snapshot,
            owners: owners
                .into_iter()
                .map(|owner| (owner.runtime_path.clone(), owner))
                .collect(),
            blocked_paths: BTreeSet::new(),
            signature,
            debounce,
            pending: false,
            blocked_recheck_pending: false,
            deadline: None,
            rebuilds: 0,
        }
    }

    fn with_runtime_root(mut self, runtime_root: String) -> Self {
        self.runtime_root = Some(runtime_root);
        self
    }

    #[cfg(test)]
    fn snapshot(&self) -> &RuntimeSnapshot {
        &self.snapshot
    }

    #[cfg(test)]
    fn owners(&self) -> &BTreeMap<String, MaterializedOwner> {
        &self.owners
    }

    #[cfg(test)]
    const fn pending(&self) -> bool {
        self.pending
    }

    #[cfg(test)]
    fn blocked_paths(&self) -> Vec<String> {
        self.blocked_paths.iter().cloned().collect()
    }

    fn tick<O>(&mut self, now: Duration, operations: &mut O) -> TickDisposition
    where
        O: WatchOperations,
    {
        let mut events = Vec::new();
        let current = match operations.capture() {
            Ok(current) => current,
            Err(error) => {
                events.push(self.error_event(error.context(), true));
                return TickDisposition::Continue(events);
            }
        };
        let changes = diff_snapshots(&self.snapshot, &current);
        self.snapshot = current;
        for change in changes {
            let owner = self.owners.get(&change.path).cloned();
            let decision = operations.decide(&change, owner.as_ref());
            self.install_decision(&decision);
            events.push(self.decision_event(&decision));
        }

        let next_signature = match operations.signature() {
            Ok(signature) => signature,
            Err(error) => {
                events.push(self.error_event(error.context(), false));
                return TickDisposition::Continue(events);
            }
        };
        if next_signature != self.signature {
            self.signature = next_signature;
            self.pending = true;
            self.blocked_recheck_pending = true;
            self.deadline = Some(now.saturating_add(self.debounce));
        }
        if !self.pending || self.deadline.is_some_and(|deadline| now < deadline) {
            return TickDisposition::Continue(events);
        }

        if self.blocked_recheck_pending {
            let paths = self.blocked_paths.iter().cloned().collect::<Vec<_>>();
            operations.begin_recheck();
            for path in paths {
                if !self.snapshot.contains_key(&path) {
                    self.blocked_paths.remove(&path);
                    continue;
                }
                let owner = self.owners.get(&path).cloned();
                let decision = match operations.recheck(&path, owner.as_ref()) {
                    Ok(decision) => decision,
                    Err(error) => {
                        events.push(self.error_event(error.context(), false));
                        continue;
                    }
                };
                if decision.status == DecisionStatus::Blocked {
                    continue;
                }
                self.install_decision(&decision);
                events.push(self.decision_event(&decision));
            }
            self.blocked_recheck_pending = false;
        }
        if !self.blocked_paths.is_empty() {
            return TickDisposition::Continue(events);
        }

        match operations.rebuild() {
            Ok(success) => {
                self.rebuilds += 1;
                self.pending = false;
                self.deadline = None;
                self.owners = success
                    .owners
                    .into_iter()
                    .map(|owner| (owner.runtime_path.clone(), owner))
                    .collect();
                events.push(WatchEvent {
                    event_type: WatchEventType::Rebuild,
                    message: None,
                    runtime_root: self.runtime_root.clone(),
                    rebuilds: self.rebuilds,
                    runtime_path: None,
                    source_path: None,
                    change_kind: None,
                    reason: None,
                });
                if let Some(warning) = success.warning {
                    events.push(WatchEvent {
                        event_type: WatchEventType::Warning,
                        message: Some(warning),
                        runtime_root: self.runtime_root.clone(),
                        rebuilds: self.rebuilds,
                        runtime_path: None,
                        source_path: None,
                        change_kind: None,
                        reason: None,
                    });
                }
                match operations.capture() {
                    Ok(snapshot) => self.snapshot = snapshot,
                    Err(error) => events.push(self.error_event(error.context(), true)),
                }
                TickDisposition::Continue(events)
            }
            Err(WatchBuildFailure::Ordinary {
                category,
                candidate_owners: _,
            }) => {
                events.push(self.error_event(&category, false));
                TickDisposition::Continue(events)
            }
            Err(WatchBuildFailure::RollbackFailed { category }) => TickDisposition::Fatal(category),
        }
    }

    fn install_decision(&mut self, decision: &RuntimeDecision) {
        match decision.status {
            DecisionStatus::Blocked => {
                self.blocked_paths.insert(decision.runtime_path.clone());
            }
            DecisionStatus::Applied | DecisionStatus::Noop => {
                self.blocked_paths.remove(&decision.runtime_path);
                if decision.status == DecisionStatus::Applied
                    && decision.change_kind == ChangeKind::Delete
                {
                    self.owners.remove(&decision.runtime_path);
                } else if let Some(mut owner) = decision.owner.clone() {
                    if let Some(source_sha256) = &decision.source_sha256 {
                        owner.source_sha256.clone_from(source_sha256);
                    }
                    self.owners.insert(decision.runtime_path.clone(), owner);
                }
            }
        }
    }

    fn decision_event(&self, decision: &RuntimeDecision) -> WatchEvent {
        WatchEvent {
            event_type: match decision.status {
                DecisionStatus::Applied => WatchEventType::RuntimeJsonApplied,
                DecisionStatus::Noop => WatchEventType::RuntimeJsonNoop,
                DecisionStatus::Blocked => WatchEventType::RuntimeJsonBlocked,
            },
            message: None,
            runtime_root: self.runtime_root.clone(),
            rebuilds: self.rebuilds,
            runtime_path: Some(decision.runtime_path.clone()),
            source_path: decision.source_path.clone(),
            change_kind: Some(decision.change_kind),
            reason: Some(decision.reason.clone()),
        }
    }

    fn error_event(&self, message: &str, include_runtime_root: bool) -> WatchEvent {
        WatchEvent {
            event_type: WatchEventType::Error,
            message: Some(message.to_owned()),
            runtime_root: include_runtime_root
                .then(|| self.runtime_root.clone())
                .flatten(),
            rebuilds: self.rebuilds,
            runtime_path: None,
            source_path: None,
            change_kind: None,
            reason: None,
        }
    }
}

fn normalize_watch_durations(interval_nanos: i64, debounce_nanos: i64) -> (Duration, Duration) {
    let interval = if interval_nanos <= 0 {
        Duration::from_millis(500)
    } else {
        Duration::from_nanos(interval_nanos.unsigned_abs())
    };
    let debounce = if debounce_nanos <= 0 {
        Duration::from_millis(300)
    } else {
        Duration::from_nanos(debounce_nanos.unsigned_abs())
    };
    (interval, debounce)
}

fn metadata_signature_stream(roots: &[PathBuf]) -> Result<Vec<u8>, String> {
    let mut stream = Vec::new();
    for root in roots {
        append_metadata_root(root, root, &mut stream)?;
    }
    Ok(stream)
}

fn append_metadata_root(root: &Path, current: &Path, stream: &mut Vec<u8>) -> Result<(), String> {
    let metadata = fs::symlink_metadata(current)
        .map_err(|error| format!("inspect watch input {}: {error}", current.display()))?;
    if metadata.file_type().is_dir() {
        let mut entries = fs::read_dir(current)
            .map_err(|error| format!("read watch input directory {}: {error}", current.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                format!("read watch input directory {}: {error}", current.display())
            })?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            append_metadata_root(root, &entry.path(), stream)?;
        }
        return Ok(());
    }

    let relative = current
        .strip_prefix(root)
        .map_err(|_| format!("watch input escaped root: {}", current.display()))?;
    let modified = metadata
        .modified()
        .map_err(|error| format!("read watch input mtime {}: {error}", current.display()))?;
    let modified = match modified.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(duration) => i128::try_from(duration.as_nanos()),
        Err(error) => i128::try_from(error.duration().as_nanos()).map(|nanos| -nanos),
    }
    .map_err(|_| {
        format!(
            "watch input mtime is outside the signed nanosecond range: {}",
            current.display()
        )
    })?;
    let relative = relative
        .to_str()
        .ok_or_else(|| format!("watch input path is not UTF-8: {}", current.display()))?
        .replace(std::path::MAIN_SEPARATOR, "/");
    let line = format!(
        "{}/{}|{}|{}\n",
        root.display(),
        relative,
        metadata.len(),
        modified
    );
    stream.extend_from_slice(line.as_bytes());
    Ok(())
}

fn diff_snapshots(before: &RuntimeSnapshot, after: &RuntimeSnapshot) -> Vec<RuntimeChange> {
    let paths = before
        .keys()
        .chain(after.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    paths
        .into_iter()
        .filter_map(|path| match (before.get(&path), after.get(&path)) {
            (None, Some(current)) => Some(RuntimeChange {
                kind: ChangeKind::Create,
                path,
                before_sha256: None,
                after: Some(current.clone()),
            }),
            (Some(previous), None) => Some(RuntimeChange {
                kind: ChangeKind::Delete,
                path,
                before_sha256: Some(previous.sha256.clone()),
                after: None,
            }),
            (Some(previous), Some(current)) if previous.sha256 != current.sha256 => {
                Some(RuntimeChange {
                    kind: ChangeKind::Modify,
                    path,
                    before_sha256: Some(previous.sha256.clone()),
                    after: Some(current.clone()),
                })
            }
            _ => None,
        })
        .collect()
}

fn ownerless_decision(change: &RuntimeChange, class: OwnerlessClass) -> RuntimeDecision {
    let (status, reason) = if change.kind == ChangeKind::Delete && change.after.is_none() {
        (DecisionStatus::Noop, "ownerless_runtime_removed")
    } else {
        match class {
            OwnerlessClass::AppOwnedPreserve => {
                (DecisionStatus::Noop, "app_owned_runtime_preserved")
            }
            OwnerlessClass::AcceptedStoreJson { .. } => {
                (DecisionStatus::Blocked, "owner_not_found")
            }
            OwnerlessClass::Other => (DecisionStatus::Blocked, "owner_not_found"),
        }
    };
    RuntimeDecision {
        status,
        runtime_path: change.path.clone(),
        source_path: None,
        source_sha256: None,
        change_kind: change.kind,
        reason: reason.to_owned(),
        owner: None,
    }
}

fn emit_watch_event(sender: &SyncSender<WatchEvent>, event: WatchEvent) -> bool {
    match sender.try_send(event) {
        Ok(()) => true,
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
    }
}

fn emit_runtime_decision(sender: &SyncSender<WatchEvent>, event: WatchEvent) -> Result<(), ()> {
    sender.send(event).map_err(|_| ())
}

impl WatchEvent {
    fn start() -> Self {
        Self {
            event_type: WatchEventType::Start,
            message: None,
            runtime_root: None,
            rebuilds: 0,
            runtime_path: None,
            source_path: None,
            change_kind: None,
            reason: None,
        }
    }

    fn stop(rebuilds: usize) -> Self {
        Self {
            event_type: WatchEventType::Stop,
            message: None,
            runtime_root: None,
            rebuilds,
            runtime_path: None,
            source_path: None,
            change_kind: None,
            reason: None,
        }
    }

    fn is_runtime_decision(&self) -> bool {
        matches!(
            self.event_type,
            WatchEventType::RuntimeJsonApplied
                | WatchEventType::RuntimeJsonNoop
                | WatchEventType::RuntimeJsonBlocked
        )
    }
}

fn capture_runtime_with_hook<H>(
    runtime_root: &Path,
    hook: &mut H,
) -> Result<RuntimeSnapshot, WatchFailure>
where
    H: FnMut(CaptureHookPoint, &Path),
{
    let before = std::fs::symlink_metadata(runtime_root)
        .map(Metadata::from_just_metadata)
        .map_err(|error| capture_failure(format!("inspect runtime root: {error}")))?;
    let root_identity = Identity::capture(&before, IdentityKind::Directory)
        .map_err(|error| capture_failure(format!("runtime root: {error}")))?;
    let directory = Dir::open_ambient_dir(runtime_root, ambient_authority())
        .map_err(|error| capture_failure(format!("open runtime root: {error}")))?;
    let opened = directory
        .dir_metadata()
        .map_err(|error| capture_failure(format!("inspect runtime root handle: {error}")))?;
    root_identity
        .verify(&opened, IdentityKind::Directory)
        .map_err(|error| capture_failure(format!("runtime root handle: {error}")))?;
    verify_ambient_root(runtime_root, &directory, root_identity)?;

    let mut snapshot = BTreeMap::new();
    scan_runtime_directory(&directory, Path::new(""), &mut snapshot, hook)?;
    verify_ambient_root(runtime_root, &directory, root_identity)?;
    Ok(snapshot)
}

fn scan_runtime_directory<H>(
    directory: &Dir,
    relative_parent: &Path,
    snapshot: &mut RuntimeSnapshot,
    hook: &mut H,
) -> Result<(), WatchFailure>
where
    H: FnMut(CaptureHookPoint, &Path),
{
    let entries = directory
        .entries()
        .map_err(|error| capture_failure(format!("list runtime directory: {error}")))?;
    let mut entries = entries
        .map(|entry| {
            entry
                .map(|entry| (entry.file_name(), entry))
                .map_err(|error| capture_failure(format!("read runtime entry: {error}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by(|left, right| os_bytes(&left.0).cmp(os_bytes(&right.0)));

    for (name, entry) in entries {
        let segment = name
            .to_str()
            .ok_or_else(|| capture_failure("runtime path contains a non-UTF-8 segment"))?;
        if segment.is_empty()
            || matches!(segment, "." | "..")
            || segment.contains(['/', '\\', '\0'])
        {
            return Err(capture_failure("runtime path contains an unsafe segment"));
        }
        let relative = relative_parent.join(segment);
        let pre = directory.symlink_metadata(&name).map_err(|error| {
            capture_failure(format!("inspect runtime {}: {error}", relative.display()))
        })?;
        if pre.is_symlink() {
            return Err(capture_failure(format!(
                "runtime contains symlink: {}",
                relative.display()
            )));
        }
        if pre.is_dir() {
            hook(CaptureHookPoint::AfterDirectoryPreflight, &relative);
            let child = entry.open_dir().map_err(|error| {
                capture_failure(format!(
                    "open runtime directory {}: {error}",
                    relative.display()
                ))
            })?;
            let opened = child.dir_metadata().map_err(|error| {
                capture_failure(format!(
                    "inspect runtime directory handle {}: {error}",
                    relative.display()
                ))
            })?;
            ensure_same_metadata(&pre, &opened).map_err(|reason| {
                capture_failure(format!("runtime directory {} {reason}", relative.display()))
            })?;
            scan_runtime_directory(&child, &relative, snapshot, hook)?;
            let post_handle = child.dir_metadata().map_err(|error| {
                capture_failure(format!(
                    "reinspect runtime directory {}: {error}",
                    relative.display()
                ))
            })?;
            let post_path = directory.symlink_metadata(&name).map_err(|error| {
                capture_failure(format!(
                    "reinspect runtime path {}: {error}",
                    relative.display()
                ))
            })?;
            ensure_same_metadata(&pre, &post_handle).map_err(|reason| {
                capture_failure(format!(
                    "runtime directory handle {} {reason}",
                    relative.display()
                ))
            })?;
            ensure_same_metadata(&pre, &post_path).map_err(|reason| {
                capture_failure(format!(
                    "runtime directory path {} {reason}",
                    relative.display()
                ))
            })?;
            continue;
        }
        if !pre.is_file() {
            return Err(capture_failure(format!(
                "runtime contains non-regular file: {}",
                relative.display()
            )));
        }
        let relative_string = relative
            .to_str()
            .ok_or_else(|| capture_failure("runtime path is not UTF-8"))?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if !valid_runtime_json_path(&relative_string) {
            if relative_string.to_lowercase().ends_with(".json") {
                return Err(capture_failure(format!(
                    "runtime contains unsafe JSON path: {relative_string}"
                )));
            }
            continue;
        }
        hook(CaptureHookPoint::AfterFilePreflight, &relative);
        let mut opened = entry.open().map_err(|error| {
            capture_failure(format!("open runtime JSON {}: {error}", relative.display()))
        })?;
        let opened_metadata = opened.metadata().map_err(|error| {
            capture_failure(format!(
                "inspect runtime JSON handle {}: {error}",
                relative.display()
            ))
        })?;
        ensure_same_metadata(&pre, &opened_metadata).map_err(|reason| {
            capture_failure(format!("runtime JSON {} {reason}", relative.display()))
        })?;
        let mut bytes = Vec::new();
        opened.read_to_end(&mut bytes).map_err(|error| {
            capture_failure(format!("read runtime JSON {}: {error}", relative.display()))
        })?;
        let post_handle = opened.metadata().map_err(|error| {
            capture_failure(format!(
                "reinspect runtime JSON handle {}: {error}",
                relative.display()
            ))
        })?;
        let post_path = directory.symlink_metadata(&name).map_err(|error| {
            capture_failure(format!(
                "reinspect runtime JSON path {}: {error}",
                relative.display()
            ))
        })?;
        ensure_same_metadata(&pre, &post_handle).map_err(|reason| {
            capture_failure(format!(
                "runtime JSON handle {} {reason}",
                relative.display()
            ))
        })?;
        ensure_same_metadata(&pre, &post_path).map_err(|reason| {
            capture_failure(format!("runtime JSON path {} {reason}", relative.display()))
        })?;
        snapshot.insert(
            relative_string.clone(),
            RuntimeJsonFile::new(relative_string, bytes),
        );
    }
    Ok(())
}

fn verify_ambient_root(
    path: &Path,
    directory: &Dir,
    identity: Identity,
) -> Result<(), WatchFailure> {
    let path_metadata = std::fs::symlink_metadata(path)
        .map(Metadata::from_just_metadata)
        .map_err(|error| capture_failure(format!("reinspect runtime root path: {error}")))?;
    identity
        .verify(&path_metadata, IdentityKind::Directory)
        .map_err(|error| capture_failure(format!("runtime root path: {error}")))?;
    let handle_metadata = directory
        .dir_metadata()
        .map_err(|error| capture_failure(format!("reinspect runtime root handle: {error}")))?;
    identity
        .verify(&handle_metadata, IdentityKind::Directory)
        .map_err(|error| capture_failure(format!("runtime root handle: {error}")))
}

fn capture_failure(context: impl Into<String>) -> WatchFailure {
    WatchFailure::new("dev-watch-runtime-capture-unsafe", context)
}

fn apply_runtime_change_with_hook<H>(
    project_root: &Path,
    change: &RuntimeChange,
    owner: Option<&MaterializedOwner>,
    ownerless_class: OwnerlessClass,
    hook: &mut H,
) -> RuntimeDecision
where
    H: FnMut(SourceHookPoint, &Path),
{
    if !valid_runtime_json_path(&change.path) {
        return blocked(change, None, "runtime_path_invalid");
    }
    if owner.is_none() {
        if change.kind == ChangeKind::Delete && change.after.is_none() {
            return ownerless_decision(change, ownerless_class);
        }
        match ownerless_class {
            OwnerlessClass::AppOwnedPreserve | OwnerlessClass::Other => {
                return ownerless_decision(change, ownerless_class);
            }
            OwnerlessClass::AcceptedStoreJson { source_path } => {
                return apply_ownerless_store_json(project_root, change, &source_path, hook);
            }
        }
    }
    let owner = owner.expect("owner was checked above");
    let mut decision = blocked(change, Some(owner), "runtime_change_invalid");
    if owner.runtime_path != change.path {
        decision.reason = "owner_path_mismatch".to_owned();
        return decision;
    }
    if !valid_owner_source_path(owner) {
        decision.reason = "owner_source_path_invalid".to_owned();
        return decision;
    }
    if !valid_change(change) {
        return decision;
    }
    let runtime_source = match runtime_source_bytes(change) {
        Ok(bytes) => bytes,
        Err(reason) => {
            decision.reason = reason.to_owned();
            return decision;
        }
    };
    let (root, parent, name) = match open_source_parent(project_root, &owner.source_path) {
        Ok(bound) => bound,
        Err(reason) => {
            decision.reason = reason.to_owned();
            return decision;
        }
    };
    let current = match read_source_file(&parent, &name) {
        Ok(current) => current,
        Err(reason) => {
            decision.reason = reason.to_owned();
            return decision;
        }
    };
    if change.kind == ChangeKind::Delete {
        let Some(current) = current else {
            decision.status = DecisionStatus::Noop;
            decision.reason = "source_already_absent".to_owned();
            return decision;
        };
        if !owner.runtime_sync_writable {
            decision.reason = owner_block_reason(owner).to_owned();
            return decision;
        }
        if sha256(&current.bytes) != owner.source_sha256 {
            decision.reason = "source_changed_since_materialization".to_owned();
            return decision;
        }
        hook(
            SourceHookPoint::BeforeDelete,
            &project_root.join(&owner.source_path),
        );
        if verify_bound_parent(&root, &parent).is_err() {
            decision.reason = "owner_source_path_unsafe".to_owned();
            return decision;
        }
        if !source_still_matches(&parent, &name, &current) {
            decision.reason = "source_changed_since_materialization".to_owned();
            return decision;
        }
        if remove_source_transaction(
            &parent,
            &name,
            &current,
            hook,
            &project_root.join(&owner.source_path),
        )
        .is_err()
        {
            decision.reason = "source_delete_failed".to_owned();
            return decision;
        }
        if verify_bound_parent(&root, &parent).is_err()
            || verify_bound_root(project_root, &root).is_err()
        {
            decision.reason = "owner_source_path_unsafe".to_owned();
            return decision;
        }
        decision.status = DecisionStatus::Applied;
        decision.reason = "source_deleted".to_owned();
        return decision;
    }

    let Some(runtime_source) = runtime_source else {
        return decision;
    };
    let Some(current) = current else {
        decision.reason = "source_changed_since_materialization".to_owned();
        return decision;
    };
    if current.bytes == runtime_source {
        decision.status = DecisionStatus::Noop;
        decision.reason = "bytes_equal".to_owned();
        return decision;
    }
    if json_semantically_equal(
        &current.bytes,
        &change.after.as_ref().expect("valid after").bytes,
    ) {
        decision.status = DecisionStatus::Noop;
        decision.reason = "json_semantic_equal".to_owned();
        return decision;
    }
    if !owner.runtime_sync_writable {
        decision.reason = owner_block_reason(owner).to_owned();
        return decision;
    }
    if sha256(&current.bytes) != owner.source_sha256 {
        decision.reason = "source_changed_since_materialization".to_owned();
        return decision;
    }
    let temp = match write_source_temp(&parent, &runtime_source, 0o644) {
        Ok(temp) => temp,
        Err(()) => {
            decision.reason = "source_write_failed".to_owned();
            return decision;
        }
    };
    hook(
        SourceHookPoint::BeforeReplace,
        &project_root.join(&owner.source_path),
    );
    if verify_bound_parent(&root, &parent).is_err() {
        cleanup_temp(&parent, &temp);
        decision.reason = "owner_source_path_unsafe".to_owned();
        return decision;
    }
    if !source_still_matches(&parent, &name, &current) {
        cleanup_temp(&parent, &temp);
        decision.reason = "source_changed_since_materialization".to_owned();
        return decision;
    }
    if replace_source_transaction(
        &parent,
        &name,
        &temp,
        &current,
        &runtime_source,
        hook,
        &project_root.join(&owner.source_path),
    )
    .is_err()
    {
        cleanup_temp(&parent, &temp);
        decision.reason = "source_write_failed".to_owned();
        return decision;
    }
    if verify_bound_parent(&root, &parent).is_err()
        || verify_bound_root(project_root, &root).is_err()
    {
        decision.reason = "owner_source_path_unsafe".to_owned();
        return decision;
    }
    let source_sha256 = sha256(&runtime_source);
    decision.status = DecisionStatus::Applied;
    decision.reason = "source_updated".to_owned();
    decision.source_sha256 = Some(source_sha256.clone());
    if let Some(owner) = decision.owner.as_mut() {
        owner.source_sha256 = source_sha256;
    }
    decision
}

fn apply_ownerless_store_json<H>(
    project_root: &Path,
    change: &RuntimeChange,
    source_path: &str,
    hook: &mut H,
) -> RuntimeDecision
where
    H: FnMut(SourceHookPoint, &Path),
{
    let owner = MaterializedOwner {
        runtime_path: change.path.clone(),
        layer: crate::composition::plan::OwnerLayer::Stores,
        source_path: source_path.to_owned(),
        source_sha256: String::new(),
        source_mode: 0o644,
        runtime_sync_writable: true,
        blocked_reason: None,
    };
    let mut decision = blocked(change, Some(&owner), "runtime_change_invalid");
    if !valid_source_path(source_path) || !valid_change(change) || change.kind == ChangeKind::Delete
    {
        decision.reason = if !valid_source_path(source_path) {
            "owner_source_path_invalid"
        } else {
            "change_kind_invalid"
        }
        .to_owned();
        return decision;
    }
    let runtime_source = match runtime_source_bytes(change) {
        Ok(Some(bytes)) => bytes,
        Ok(None) | Err(_) => {
            decision.reason = "runtime_json_invalid".to_owned();
            return decision;
        }
    };
    let (root, parent, name) = match open_source_parent(project_root, source_path) {
        Ok(bound) => bound,
        Err(reason) => {
            decision.reason = reason.to_owned();
            return decision;
        }
    };
    match read_source_file(&parent, &name) {
        Ok(Some(current)) => {
            let current_sha = sha256(&current.bytes);
            decision.source_sha256 = Some(current_sha.clone());
            if let Some(owner) = decision.owner.as_mut() {
                owner.source_sha256 = current_sha;
            }
            if current.bytes == runtime_source {
                decision.status = DecisionStatus::Noop;
                decision.reason = "bytes_equal".to_owned();
            } else if json_semantically_equal(
                &current.bytes,
                &change.after.as_ref().expect("valid after").bytes,
            ) {
                decision.status = DecisionStatus::Noop;
                decision.reason = "json_semantic_equal".to_owned();
            } else {
                decision.reason = "source_changed_since_materialization".to_owned();
            }
            decision
        }
        Ok(None) => {
            let temp = match write_source_temp(&parent, &runtime_source, 0o644) {
                Ok(temp) => temp,
                Err(()) => {
                    decision.reason = "source_write_failed".to_owned();
                    return decision;
                }
            };
            hook(
                SourceHookPoint::BeforeCreate,
                &project_root.join(source_path),
            );
            if verify_bound_parent(&root, &parent).is_err() {
                cleanup_temp(&parent, &temp);
                decision.reason = "owner_source_path_unsafe".to_owned();
                return decision;
            }
            if parent.symlink_metadata(&name).is_ok() {
                cleanup_temp(&parent, &temp);
                decision.reason = "source_changed_since_materialization".to_owned();
                return decision;
            }
            let staged = match read_source_file(&parent, &temp.name) {
                Ok(Some(staged))
                    if staged.identity == temp.identity
                        && staged.bytes == runtime_source
                        && staged.physical_mode == 0o644 =>
                {
                    staged
                }
                _ => {
                    cleanup_temp(&parent, &temp);
                    decision.reason = "source_write_failed".to_owned();
                    return decision;
                }
            };
            if rename_noreplace_between(&parent, Path::new(&temp.name), &parent, Path::new(&name))
                .is_err()
            {
                cleanup_temp(&parent, &temp);
                decision.reason = "source_changed_since_materialization".to_owned();
                return decision;
            }
            hook(
                SourceHookPoint::AfterCreateRenameBeforeVerify,
                &project_root.join(source_path),
            );
            let installed = match read_source_file(&parent, &name) {
                Ok(Some(installed))
                    if installed.identity == staged.identity
                        && installed.bytes == runtime_source
                        && installed.physical_mode == 0o644 =>
                {
                    installed
                }
                _ => {
                    decision.reason = "source_write_failed".to_owned();
                    return decision;
                }
            };
            if installed.bytes != runtime_source {
                decision.reason = "source_write_failed".to_owned();
                return decision;
            }
            if verify_bound_parent(&root, &parent).is_err()
                || verify_bound_root(project_root, &root).is_err()
            {
                decision.reason = "owner_source_path_unsafe".to_owned();
                return decision;
            }
            let source_sha = sha256(&runtime_source);
            decision.status = DecisionStatus::Applied;
            decision.reason = "source_created".to_owned();
            decision.source_sha256 = Some(source_sha.clone());
            if let Some(owner) = decision.owner.as_mut() {
                owner.source_sha256 = source_sha;
            }
            decision
        }
        Err(reason) => {
            decision.reason = reason.to_owned();
            decision
        }
    }
}

struct BoundRoot {
    directory: Dir,
    identity: Identity,
}

struct BoundSourceParent {
    directory: Dir,
    relative: PathBuf,
    identity: Identity,
    component_identities: Vec<(PathBuf, Identity)>,
}

impl std::ops::Deref for BoundSourceParent {
    type Target = Dir;

    fn deref(&self) -> &Self::Target {
        &self.directory
    }
}

struct ObservedSource {
    identity: Identity,
    bytes: Vec<u8>,
    physical_mode: u32,
}

struct SourceTemp {
    name: OsString,
    identity: Identity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SourceTransactionOutcome {
    Committed,
    CommittedCleanupRetained,
}

fn open_source_parent(
    project_root: &Path,
    source_path: &str,
) -> Result<(BoundRoot, BoundSourceParent, OsString), &'static str> {
    let relative = Path::new(source_path);
    let parent = relative.parent().ok_or("owner_source_path_invalid")?;
    let name = relative
        .file_name()
        .ok_or("owner_source_path_invalid")?
        .to_os_string();
    let before = std::fs::symlink_metadata(project_root)
        .map(Metadata::from_just_metadata)
        .map_err(|_| "project_root_invalid")?;
    let identity =
        Identity::capture(&before, IdentityKind::Directory).map_err(|_| "project_root_invalid")?;
    let directory = Dir::open_ambient_dir(project_root, ambient_authority())
        .map_err(|_| "project_root_invalid")?;
    let root = BoundRoot {
        directory,
        identity,
    };
    verify_bound_root(project_root, &root).map_err(|_| "project_root_invalid")?;
    let mut component_identities = Vec::new();
    let mut component_path = PathBuf::new();
    for component in parent.components() {
        component_path.push(component.as_os_str());
        let metadata = root
            .directory
            .symlink_metadata(&component_path)
            .map_err(|_| "owner_source_path_unsafe")?;
        let identity = Identity::capture(&metadata, IdentityKind::Directory)
            .map_err(|_| "owner_source_path_unsafe")?;
        component_identities.push((component_path.clone(), identity));
    }
    let parent_before = root
        .directory
        .symlink_metadata(parent)
        .map_err(|_| "owner_source_path_unsafe")?;
    let parent_identity = Identity::capture(&parent_before, IdentityKind::Directory)
        .map_err(|_| "owner_source_path_unsafe")?;
    let parent_directory =
        open_capability_directory(&root.directory, parent, "runtime JSON source")
            .map_err(|_| "owner_source_path_unsafe")?;
    let parent = BoundSourceParent {
        directory: parent_directory,
        relative: parent.to_path_buf(),
        identity: parent_identity,
        component_identities,
    };
    verify_bound_parent(&root, &parent).map_err(|_| "owner_source_path_unsafe")?;
    verify_bound_root(project_root, &root).map_err(|_| "owner_source_path_unsafe")?;
    Ok((root, parent, name))
}

fn verify_bound_parent(root: &BoundRoot, parent: &BoundSourceParent) -> Result<(), ()> {
    for (relative, identity) in &parent.component_identities {
        let metadata = root.directory.symlink_metadata(relative).map_err(|_| ())?;
        identity
            .verify(&metadata, IdentityKind::Directory)
            .map_err(|_| ())?;
    }
    let path = root
        .directory
        .symlink_metadata(&parent.relative)
        .map_err(|_| ())?;
    parent
        .identity
        .verify(&path, IdentityKind::Directory)
        .map_err(|_| ())?;
    let handle = parent.directory.dir_metadata().map_err(|_| ())?;
    parent
        .identity
        .verify(&handle, IdentityKind::Directory)
        .map_err(|_| ())
}

fn verify_bound_root(project_root: &Path, root: &BoundRoot) -> Result<(), ()> {
    let path = std::fs::symlink_metadata(project_root)
        .map(Metadata::from_just_metadata)
        .map_err(|_| ())?;
    root.identity
        .verify(&path, IdentityKind::Directory)
        .map_err(|_| ())?;
    let handle = root.directory.dir_metadata().map_err(|_| ())?;
    root.identity
        .verify(&handle, IdentityKind::Directory)
        .map_err(|_| ())
}

fn read_source_file(parent: &Dir, name: &OsStr) -> Result<Option<ObservedSource>, &'static str> {
    let pre = match parent.symlink_metadata(name) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("source_read_failed"),
    };
    let identity =
        Identity::capture(&pre, IdentityKind::File).map_err(|_| "owner_source_path_unsafe")?;
    let mut opened = parent.open(name).map_err(|_| "source_read_failed")?;
    let opened_metadata = opened.metadata().map_err(|_| "source_read_failed")?;
    identity
        .verify(&opened_metadata, IdentityKind::File)
        .map_err(|_| "source_changed_since_materialization")?;
    let mut bytes = Vec::new();
    opened
        .read_to_end(&mut bytes)
        .map_err(|_| "source_read_failed")?;
    let post_handle = opened.metadata().map_err(|_| "source_read_failed")?;
    let post_path = parent
        .symlink_metadata(name)
        .map_err(|_| "source_changed_since_materialization")?;
    identity
        .verify(&post_handle, IdentityKind::File)
        .and_then(|()| identity.verify(&post_path, IdentityKind::File))
        .map_err(|_| "source_changed_since_materialization")?;
    Ok(Some(ObservedSource {
        identity,
        bytes,
        physical_mode: pre.permissions().mode() & 0o7777,
    }))
}

fn source_still_matches(parent: &Dir, name: &OsStr, expected: &ObservedSource) -> bool {
    matches!(
        read_source_file(parent, name),
        Ok(Some(current))
            if current.identity == expected.identity && current.bytes == expected.bytes
    )
}

fn write_source_temp(parent: &Dir, bytes: &[u8], mode: u32) -> Result<SourceTemp, ()> {
    for _ in 0..32 {
        let name = random_sibling(".runtime-json-stage-")?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(mode);
        let mut file = match parent.open_with(&name, &options) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(()),
        };
        let identity = file.metadata().map_err(|_| ()).and_then(|metadata| {
            Identity::capture(&metadata, IdentityKind::File).map_err(|_| ())
        })?;
        let temp = SourceTemp { name, identity };
        if file.write_all(bytes).is_err()
            || file.set_permissions(Permissions::from_mode(mode)).is_err()
            || file.sync_all().is_err()
        {
            drop(file);
            cleanup_temp(parent, &temp);
            return Err(());
        }
        drop(file);
        let sealed = read_source_file(parent, &temp.name)
            .map_err(|_| ())?
            .ok_or(())?;
        if sealed.identity != temp.identity || sealed.bytes != bytes || sealed.physical_mode != mode
        {
            cleanup_temp(parent, &temp);
            return Err(());
        }
        return Ok(temp);
    }
    Err(())
}

fn replace_source_transaction<H>(
    parent: &Dir,
    name: &OsStr,
    temp: &SourceTemp,
    expected: &ObservedSource,
    intended: &[u8],
    hook: &mut H,
    target_path: &Path,
) -> Result<SourceTransactionOutcome, ()>
where
    H: FnMut(SourceHookPoint, &Path),
{
    let staged = read_source_file(parent, &temp.name)
        .map_err(|_| ())?
        .ok_or(())?;
    if staged.identity != temp.identity || staged.bytes != intended || staged.physical_mode != 0o644
    {
        return Err(());
    }
    let recovery = random_sibling(".runtime-json-prior-")?;
    rename_noreplace_between(parent, Path::new(name), parent, Path::new(&recovery))
        .map_err(|_| ())?;
    hook(SourceHookPoint::AfterReplacementPriorMove, target_path);
    let moved = match read_source_file(parent, &recovery) {
        Ok(Some(moved)) if moved.identity == expected.identity && moved.bytes == expected.bytes => {
            moved
        }
        _ => {
            let _ = rename_noreplace_between(parent, Path::new(&recovery), parent, Path::new(name));
            return Err(());
        }
    };
    if rename_noreplace_between(parent, Path::new(&temp.name), parent, Path::new(name)).is_err() {
        let _ = rename_noreplace_between(parent, Path::new(&recovery), parent, Path::new(name));
        return Err(());
    }
    hook(SourceHookPoint::AfterReplacementInstall, target_path);
    let installed = read_source_file(parent, name).map_err(|_| ())?.ok_or(())?;
    if installed.identity != staged.identity
        || installed.bytes != intended
        || installed.physical_mode != 0o644
    {
        return Err(());
    }
    let current_recovery = read_source_file(parent, &recovery)
        .map_err(|_| ())?
        .ok_or(())?;
    if current_recovery.identity != moved.identity || current_recovery.bytes != moved.bytes {
        return Err(());
    }
    hook(SourceHookPoint::BeforeReplacementPriorCleanup, target_path);
    Ok(match parent.remove_file(&recovery) {
        Ok(()) => SourceTransactionOutcome::Committed,
        Err(_) => SourceTransactionOutcome::CommittedCleanupRetained,
    })
}

fn remove_source_transaction<H>(
    parent: &Dir,
    name: &OsStr,
    expected: &ObservedSource,
    hook: &mut H,
    target_path: &Path,
) -> Result<SourceTransactionOutcome, ()>
where
    H: FnMut(SourceHookPoint, &Path),
{
    let recovery = random_sibling(".runtime-json-delete-")?;
    rename_noreplace_between(parent, Path::new(name), parent, Path::new(&recovery))
        .map_err(|_| ())?;
    hook(SourceHookPoint::AfterDeleteMove, target_path);
    let moved = read_source_file(parent, &recovery)
        .map_err(|_| ())?
        .ok_or(())?;
    if moved.identity != expected.identity || moved.bytes != expected.bytes {
        let _ = rename_noreplace_between(parent, Path::new(&recovery), parent, Path::new(name));
        return Err(());
    }
    if parent.symlink_metadata(name).is_ok() {
        return Err(());
    }
    hook(SourceHookPoint::BeforeDeleteRecoveryCleanup, target_path);
    Ok(match parent.remove_file(&recovery) {
        Ok(()) => SourceTransactionOutcome::Committed,
        Err(_) => SourceTransactionOutcome::CommittedCleanupRetained,
    })
}

fn cleanup_temp(parent: &Dir, temp: &SourceTemp) {
    if parent.symlink_metadata(&temp.name).is_ok_and(|metadata| {
        temp.identity
            .verify_object(&metadata, IdentityKind::File)
            .is_ok()
    }) {
        let _ = parent.remove_file(&temp.name);
    }
}

fn random_sibling(prefix: &str) -> Result<OsString, ()> {
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| ())?;
    let suffix = random
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(OsString::from(format!("{prefix}{suffix}")))
}

fn runtime_source_bytes(change: &RuntimeChange) -> Result<Option<Vec<u8>>, &'static str> {
    if change.kind == ChangeKind::Delete {
        return Ok(None);
    }
    let after = change.after.as_ref().ok_or("runtime_change_invalid")?;
    if after.path != change.path || after.sha256 != sha256(&after.bytes) {
        return Err("runtime_change_invalid");
    }
    StrictJsonParser::parse(&after.bytes).map_err(|_| "runtime_json_invalid")?;
    Ok(Some(
        strip_generated_header(&after.bytes)
            .map_err(|_| "runtime_json_invalid")?
            .to_vec(),
    ))
}

fn valid_change(change: &RuntimeChange) -> bool {
    match change.kind {
        ChangeKind::Create | ChangeKind::Modify => change
            .after
            .as_ref()
            .is_some_and(|after| after.path == change.path && after.sha256 == sha256(&after.bytes)),
        ChangeKind::Delete => change.after.is_none(),
    }
}

fn valid_runtime_json_path(path: &str) -> bool {
    valid_relative_path(path)
        && path.ends_with(".json")
        && path.split('/').count() >= 2
        && path
            .split('/')
            .next()
            .is_some_and(|root| ALLOWED_ROOTS.contains(&root))
}

fn valid_source_path(path: &str) -> bool {
    valid_relative_path(path) && path.split('/').count() >= 2
}

fn valid_owner_source_path(owner: &MaterializedOwner) -> bool {
    if !valid_runtime_json_path(&owner.runtime_path) || !valid_source_path(&owner.source_path) {
        return false;
    }
    match owner.layer {
        crate::composition::plan::OwnerLayer::Src => {
            owner.source_path == format!("src/{}", owner.runtime_path)
        }
        crate::composition::plan::OwnerLayer::Overlays => {
            owner.source_path == format!("overlays/{}", owner.runtime_path)
        }
        crate::composition::plan::OwnerLayer::Stores => {
            let segments = owner.source_path.split('/').collect::<Vec<_>>();
            segments.len() >= 3
                && segments[0] == "stores"
                && is_safe_ascii_segment(segments[1])
                && segments[2..].join("/") == owner.runtime_path
        }
    }
}

fn is_safe_ascii_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains(['\\', '\0', '\n'])
        && path.split('/').all(|segment| {
            !segment.is_empty() && !matches!(segment, "." | "..") && !segment.starts_with('.')
        })
}

fn blocked(
    change: &RuntimeChange,
    owner: Option<&MaterializedOwner>,
    reason: &str,
) -> RuntimeDecision {
    RuntimeDecision {
        status: DecisionStatus::Blocked,
        runtime_path: change.path.clone(),
        source_path: owner.map(|owner| owner.source_path.clone()),
        source_sha256: None,
        change_kind: change.kind,
        reason: reason.to_owned(),
        owner: owner.cloned(),
    }
}

fn owner_block_reason(owner: &MaterializedOwner) -> &str {
    owner
        .blocked_reason
        .as_deref()
        .unwrap_or("owner_not_writable")
}

#[cfg(unix)]
fn os_bytes(value: &OsStr) -> &[u8] {
    use std::os::unix::ffi::OsStrExt as _;
    value.as_bytes()
}

fn json_semantically_equal(left: &[u8], right: &[u8]) -> bool {
    match (
        StrictJsonParser::parse(left),
        StrictJsonParser::parse(right),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum StrictJson {
    Null,
    Bool(bool),
    String(String),
    Number(CanonicalNumber),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CanonicalNumber {
    negative: bool,
    digits: String,
    power: SignedDecimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SignedDecimal {
    negative: bool,
    magnitude: String,
}

impl SignedDecimal {
    fn parse(raw: &str) -> Result<Self, ()> {
        let (negative, digits) = raw
            .strip_prefix('-')
            .map_or_else(|| (false, raw), |digits| (true, digits));
        let digits = digits.strip_prefix('+').unwrap_or(digits);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(());
        }
        let magnitude = digits.trim_start_matches('0');
        Ok(Self {
            negative: negative && !magnitude.is_empty(),
            magnitude: if magnitude.is_empty() {
                "0".to_owned()
            } else {
                magnitude.to_owned()
            },
        })
    }

    fn add_small(mut self, value: i128) -> Self {
        if value == 0 {
            return self;
        }
        let other = Self {
            negative: value.is_negative(),
            magnitude: value.unsigned_abs().to_string(),
        };
        if self.negative == other.negative {
            self.magnitude = add_decimal(&self.magnitude, &other.magnitude);
        } else {
            match compare_decimal(&self.magnitude, &other.magnitude) {
                std::cmp::Ordering::Greater => {
                    self.magnitude = subtract_decimal(&self.magnitude, &other.magnitude);
                }
                std::cmp::Ordering::Less => {
                    self.magnitude = subtract_decimal(&other.magnitude, &self.magnitude);
                    self.negative = other.negative;
                }
                std::cmp::Ordering::Equal => {
                    self.magnitude = "0".to_owned();
                    self.negative = false;
                }
            }
        }
        if self.magnitude == "0" {
            self.negative = false;
        }
        self
    }
}

struct StrictJsonParser<'a> {
    input: &'a [u8],
    offset: usize,
}

impl<'a> StrictJsonParser<'a> {
    fn parse(input: &'a [u8]) -> Result<StrictJson, ()> {
        let body = strip_generated_header(input)?;
        let mut parser = Self {
            input: body,
            offset: 0,
        };
        parser.skip_space();
        let value = parser.value()?;
        parser.skip_space();
        if parser.offset != parser.input.len() {
            return Err(());
        }
        Ok(value)
    }

    fn value(&mut self) -> Result<StrictJson, ()> {
        self.skip_space();
        match self.input.get(self.offset).copied() {
            Some(b'n') => self.keyword(b"null", StrictJson::Null),
            Some(b't') => self.keyword(b"true", StrictJson::Bool(true)),
            Some(b'f') => self.keyword(b"false", StrictJson::Bool(false)),
            Some(b'"') => self.string().map(StrictJson::String),
            Some(b'[') => self.array(),
            Some(b'{') => self.object(),
            Some(b'-' | b'0'..=b'9') => self.number().map(StrictJson::Number),
            _ => Err(()),
        }
    }

    fn keyword(&mut self, keyword: &[u8], value: StrictJson) -> Result<StrictJson, ()> {
        if self.input.get(self.offset..self.offset + keyword.len()) == Some(keyword) {
            self.offset += keyword.len();
            Ok(value)
        } else {
            Err(())
        }
    }

    fn string(&mut self) -> Result<String, ()> {
        let start = self.offset;
        self.offset += 1;
        let mut escaped = false;
        while let Some(byte) = self.input.get(self.offset).copied() {
            self.offset += 1;
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                return serde_json::from_slice(&self.input[start..self.offset]).map_err(|_| ());
            } else if byte < 0x20 {
                return Err(());
            }
        }
        Err(())
    }

    fn array(&mut self) -> Result<StrictJson, ()> {
        self.offset += 1;
        self.skip_space();
        let mut values = Vec::new();
        if self.consume(b']') {
            return Ok(StrictJson::Array(values));
        }
        loop {
            values.push(self.value()?);
            self.skip_space();
            if self.consume(b']') {
                return Ok(StrictJson::Array(values));
            }
            if !self.consume(b',') {
                return Err(());
            }
        }
    }

    fn object(&mut self) -> Result<StrictJson, ()> {
        self.offset += 1;
        self.skip_space();
        let mut values = BTreeMap::new();
        if self.consume(b'}') {
            return Ok(StrictJson::Object(values));
        }
        loop {
            self.skip_space();
            let key = self.string()?;
            self.skip_space();
            if !self.consume(b':') {
                return Err(());
            }
            let value = self.value()?;
            if values.insert(key, value).is_some() {
                return Err(());
            }
            self.skip_space();
            if self.consume(b'}') {
                return Ok(StrictJson::Object(values));
            }
            if !self.consume(b',') {
                return Err(());
            }
        }
    }

    fn number(&mut self) -> Result<CanonicalNumber, ()> {
        let start = self.offset;
        self.consume(b'-');
        match self.input.get(self.offset).copied() {
            Some(b'0') => {
                self.offset += 1;
                if self.input.get(self.offset).is_some_and(u8::is_ascii_digit) {
                    return Err(());
                }
            }
            Some(b'1'..=b'9') => {
                self.offset += 1;
                while self.input.get(self.offset).is_some_and(u8::is_ascii_digit) {
                    self.offset += 1;
                }
            }
            _ => return Err(()),
        }
        if self.consume(b'.') {
            let fraction_start = self.offset;
            while self.input.get(self.offset).is_some_and(u8::is_ascii_digit) {
                self.offset += 1;
            }
            if self.offset == fraction_start {
                return Err(());
            }
        }
        if matches!(self.input.get(self.offset), Some(b'e' | b'E')) {
            self.offset += 1;
            if matches!(self.input.get(self.offset), Some(b'+' | b'-')) {
                self.offset += 1;
            }
            let exponent_start = self.offset;
            while self.input.get(self.offset).is_some_and(u8::is_ascii_digit) {
                self.offset += 1;
            }
            if self.offset == exponent_start {
                return Err(());
            }
        }
        canonical_number(std::str::from_utf8(&self.input[start..self.offset]).map_err(|_| ())?)
    }

    fn skip_space(&mut self) {
        while matches!(
            self.input.get(self.offset),
            Some(b' ' | b'\t' | b'\r' | b'\n')
        ) {
            self.offset += 1;
        }
    }

    fn consume(&mut self, byte: u8) -> bool {
        if self.input.get(self.offset) == Some(&byte) {
            self.offset += 1;
            true
        } else {
            false
        }
    }
}

fn canonical_number(raw: &str) -> Result<CanonicalNumber, ()> {
    let (negative, unsigned) = raw
        .strip_prefix('-')
        .map_or_else(|| (false, raw), |value| (true, value));
    let (mantissa, exponent) = unsigned
        .split_once(['e', 'E'])
        .map_or((unsigned, "0"), |(mantissa, exponent)| (mantissa, exponent));
    let (integer, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, ""), |(integer, fraction)| (integer, fraction));
    let combined = format!("{integer}{fraction}");
    let significant = combined.trim_start_matches('0');
    if significant.is_empty() {
        return Ok(CanonicalNumber {
            negative: false,
            digits: "0".to_owned(),
            power: SignedDecimal::parse("0")?,
        });
    }
    let digits = significant.trim_end_matches('0');
    let trailing = significant.len() - digits.len();
    let fraction_len = i128::try_from(fraction.len()).map_err(|_| ())?;
    let trailing = i128::try_from(trailing).map_err(|_| ())?;
    Ok(CanonicalNumber {
        negative,
        digits: digits.to_owned(),
        power: SignedDecimal::parse(exponent)?.add_small(trailing - fraction_len),
    })
}

fn strip_generated_header(input: &[u8]) -> Result<&[u8], ()> {
    let trimmed = trim_ascii_start(input);
    if !trimmed.starts_with(b"/*") {
        return Ok(input);
    }
    let end = trimmed
        .windows(2)
        .position(|window| window == b"*/")
        .ok_or(())?
        + 2;
    let header = &trimmed[..end];
    if !header
        .windows(b"------------------------------------------------------------".len())
        .any(|window| window == b"------------------------------------------------------------")
        || !header
            .windows(b"IMPORTANT: The contents of this file are auto-generated.".len())
            .any(|window| window == b"IMPORTANT: The contents of this file are auto-generated.")
    {
        return Err(());
    }
    let body = trim_ascii_start(&trimmed[end..]);
    if body.is_empty() {
        return Err(());
    }
    Ok(body)
}

fn trim_ascii_start(mut input: &[u8]) -> &[u8] {
    while input
        .first()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
    {
        input = &input[1..];
    }
    input
}

fn compare_decimal(left: &str, right: &str) -> std::cmp::Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

fn add_decimal(left: &str, right: &str) -> String {
    let mut carry = 0_u8;
    let mut result = Vec::with_capacity(left.len().max(right.len()) + 1);
    let mut left = left.bytes().rev();
    let mut right = right.bytes().rev();
    loop {
        let left_digit = left.next().map(|byte| byte - b'0');
        let right_digit = right.next().map(|byte| byte - b'0');
        if left_digit.is_none() && right_digit.is_none() && carry == 0 {
            break;
        }
        let sum = left_digit.unwrap_or(0) + right_digit.unwrap_or(0) + carry;
        result.push(b'0' + sum % 10);
        carry = sum / 10;
    }
    result.reverse();
    String::from_utf8(result).expect("decimal addition emits ASCII")
}

fn subtract_decimal(larger: &str, smaller: &str) -> String {
    let mut borrow = 0_i8;
    let mut result = Vec::with_capacity(larger.len());
    let mut smaller = smaller.bytes().rev();
    for byte in larger.bytes().rev() {
        let mut digit = i8::try_from(byte - b'0').expect("decimal digit") - borrow;
        let other = smaller.next().map_or(0, |value| {
            i8::try_from(value - b'0').expect("decimal digit")
        });
        if digit < other {
            digit += 10;
            borrow = 1;
        } else {
            borrow = 0;
        }
        result.push(b'0' + u8::try_from(digit - other).expect("nonnegative digit"));
    }
    while result.len() > 1 && result.last() == Some(&b'0') {
        result.pop();
    }
    result.reverse();
    String::from_utf8(result).expect("decimal subtraction emits ASCII")
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

const fn is_zero(value: &usize) -> bool {
    *value == 0
}

fn serialize_owner_option<S>(
    owner: &Option<MaterializedOwner>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match owner {
        Some(owner) => OwnerRef(owner).serialize(serializer),
        None => serializer.serialize_none(),
    }
}

struct OwnerRef<'a>(&'a MaterializedOwner);

impl Serialize for OwnerRef<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let owner = self.0;
        let mut state = serializer.serialize_struct(
            "MaterializedOwner",
            if owner.blocked_reason.is_some() { 7 } else { 6 },
        )?;
        state.serialize_field("runtime_path", &owner.runtime_path)?;
        state.serialize_field("layer", owner.layer.as_str())?;
        state.serialize_field("source_path", &owner.source_path)?;
        state.serialize_field("source_sha256", &owner.source_sha256)?;
        state.serialize_field("source_mode", &owner.source_mode)?;
        state.serialize_field("runtime_sync_writable", &owner.runtime_sync_writable)?;
        if let Some(blocked_reason) = &owner.blocked_reason {
            state.serialize_field("blocked_reason", blocked_reason)?;
        }
        state.end()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs::{self, File, FileTimes};
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::mpsc::{self, TryRecvError};
    use std::thread;
    use std::time::{Duration, SystemTime};

    use crate::composition::plan::{MaterializedOwner, OwnerLayer};
    use crate::dev::{DevOptions, GoDuration, prepare};

    use super::{
        CaptureHookPoint, ChangeKind, DecisionStatus, OwnerlessClass, ProductionWatchOperations,
        RuntimeChange, RuntimeDecision, RuntimeJsonFile, SourceHookPoint, TickDisposition,
        WatchBuildFailure, WatchBuildSuccess, WatchEngine, WatchEvent, WatchEventType,
        WatchFailure, WatchOperations, WatchSettings, apply_runtime_change_with_hook,
        capture_runtime_with_hook, diff_snapshots, emit_runtime_decision, emit_watch_event,
        json_semantically_equal, metadata_signature_stream, normalize_watch_durations,
        ownerless_decision, prepare_watch, valid_owner_source_path,
    };

    fn write(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture parent");
        fs::write(&path, bytes).expect("write fixture");
        path
    }

    #[test]
    fn metadata_signature_is_three_root_lexical_metadata_only_stream() {
        let fixture = tempfile::tempdir().expect("create signature fixture");
        let source = fixture.path().join("source");
        let store = fixture.path().join("stores/alpha-store");
        let overlays = fixture.path().join("overlays");
        let source_file = write(&source, "z.txt", b"abc");
        let store_file = write(&store, "templates/product.json", b"{}\n");
        let overlay_file = write(&overlays, "a.patch", b"patch\n");
        fs::create_dir_all(source.join("empty")).expect("create ignored directory");

        let roots = [source.clone(), store.clone(), overlays.clone()];
        let observed = metadata_signature_stream(&roots).expect("metadata signature");
        let expected = [
            metadata_line(&source, "z.txt", &source_file),
            metadata_line(&store, "templates/product.json", &store_file),
            metadata_line(&overlays, "a.patch", &overlay_file),
        ]
        .concat();
        assert_eq!(observed, expected.as_bytes());

        let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        File::options()
            .write(true)
            .open(&source_file)
            .expect("open signature file")
            .set_times(FileTimes::new().set_modified(fixed))
            .expect("set fixed mtime");
        let before_content =
            metadata_signature_stream(&roots).expect("signature before same-metadata content edit");
        fs::write(&source_file, b"xyz").expect("same-size content mutation");
        File::options()
            .write(true)
            .open(&source_file)
            .expect("reopen signature file")
            .set_times(FileTimes::new().set_modified(fixed))
            .expect("restore fixed mtime");
        let after_content =
            metadata_signature_stream(&roots).expect("signature after same-metadata content edit");
        assert_eq!(
            before_content, after_content,
            "content is not signature authority"
        );

        let replacement = source.join("replacement");
        fs::write(&replacement, b"xyz").expect("write same-metadata identity replacement");
        File::options()
            .write(true)
            .open(&replacement)
            .expect("open replacement")
            .set_times(FileTimes::new().set_modified(fixed))
            .expect("set replacement mtime");
        fs::rename(&replacement, &source_file).expect("replace signature identity");
        let after_identity =
            metadata_signature_stream(&roots).expect("signature after same-metadata identity edit");
        assert_eq!(
            after_content, after_identity,
            "identity is not signature authority"
        );

        let before_mode = after_identity;
        fs::set_permissions(&source_file, fs::Permissions::from_mode(0o755))
            .expect("mode-only edit");
        let after_mode = metadata_signature_stream(&roots).expect("signature after mode edit");
        assert_eq!(before_mode, after_mode, "mode is not signature authority");
    }

    #[test]
    fn metadata_signature_preserves_signed_pre_epoch_nanoseconds() {
        let fixture = tempfile::tempdir().expect("create negative mtime fixture");
        let source = fixture.path().join("source");
        let source_file = write(&source, "before.txt", b"x");
        let before_epoch = SystemTime::UNIX_EPOCH
            .checked_sub(Duration::from_nanos(5))
            .expect("construct pre-epoch timestamp");
        if let Err(error) = File::options()
            .write(true)
            .open(&source_file)
            .expect("open negative mtime fixture")
            .set_times(FileTimes::new().set_modified(before_epoch))
        {
            eprintln!("filesystem does not support pre-epoch mtime: {error}");
            return;
        }

        let observed = metadata_signature_stream(std::slice::from_ref(&source))
            .expect("metadata signature preserves signed mtime");
        let expected = format!("{}/before.txt|1|-5\n", source.display());
        assert_eq!(observed, expected.as_bytes());
    }

    #[test]
    fn watch_duration_defaults_are_exact_and_positive_values_are_preserved() {
        assert_eq!(
            normalize_watch_durations(0, -1),
            (Duration::from_millis(500), Duration::from_millis(300))
        );
        assert_eq!(
            normalize_watch_durations(20_000_000, 35_000_000),
            (Duration::from_millis(20), Duration::from_millis(35))
        );
    }

    #[test]
    fn runtime_schema_field_order_omission_enums_and_sorted_diff_are_exact() {
        assert_eq!(
            [
                WatchEventType::Start,
                WatchEventType::Rebuild,
                WatchEventType::Warning,
                WatchEventType::Error,
                WatchEventType::Stop,
                WatchEventType::RuntimeJsonApplied,
                WatchEventType::RuntimeJsonNoop,
                WatchEventType::RuntimeJsonBlocked,
            ]
            .into_iter()
            .map(|event_type| serde_json::to_string(&event_type).expect("serialize event type"))
            .collect::<Vec<_>>(),
            [
                "\"start\"",
                "\"rebuild\"",
                "\"warning\"",
                "\"error\"",
                "\"stop\"",
                "\"runtime-json-applied\"",
                "\"runtime-json-noop\"",
                "\"runtime-json-blocked\"",
            ]
        );
        let before = BTreeMap::from([
            (
                "templates/a.json".to_owned(),
                RuntimeJsonFile::new("templates/a.json", br#"{"a":1}"#.to_vec()),
            ),
            (
                "templates/z.json".to_owned(),
                RuntimeJsonFile::new("templates/z.json", br#"{"z":1}"#.to_vec()),
            ),
        ]);
        let after = BTreeMap::from([
            (
                "templates/a.json".to_owned(),
                RuntimeJsonFile::new("templates/a.json", br#"{"a":2}"#.to_vec()),
            ),
            (
                "templates/b.json".to_owned(),
                RuntimeJsonFile::new("templates/b.json", br#"{"b":1}"#.to_vec()),
            ),
        ]);
        let changes = diff_snapshots(&before, &after);
        assert_eq!(
            changes
                .iter()
                .map(|change| change.path.as_str())
                .collect::<Vec<_>>(),
            ["templates/a.json", "templates/b.json", "templates/z.json"]
        );
        assert_eq!(
            serde_json::to_string(&changes).expect("serialize changes"),
            format!(
                "[{{\"kind\":\"modify\",\"path\":\"templates/a.json\",\"before_sha256\":\"{}\",\"after\":{{\"path\":\"templates/a.json\",\"sha256\":\"{}\"}}}},{{\"kind\":\"create\",\"path\":\"templates/b.json\",\"after\":{{\"path\":\"templates/b.json\",\"sha256\":\"{}\"}}}},{{\"kind\":\"delete\",\"path\":\"templates/z.json\",\"before_sha256\":\"{}\"}}]",
                before["templates/a.json"].sha256,
                after["templates/a.json"].sha256,
                after["templates/b.json"].sha256,
                before["templates/z.json"].sha256,
            )
        );

        let event = WatchEvent {
            event_type: WatchEventType::RuntimeJsonBlocked,
            message: None,
            runtime_root: None,
            rebuilds: 0,
            runtime_path: Some("templates/a.json".to_owned()),
            source_path: None,
            change_kind: Some(ChangeKind::Modify),
            reason: Some("owner_not_found".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&event).expect("serialize event"),
            r#"{"type":"runtime-json-blocked","runtime_path":"templates/a.json","change_kind":"modify","reason":"owner_not_found"}"#
        );
        let full_event = WatchEvent {
            event_type: WatchEventType::RuntimeJsonApplied,
            message: Some("synthetic context".to_owned()),
            runtime_root: Some("/tmp/runtime".to_owned()),
            rebuilds: 2,
            runtime_path: Some("templates/a.json".to_owned()),
            source_path: Some("stores/alpha-store/templates/a.json".to_owned()),
            change_kind: Some(ChangeKind::Modify),
            reason: Some("source_updated".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&full_event).expect("serialize full watch event"),
            r#"{"type":"runtime-json-applied","message":"synthetic context","runtime_root":"/tmp/runtime","rebuilds":2,"runtime_path":"templates/a.json","source_path":"stores/alpha-store/templates/a.json","change_kind":"modify","reason":"source_updated"}"#
        );
    }

    #[test]
    fn generated_header_and_strict_arbitrary_precision_json_semantics_are_exact() {
        assert!(json_semantically_equal(
            br#"/* ------------------------------------------------------------
IMPORTANT: The contents of this file are auto-generated.
------------------------------------------------------------ */
{"decimal":1.2300e+40,"nested":{"a":1,"b":2}}"#,
            br#"{"nested":{"b":2.0,"a":1.00},"decimal":12300000000000000000000000000000000000000}"#,
        ));
        assert!(json_semantically_equal(
            br#"{"tiny":1e-1000000}"#,
            br#"{"tiny":10e-1000001}"#,
        ));
        for invalid in [
            br#"// Shopify-generated runtime JSON\n{"a":1}"#.as_slice(),
            br#"/* unrecognized */\n{"a":1}"#.as_slice(),
            br#"{"a":1,"a":1}"#.as_slice(),
            br#"{"a":1} {"b":2}"#.as_slice(),
        ] {
            assert!(!json_semantically_equal(invalid, br#"{"a":1}"#));
        }
    }

    #[test]
    fn ownerless_matrix_is_typed_and_unknown_production_input_fails_closed() {
        let change = RuntimeChange {
            kind: ChangeKind::Create,
            path: "templates/product.json".to_owned(),
            before_sha256: None,
            after: Some(RuntimeJsonFile::new(
                "templates/product.json",
                br#"{"store":"alpha"}"#.to_vec(),
            )),
        };
        let app_owned = ownerless_decision(&change, OwnerlessClass::AppOwnedPreserve);
        assert_eq!(app_owned.status, DecisionStatus::Noop);
        assert_eq!(app_owned.reason, "app_owned_runtime_preserved");
        assert!(app_owned.owner.is_none());

        let _accepted_store_class_is_reserved_for_capability_apply =
            OwnerlessClass::AcceptedStoreJson {
                source_path: "stores/alpha-store/templates/product.json".to_owned(),
            };

        let unknown = ownerless_decision(&change, OwnerlessClass::Other);
        assert_eq!(unknown.status, DecisionStatus::Blocked);
        assert_eq!(unknown.reason, "owner_not_found");

        let removed = ownerless_decision(
            &RuntimeChange {
                kind: ChangeKind::Delete,
                path: change.path.clone(),
                before_sha256: Some("00".repeat(32)),
                after: None,
            },
            OwnerlessClass::Other,
        );
        assert_eq!(removed.status, DecisionStatus::Noop);
        assert_eq!(removed.reason, "ownerless_runtime_removed");
    }

    #[test]
    fn production_unknown_ownerless_create_and_modify_never_write_store_sources() {
        let mut observed = Vec::new();
        for (kind, label) in [
            (ChangeKind::Create, "neutral-create"),
            (ChangeKind::Modify, "neutral-modify"),
        ] {
            let fixture = tempfile::tempdir().expect("create production ownerless fixture");
            let root = fixture
                .path()
                .canonicalize()
                .expect("canonical fixture root");
            let runtime = root.join("runtime");
            fs::create_dir_all(&runtime).expect("create runtime root");
            let source_root = root.join("src");
            let store_root = root.join("stores/alpha-store");
            let overlays_root = root.join("overlays");
            fs::create_dir_all(&source_root).expect("create source root");
            fs::create_dir_all(store_root.join("templates")).expect("create store templates");
            fs::create_dir_all(&overlays_root).expect("create overlays root");
            let sentinel = write(
                &store_root,
                "templates/sentinel.json",
                br#"{"sentinel":true}"#,
            );
            let path = format!("templates/{label}.json");
            let source = store_root.join(&path);
            let change = RuntimeChange {
                kind,
                path: path.clone(),
                before_sha256: (kind == ChangeKind::Modify).then(|| "00".repeat(32)),
                after: Some(RuntimeJsonFile::new(
                    &path,
                    format!(r#"{{"case":"{label}"}}"#).into_bytes(),
                )),
            };
            let mut operations = ProductionWatchOperations {
                project_root: root,
                store: "alpha-store".to_owned(),
                runtime_root: runtime,
                roots: [source_root, store_root, overlays_root],
                last_snapshot: BTreeMap::new(),
                recheck_owner_refresh: super::RecheckOwnerRefresh::Unresolved,
            };

            let decision = operations.decide(&change, None);
            observed.push((
                kind,
                decision.status,
                decision.reason,
                decision.source_path,
                decision.owner,
                source.exists(),
                fs::read(&sentinel).expect("read unchanged source sentinel"),
            ));
        }

        assert_eq!(
            observed,
            [
                (
                    ChangeKind::Create,
                    DecisionStatus::Blocked,
                    "owner_not_found".to_owned(),
                    None,
                    None,
                    false,
                    br#"{"sentinel":true}"#.to_vec(),
                ),
                (
                    ChangeKind::Modify,
                    DecisionStatus::Blocked,
                    "owner_not_found".to_owned(),
                    None,
                    None,
                    false,
                    br#"{"sentinel":true}"#.to_vec(),
                ),
            ]
        );
    }

    #[test]
    fn production_ownerless_block_continues_tick_and_delete_remains_noop() {
        let fixture = tempfile::tempdir().expect("create production ownerless tick fixture");
        let root = fixture
            .path()
            .canonicalize()
            .expect("canonical fixture root");
        let runtime = root.join("runtime");
        let source_root = root.join("src");
        let store_root = root.join("stores/alpha-store");
        let overlays_root = root.join("overlays");
        for directory in [&runtime, &source_root, &store_root, &overlays_root] {
            fs::create_dir_all(directory).expect("create watch root");
        }
        write(
            &runtime,
            "templates/neutral-tick.json",
            br#"{"runtime":true}"#,
        );
        let roots = [source_root, store_root.clone(), overlays_root];
        let signature = metadata_signature_stream(&roots).expect("initial metadata signature");
        let mut operations = ProductionWatchOperations {
            project_root: root,
            store: "alpha-store".to_owned(),
            runtime_root: runtime.clone(),
            roots,
            last_snapshot: BTreeMap::new(),
            recheck_owner_refresh: super::RecheckOwnerRefresh::Unresolved,
        };
        let mut engine = WatchEngine::new(BTreeMap::new(), Vec::new(), signature, Duration::ZERO);

        let TickDisposition::Continue(events) = engine.tick(Duration::ZERO, &mut operations) else {
            panic!("ownerless block must remain recoverable");
        };

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, WatchEventType::RuntimeJsonBlocked);
        assert_eq!(events[0].reason.as_deref(), Some("owner_not_found"));
        assert_eq!(engine.blocked_paths(), ["templates/neutral-tick.json"]);
        assert!(!engine.pending());
        assert!(!store_root.join("templates/neutral-tick.json").exists());
        assert_eq!(
            fs::read(runtime.join("templates/neutral-tick.json")).expect("runtime remains present"),
            br#"{"runtime":true}"#,
        );

        let delete = RuntimeChange {
            kind: ChangeKind::Delete,
            path: "templates/neutral-delete.json".to_owned(),
            before_sha256: Some("00".repeat(32)),
            after: None,
        };
        let delete_decision = operations.decide(&delete, None);
        assert_eq!(delete_decision.status, DecisionStatus::Noop);
        assert_eq!(delete_decision.reason, "ownerless_runtime_removed");
        assert!(delete_decision.owner.is_none());
        assert!(!store_root.join("templates/neutral-delete.json").exists());
    }

    #[test]
    fn decision_owner_schema_uses_exact_owner_field_order_and_omits_only_optional_fields() {
        let decision = RuntimeDecision {
            status: DecisionStatus::Applied,
            runtime_path: "templates/product.json".to_owned(),
            source_path: Some("stores/alpha-store/templates/product.json".to_owned()),
            source_sha256: Some("ab".repeat(32)),
            change_kind: ChangeKind::Modify,
            reason: "source_updated".to_owned(),
            owner: Some(MaterializedOwner {
                runtime_path: "templates/product.json".to_owned(),
                layer: OwnerLayer::Stores,
                source_path: "stores/alpha-store/templates/product.json".to_owned(),
                source_sha256: "cd".repeat(32),
                source_mode: 0o644,
                runtime_sync_writable: true,
                blocked_reason: None,
            }),
        };
        assert_eq!(
            serde_json::to_string(&decision).expect("serialize decision"),
            format!(
                "{{\"status\":\"applied\",\"runtime_path\":\"templates/product.json\",\"source_path\":\"stores/alpha-store/templates/product.json\",\"source_sha256\":\"{}\",\"change_kind\":\"modify\",\"reason\":\"source_updated\",\"owner\":{{\"runtime_path\":\"templates/product.json\",\"layer\":\"stores\",\"source_path\":\"stores/alpha-store/templates/product.json\",\"source_sha256\":\"{}\",\"source_mode\":420,\"runtime_sync_writable\":true}}}}",
                "ab".repeat(32),
                "cd".repeat(32),
            )
        );
    }

    #[test]
    fn runtime_capture_is_lowercase_json_only_and_rejects_leaf_and_ancestor_races() {
        let fixture = tempfile::tempdir().expect("create capture fixture");
        let runtime = fixture.path().join("runtime");
        write(&runtime, "templates/product.json", br#"{"stable":true}"#);
        write(&runtime, "templates/ignored.txt", b"ignored");

        let captured =
            capture_runtime_with_hook(&runtime, &mut |_, _| {}).expect("capture safe runtime");
        assert_eq!(captured.len(), 1);
        assert_eq!(
            captured["templates/product.json"].bytes,
            br#"{"stable":true}"#
        );

        let source = runtime.join("templates/product.json");
        let moved = runtime.join("templates/product.original");
        let mut swapped = false;
        let error = capture_runtime_with_hook(&runtime, &mut |point, relative| {
            if point == CaptureHookPoint::AfterFilePreflight
                && relative == Path::new("templates/product.json")
                && !swapped
            {
                fs::rename(&source, &moved).expect("move captured file");
                fs::write(&source, br#"{"attacker":true}"#).expect("install replacement");
                swapped = true;
            }
        })
        .expect_err("leaf identity replacement must reject capture");
        assert_eq!(error.category(), "dev-watch-runtime-capture-unsafe");

        fs::remove_file(&source).expect("remove replacement");
        fs::rename(&moved, &source).expect("restore original");
        let templates = runtime.join("templates");
        let moved_templates = runtime.join("templates.original");
        let external = fixture.path().join("external");
        write(&external, "product.json", br#"{"external":true}"#);
        let mut swapped = false;
        let error = capture_runtime_with_hook(&runtime, &mut |point, relative| {
            if point == CaptureHookPoint::AfterDirectoryPreflight
                && relative == Path::new("templates")
                && !swapped
            {
                fs::rename(&templates, &moved_templates).expect("move captured directory");
                symlink(&external, &templates).expect("install external directory symlink");
                swapped = true;
            }
        })
        .expect_err("ancestor identity replacement must reject capture");
        assert_eq!(error.category(), "dev-watch-runtime-capture-unsafe");
        assert_eq!(
            fs::read(external.join("product.json")).unwrap(),
            br#"{"external":true}"#
        );
    }

    #[test]
    fn runtime_capture_ignores_regular_nonjson_but_rejects_json_looking_unsafe_paths() {
        let valid_fixture = tempfile::tempdir().expect("create valid capture fixture");
        let valid_runtime = valid_fixture.path().join("runtime");
        write(&valid_runtime, "templates/ignored.txt", b"regular non-JSON");
        write(
            &valid_runtime,
            "blocks/neutral.json",
            br#"{"allowed":true}"#,
        );
        let snapshot = capture_runtime_with_hook(&valid_runtime, &mut |_, _| {})
            .expect("regular non-JSON is ignored and allowed-root JSON is captured");
        assert_eq!(
            snapshot.keys().cloned().collect::<Vec<_>>(),
            ["blocks/neutral.json"]
        );

        for relative in [
            "templates/uppercase.JSON",
            "templates/.hidden/neutral.json",
            "top-level.json",
        ] {
            let fixture = tempfile::tempdir().expect("create unsafe capture fixture");
            let runtime = fixture.path().join("runtime");
            write(&runtime, relative, br#"{"unsafe":true}"#);

            let error = capture_runtime_with_hook(&runtime, &mut |_, _| {})
                .expect_err("JSON-looking path outside the canonical runtime shape must fail");

            assert_eq!(error.category(), "dev-watch-runtime-capture-unsafe");
            assert!(error.context().contains("unsafe JSON path"));
        }
    }

    #[test]
    fn source_apply_uses_byte_sha_not_mode_and_races_never_mutate_replacements() {
        let fixture = tempfile::tempdir().expect("create source apply fixture");
        let root = fixture.path();
        let source_path = "stores/alpha-store/templates/product.json";
        let source = write(root, source_path, br#"{"before":true}"#);
        let owner = MaterializedOwner {
            runtime_path: "templates/product.json".to_owned(),
            layer: OwnerLayer::Stores,
            source_path: source_path.to_owned(),
            source_sha256: super::sha256(br#"{"before":true}"#),
            source_mode: 0o755,
            runtime_sync_writable: true,
            blocked_reason: None,
        };
        let change = RuntimeChange {
            kind: ChangeKind::Modify,
            path: owner.runtime_path.clone(),
            before_sha256: Some(owner.source_sha256.clone()),
            after: Some(RuntimeJsonFile::new(
                &owner.runtime_path,
                br#"{"after":true}"#.to_vec(),
            )),
        };

        let applied = apply_runtime_change_with_hook(
            root,
            &change,
            Some(&owner),
            OwnerlessClass::Other,
            &mut |_, _| {},
        );
        assert_eq!(applied.status, DecisionStatus::Applied);
        assert_eq!(applied.reason, "source_updated");
        assert_eq!(fs::read(&source).unwrap(), br#"{"after":true}"#);

        fs::write(&source, br#"{"before":true}"#).expect("restore source bytes");
        let replacement = root.join("stores/alpha-store/templates/replacement.json");
        let mut raced = false;
        let blocked = apply_runtime_change_with_hook(
            root,
            &change,
            Some(&owner),
            OwnerlessClass::Other,
            &mut |point, _| {
                if point == SourceHookPoint::BeforeReplace && !raced {
                    fs::rename(&source, &replacement).expect("move expected source");
                    fs::write(&source, br#"{"replacement":true}"#)
                        .expect("install source replacement");
                    raced = true;
                }
            },
        );
        assert_eq!(blocked.status, DecisionStatus::Blocked);
        assert_eq!(blocked.reason, "source_changed_since_materialization");
        assert_eq!(fs::read(&source).unwrap(), br#"{"replacement":true}"#);

        let create_source = root.join("stores/alpha-store/templates/new.json");
        let create = RuntimeChange {
            kind: ChangeKind::Create,
            path: "templates/new.json".to_owned(),
            before_sha256: None,
            after: Some(RuntimeJsonFile::new(
                "templates/new.json",
                br#"{"new":true}"#.to_vec(),
            )),
        };
        let mut raced = false;
        let blocked = apply_runtime_change_with_hook(
            root,
            &create,
            None,
            OwnerlessClass::AcceptedStoreJson {
                source_path: "stores/alpha-store/templates/new.json".to_owned(),
            },
            &mut |point, _| {
                if point == SourceHookPoint::BeforeCreate && !raced {
                    fs::write(&create_source, b"occupant").expect("create destination occupant");
                    raced = true;
                }
            },
        );
        assert_eq!(blocked.status, DecisionStatus::Blocked);
        assert_eq!(blocked.reason, "source_changed_since_materialization");
        assert_eq!(fs::read(&create_source).unwrap(), b"occupant");
    }

    #[test]
    fn owner_source_path_binding_is_exact_for_every_materialized_layer() {
        let cases = [
            (
                OwnerLayer::Src,
                "src/templates/product.json",
                "templates/product.json",
                true,
            ),
            (
                OwnerLayer::Overlays,
                "overlays/templates/product.json",
                "templates/product.json",
                true,
            ),
            (
                OwnerLayer::Stores,
                "stores/alpha-store/templates/product.json",
                "templates/product.json",
                true,
            ),
            (
                OwnerLayer::Src,
                "overlays/templates/product.json",
                "templates/product.json",
                false,
            ),
            (
                OwnerLayer::Overlays,
                "src/templates/product.json",
                "templates/product.json",
                false,
            ),
            (
                OwnerLayer::Stores,
                "stores/alpha-store/templates/other.json",
                "templates/product.json",
                false,
            ),
            (
                OwnerLayer::Stores,
                "stores/unsafe.store/templates/product.json",
                "templates/product.json",
                false,
            ),
        ];
        for (layer, source_path, runtime_path, expected) in cases {
            let owner = MaterializedOwner {
                runtime_path: runtime_path.to_owned(),
                layer: layer.clone(),
                source_path: source_path.to_owned(),
                source_sha256: "00".repeat(32),
                source_mode: 0o644,
                runtime_sync_writable: true,
                blocked_reason: None,
            };
            assert_eq!(
                valid_owner_source_path(&owner),
                expected,
                "layer={layer:?} source={source_path} runtime={runtime_path}"
            );
        }
    }

    #[test]
    fn source_parent_symlink_and_directory_replacements_are_blocked_without_external_mutation() {
        for replacement_kind in ["symlink", "directory"] {
            let fixture = tempfile::tempdir().expect("create source parent race fixture");
            let root = fixture.path();
            let source_path = "stores/alpha-store/templates/product.json";
            let source = write(root, source_path, br#"{"before":true}"#);
            let templates = source.parent().unwrap().to_path_buf();
            let stores = root.join("stores");
            let (bound_ancestor, moved_ancestor, moved_source) = if replacement_kind == "symlink" {
                let moved = root.join("stores/alpha-store/templates.original");
                (templates.clone(), moved.clone(), moved.join("product.json"))
            } else {
                let moved = root.join("stores.original");
                (
                    stores.clone(),
                    moved.clone(),
                    moved.join("alpha-store/templates/product.json"),
                )
            };
            let external = fixture.path().join("external");
            write(&external, "product.json", br#"{"external":true}"#);
            let owner = MaterializedOwner {
                runtime_path: "templates/product.json".to_owned(),
                layer: OwnerLayer::Stores,
                source_path: source_path.to_owned(),
                source_sha256: super::sha256(br#"{"before":true}"#),
                source_mode: 0o644,
                runtime_sync_writable: true,
                blocked_reason: None,
            };
            let change = RuntimeChange {
                kind: ChangeKind::Modify,
                path: owner.runtime_path.clone(),
                before_sha256: Some(owner.source_sha256.clone()),
                after: Some(RuntimeJsonFile::new(
                    &owner.runtime_path,
                    br#"{"after":true}"#.to_vec(),
                )),
            };
            let mut raced = false;
            let decision = apply_runtime_change_with_hook(
                root,
                &change,
                Some(&owner),
                OwnerlessClass::Other,
                &mut |point, _| {
                    if point == SourceHookPoint::BeforeReplace && !raced {
                        fs::rename(&bound_ancestor, &moved_ancestor)
                            .expect("move bound source ancestor");
                        if replacement_kind == "symlink" {
                            symlink(&external, &bound_ancestor)
                                .expect("install external parent symlink");
                        } else {
                            fs::create_dir(&bound_ancestor).expect("install replacement ancestor");
                            write(
                                &bound_ancestor,
                                "alpha-store/templates/product.json",
                                b"replacement",
                            );
                        }
                        raced = true;
                    }
                },
            );
            assert_eq!(decision.status, DecisionStatus::Blocked);
            assert_eq!(decision.reason, "owner_source_path_unsafe");
            assert_eq!(
                fs::read(external.join("product.json")).unwrap(),
                br#"{"external":true}"#
            );
            assert_eq!(fs::read(moved_source).unwrap(), br#"{"before":true}"#);
            if replacement_kind == "directory" {
                assert_eq!(fs::read(&source).unwrap(), b"replacement");
            }
        }
    }

    #[test]
    fn postproof_source_races_preserve_concurrent_occupants_and_transaction_identities() {
        for point in [
            SourceHookPoint::AfterReplacementPriorMove,
            SourceHookPoint::AfterReplacementInstall,
        ] {
            let fixture = tempfile::tempdir().expect("create replacement transaction fixture");
            let root = fixture.path();
            let source_path = "stores/alpha-store/templates/product.json";
            let source = write(root, source_path, br#"{"before":true}"#);
            let moved_stage = source.with_file_name("published-stage.json");
            let owner = MaterializedOwner {
                runtime_path: "templates/product.json".to_owned(),
                layer: OwnerLayer::Stores,
                source_path: source_path.to_owned(),
                source_sha256: super::sha256(br#"{"before":true}"#),
                source_mode: 0o644,
                runtime_sync_writable: true,
                blocked_reason: None,
            };
            let change = RuntimeChange {
                kind: ChangeKind::Modify,
                path: owner.runtime_path.clone(),
                before_sha256: Some(owner.source_sha256.clone()),
                after: Some(RuntimeJsonFile::new(
                    &owner.runtime_path,
                    br#"{"after":true}"#.to_vec(),
                )),
            };
            let mut raced = false;
            let decision = apply_runtime_change_with_hook(
                root,
                &change,
                Some(&owner),
                OwnerlessClass::Other,
                &mut |observed, _| {
                    if observed == point && !raced {
                        if point == SourceHookPoint::AfterReplacementInstall {
                            fs::rename(&source, &moved_stage)
                                .expect("move installed transaction identity");
                        }
                        fs::write(&source, b"concurrent-occupant")
                            .expect("install concurrent source occupant");
                        raced = true;
                    }
                },
            );
            assert_eq!(decision.status, DecisionStatus::Blocked);
            assert_eq!(decision.reason, "source_write_failed");
            assert_eq!(fs::read(&source).unwrap(), b"concurrent-occupant");
            let parent = source.parent().unwrap();
            let recovery = fs::read_dir(parent)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(".runtime-json-prior-")
                })
                .expect("retain actual prior identity for manual recovery");
            assert_eq!(fs::read(recovery).unwrap(), br#"{"before":true}"#);
            if point == SourceHookPoint::AfterReplacementInstall {
                assert_eq!(fs::read(&moved_stage).unwrap(), br#"{"after":true}"#);
            }
        }

        let fixture = tempfile::tempdir().expect("create ownerless create fixture");
        let root = fixture.path();
        fs::create_dir_all(root.join("stores/alpha-store/templates")).unwrap();
        let source = root.join("stores/alpha-store/templates/new.json");
        let moved_stage = source.with_file_name("created-stage.json");
        let create = RuntimeChange {
            kind: ChangeKind::Create,
            path: "templates/new.json".to_owned(),
            before_sha256: None,
            after: Some(RuntimeJsonFile::new(
                "templates/new.json",
                br#"{"new":true}"#.to_vec(),
            )),
        };
        let mut raced = false;
        let decision = apply_runtime_change_with_hook(
            root,
            &create,
            None,
            OwnerlessClass::AcceptedStoreJson {
                source_path: "stores/alpha-store/templates/new.json".to_owned(),
            },
            &mut |point, _| {
                if point == SourceHookPoint::AfterCreateRenameBeforeVerify && !raced {
                    fs::rename(&source, &moved_stage).expect("move created transaction identity");
                    fs::write(&source, b"concurrent-occupant").expect("install create occupant");
                    raced = true;
                }
            },
        );
        assert_eq!(decision.status, DecisionStatus::Blocked);
        assert_eq!(decision.reason, "source_write_failed");
        assert_eq!(fs::read(&source).unwrap(), b"concurrent-occupant");
        assert_eq!(fs::read(&moved_stage).unwrap(), br#"{"new":true}"#);

        let fixture = tempfile::tempdir().expect("create delete transaction fixture");
        let root = fixture.path();
        let source_path = "stores/alpha-store/templates/product.json";
        let source = write(root, source_path, br#"{"before":true}"#);
        let owner = MaterializedOwner {
            runtime_path: "templates/product.json".to_owned(),
            layer: OwnerLayer::Stores,
            source_path: source_path.to_owned(),
            source_sha256: super::sha256(br#"{"before":true}"#),
            source_mode: 0o644,
            runtime_sync_writable: true,
            blocked_reason: None,
        };
        let delete = RuntimeChange {
            kind: ChangeKind::Delete,
            path: owner.runtime_path.clone(),
            before_sha256: Some(super::sha256(br#"{"before":true}"#)),
            after: None,
        };
        let decision = apply_runtime_change_with_hook(
            root,
            &delete,
            Some(&owner),
            OwnerlessClass::Other,
            &mut |point, _| {
                if point == SourceHookPoint::AfterDeleteMove {
                    fs::write(&source, b"concurrent-occupant").expect("install delete occupant");
                }
            },
        );
        assert_eq!(decision.status, DecisionStatus::Blocked);
        assert_eq!(decision.reason, "source_delete_failed");
        assert_eq!(fs::read(&source).unwrap(), b"concurrent-occupant");
        let recovery = fs::read_dir(source.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".runtime-json-delete-")
            })
            .expect("retain deleted transaction identity for recovery");
        assert_eq!(fs::read(recovery).unwrap(), br#"{"before":true}"#);
    }

    #[test]
    fn committed_source_replace_is_applied_and_clean_success_removes_the_prior() {
        for cleanup_failure in [false, true] {
            let fixture = tempfile::tempdir().expect("create source cleanup fixture");
            let root = fixture.path();
            let source_path = "stores/alpha-store/templates/product.json";
            let source = write(root, source_path, br#"{"before":true}"#);
            let owner = MaterializedOwner {
                runtime_path: "templates/product.json".to_owned(),
                layer: OwnerLayer::Stores,
                source_path: source_path.to_owned(),
                source_sha256: super::sha256(br#"{"before":true}"#),
                source_mode: 0o644,
                runtime_sync_writable: true,
                blocked_reason: None,
            };
            let change = RuntimeChange {
                kind: ChangeKind::Modify,
                path: owner.runtime_path.clone(),
                before_sha256: Some(owner.source_sha256.clone()),
                after: Some(RuntimeJsonFile::new(
                    &owner.runtime_path,
                    br#"{"after":true}"#.to_vec(),
                )),
            };
            let retained_prior = source.with_file_name("retained-prior.json");
            let mut cleanup_hook_observed = false;
            let decision = apply_runtime_change_with_hook(
                root,
                &change,
                Some(&owner),
                OwnerlessClass::Other,
                &mut |point, _| {
                    if point != SourceHookPoint::BeforeReplacementPriorCleanup {
                        return;
                    }
                    cleanup_hook_observed = true;
                    if cleanup_failure {
                        let prior = fs::read_dir(source.parent().expect("source parent"))
                            .expect("scan source parent")
                            .map(|entry| entry.expect("source entry").path())
                            .find(|path| {
                                path.file_name()
                                    .expect("prior name")
                                    .to_string_lossy()
                                    .starts_with(".runtime-json-prior-")
                            })
                            .expect("verified prior exists before cleanup");
                        fs::rename(&prior, &retained_prior).expect("retain actual prior identity");
                        fs::create_dir(&prior).expect("occupy prior cleanup path with directory");
                    }
                },
            );

            assert!(cleanup_hook_observed, "cleanup boundary must be observable");
            assert_eq!(decision.status, DecisionStatus::Applied);
            assert_eq!(decision.reason, "source_updated");
            assert_eq!(
                fs::read(&source).expect("read installed source"),
                br#"{"after":true}"#
            );
            let prior_entries = fs::read_dir(source.parent().expect("source parent"))
                .expect("scan source parent after commit")
                .map(|entry| entry.expect("source entry").path())
                .filter(|path| {
                    path.file_name()
                        .expect("prior name")
                        .to_string_lossy()
                        .starts_with(".runtime-json-prior-")
                })
                .collect::<Vec<_>>();
            if cleanup_failure {
                assert_eq!(
                    fs::read(&retained_prior).expect("read retained prior identity"),
                    br#"{"before":true}"#
                );
                assert_eq!(prior_entries.len(), 1, "cleanup occupant is retained");
                assert!(prior_entries[0].is_dir());
            } else {
                assert!(
                    prior_entries.is_empty(),
                    "successful replacement must remove every transaction prior"
                );
                assert!(!retained_prior.exists());
            }
        }
    }

    #[test]
    fn committed_source_delete_is_applied_and_clean_success_removes_the_recovery() {
        for cleanup_failure in [false, true] {
            let fixture = tempfile::tempdir().expect("create source-delete cleanup fixture");
            let root = fixture.path();
            let source_path = "stores/alpha-store/templates/product.json";
            let source = write(root, source_path, br#"{"before":true}"#);
            let owner = MaterializedOwner {
                runtime_path: "templates/product.json".to_owned(),
                layer: OwnerLayer::Stores,
                source_path: source_path.to_owned(),
                source_sha256: super::sha256(br#"{"before":true}"#),
                source_mode: 0o644,
                runtime_sync_writable: true,
                blocked_reason: None,
            };
            let change = RuntimeChange {
                kind: ChangeKind::Delete,
                path: owner.runtime_path.clone(),
                before_sha256: Some(owner.source_sha256.clone()),
                after: None,
            };
            let retained_recovery = source.with_file_name("retained-delete.json");
            let mut cleanup_hook_observed = false;
            let decision = apply_runtime_change_with_hook(
                root,
                &change,
                Some(&owner),
                OwnerlessClass::Other,
                &mut |point, _| {
                    if point != SourceHookPoint::BeforeDeleteRecoveryCleanup {
                        return;
                    }
                    cleanup_hook_observed = true;
                    if cleanup_failure {
                        let recovery = fs::read_dir(source.parent().expect("source parent"))
                            .expect("scan source parent")
                            .map(|entry| entry.expect("source entry").path())
                            .find(|path| {
                                path.file_name()
                                    .expect("recovery name")
                                    .to_string_lossy()
                                    .starts_with(".runtime-json-delete-")
                            })
                            .expect("verified delete recovery exists before cleanup");
                        fs::rename(&recovery, &retained_recovery)
                            .expect("retain actual delete recovery identity");
                        fs::create_dir(&recovery)
                            .expect("occupy delete cleanup path with directory");
                    }
                },
            );

            assert!(
                cleanup_hook_observed,
                "delete cleanup boundary must be observable"
            );
            assert_eq!(decision.status, DecisionStatus::Applied);
            assert_eq!(decision.reason, "source_deleted");
            assert!(
                !source.exists(),
                "committed source delete remains installed"
            );
            let recovery_entries = fs::read_dir(source.parent().expect("source parent"))
                .expect("scan source parent after delete")
                .map(|entry| entry.expect("source entry").path())
                .filter(|path| {
                    path.file_name()
                        .expect("recovery name")
                        .to_string_lossy()
                        .starts_with(".runtime-json-delete-")
                })
                .collect::<Vec<_>>();
            if cleanup_failure {
                assert_eq!(
                    fs::read(&retained_recovery).expect("read retained delete recovery"),
                    br#"{"before":true}"#
                );
                assert_eq!(recovery_entries.len(), 1, "cleanup occupant is retained");
                assert!(recovery_entries[0].is_dir());
            } else {
                assert!(
                    recovery_entries.is_empty(),
                    "successful delete must remove every transaction recovery"
                );
                assert!(!retained_recovery.exists());
            }
        }
    }

    #[test]
    fn source_stage_bytes_and_physical_mode_are_proven_before_publish() {
        for mutation in ["bytes", "mode", "identity-equal", "identity-conflict"] {
            let fixture = tempfile::tempdir().expect("create source-stage authority fixture");
            let root = fixture.path();
            let source_path = "stores/alpha-store/templates/product.json";
            let source = write(root, source_path, br#"{"before":true}"#);
            let owner = MaterializedOwner {
                runtime_path: "templates/product.json".to_owned(),
                layer: OwnerLayer::Stores,
                source_path: source_path.to_owned(),
                source_sha256: super::sha256(br#"{"before":true}"#),
                source_mode: 0o644,
                runtime_sync_writable: true,
                blocked_reason: None,
            };
            let change = RuntimeChange {
                kind: ChangeKind::Modify,
                path: owner.runtime_path.clone(),
                before_sha256: Some(owner.source_sha256.clone()),
                after: Some(RuntimeJsonFile::new(
                    &owner.runtime_path,
                    br#"{"after":true}"#.to_vec(),
                )),
            };
            let mut mutated = false;
            let mut replaced_stage = None;
            let decision = apply_runtime_change_with_hook(
                root,
                &change,
                Some(&owner),
                OwnerlessClass::Other,
                &mut |point, _| {
                    if point != SourceHookPoint::BeforeReplace || mutated {
                        return;
                    }
                    let stage = fs::read_dir(source.parent().expect("source parent"))
                        .expect("scan source-stage parent")
                        .map(|entry| entry.expect("source-stage entry").path())
                        .find(|path| {
                            path.file_name()
                                .expect("source-stage name")
                                .to_string_lossy()
                                .starts_with(".runtime-json-stage-")
                        })
                        .expect("source-stage exists before publish");
                    if mutation == "bytes" {
                        fs::write(&stage, b"mutated-stage").expect("mutate source-stage bytes");
                    } else if mutation == "mode" {
                        fs::set_permissions(&stage, fs::Permissions::from_mode(0o755))
                            .expect("mutate source-stage physical mode");
                    } else {
                        let moved = source
                            .parent()
                            .expect("source parent")
                            .join(format!("retained-{mutation}.json"));
                        fs::rename(&stage, &moved).expect("move created source-stage identity");
                        let replacement = if mutation == "identity-equal" {
                            br#"{"after":true}"#.as_slice()
                        } else {
                            b"replacement-stage".as_slice()
                        };
                        fs::write(&stage, replacement).expect("install source-stage replacement");
                        fs::set_permissions(&stage, fs::Permissions::from_mode(0o644))
                            .expect("set replacement source-stage mode");
                        replaced_stage = Some((stage, moved, replacement.to_vec()));
                    }
                    mutated = true;
                },
            );
            assert_eq!(
                decision.status,
                DecisionStatus::Blocked,
                "mutation={mutation}"
            );
            assert_eq!(
                decision.reason, "source_write_failed",
                "mutation={mutation}"
            );
            assert_eq!(
                fs::read(&source).expect("read retained source"),
                br#"{"before":true}"#,
                "mutation={mutation}"
            );
            if let Some((replacement, moved, bytes)) = replaced_stage {
                assert_eq!(
                    fs::read(replacement).expect("read retained stage replacement"),
                    bytes,
                    "an unproven stage replacement must not be removed; mutation={mutation}"
                );
                assert_eq!(
                    fs::read(moved).expect("read moved created stage"),
                    br#"{"after":true}"#,
                    "the actual created stage identity remains separately recoverable; mutation={mutation}"
                );
            } else {
                assert!(
                    fs::read_dir(source.parent().expect("source parent"))
                        .expect("scan cleaned source-stage parent")
                        .all(|entry| !entry
                            .expect("cleaned source-stage entry")
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".runtime-json-stage-")),
                    "the proven created stage is cleaned after a prepublish failure; mutation={mutation}"
                );
            }
        }
    }

    #[test]
    fn general_events_are_lossy_but_runtime_decisions_wait_for_the_consumer() {
        let (general_tx, general_rx) = mpsc::sync_channel(1);
        let first = WatchEvent::start();
        assert!(emit_watch_event(&general_tx, first.clone()));
        assert!(!emit_watch_event(&general_tx, first));
        assert!(general_rx.recv().is_ok());

        let (decision_tx, decision_rx) = mpsc::sync_channel(1);
        decision_tx
            .send(WatchEvent::start())
            .expect("fill decision channel");
        let (finished_tx, finished_rx) = mpsc::channel();
        let sender = thread::spawn(move || {
            emit_runtime_decision(
                &decision_tx,
                WatchEvent {
                    event_type: WatchEventType::RuntimeJsonNoop,
                    message: None,
                    runtime_root: None,
                    rebuilds: 0,
                    runtime_path: Some("templates/product.json".to_owned()),
                    source_path: None,
                    change_kind: Some(ChangeKind::Modify),
                    reason: Some("bytes_equal".to_owned()),
                },
            )
            .expect("send decision");
            finished_tx.send(()).expect("report decision send");
        });
        thread::sleep(Duration::from_millis(20));
        assert_eq!(finished_rx.try_recv(), Err(TryRecvError::Empty));
        decision_rx.recv().expect("drain first event");
        finished_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("decision sender unblocks after consumer");
        decision_rx.recv().expect("receive decision event");
        sender.join().expect("join decision sender");
    }

    #[test]
    fn tick_order_advances_only_successful_capture_and_retries_ordinary_build_failure() {
        let initial_owner = owner("templates/product.json", "aa", true);
        let initial = snapshot("templates/product.json", br#"{"value":1}"#);
        let changed = snapshot("templates/product.json", br#"{"value":2}"#);
        let mut operations = RecordingWatchOperations::default();
        operations.captures.push_back(Ok(changed.clone()));
        operations.decisions.push_back(RuntimeDecision {
            status: DecisionStatus::Applied,
            runtime_path: initial_owner.runtime_path.clone(),
            source_path: Some(initial_owner.source_path.clone()),
            source_sha256: Some("bb".repeat(32)),
            change_kind: ChangeKind::Modify,
            reason: "source_updated".to_owned(),
            owner: Some(initial_owner.clone()),
        });
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        operations
            .rebuilds
            .push_back(Err(WatchBuildFailure::Ordinary {
                category: "composition-invalid".to_owned(),
                candidate_owners: vec![owner("templates/should-not-install.json", "cc", true)],
            }));
        let mut engine = WatchEngine::new(
            initial,
            vec![initial_owner.clone()],
            b"initial".to_vec(),
            Duration::from_millis(30),
        );

        let first = engine.tick(Duration::from_millis(0), &mut operations);
        assert!(matches!(first, TickDisposition::Continue(_)));
        assert_eq!(
            operations.trace,
            ["capture", "decide:templates/product.json", "signature"]
        );
        assert_eq!(
            engine.owners()["templates/product.json"].source_sha256,
            "bb".repeat(32),
            "decision-derived owner becomes working authority before rebuild"
        );

        operations.captures.push_back(Ok(changed.clone()));
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        let second = engine.tick(Duration::from_millis(30), &mut operations);
        let TickDisposition::Continue(events) = second else {
            panic!("ordinary failure must remain recoverable");
        };
        assert_eq!(
            operations.trace,
            [
                "capture",
                "decide:templates/product.json",
                "signature",
                "capture",
                "signature",
                "rebuild",
            ]
        );
        assert!(events.iter().any(|event| {
            event.event_type == WatchEventType::Error
                && event.message.as_deref() == Some("composition-invalid")
        }));
        assert!(engine.pending());
        assert!(engine.owners().contains_key("templates/product.json"));
        assert!(
            !engine
                .owners()
                .contains_key("templates/should-not-install.json")
        );

        operations.captures.push_back(Err(WatchFailure::new(
            "capture-failed",
            "synthetic unsafe runtime",
        )));
        let third = engine.tick(Duration::from_millis(31), &mut operations);
        assert!(matches!(third, TickDisposition::Continue(_)));
        assert_eq!(
            operations.trace.last().map(String::as_str),
            Some("capture"),
            "capture failure skips diff, decisions, signature, and rebuild"
        );
        assert_eq!(engine.snapshot(), &changed);
    }

    #[test]
    fn blocked_paths_are_rechecked_sorted_and_suppress_rebuild_until_resolved() {
        let initial = BTreeMap::new();
        let changed = BTreeMap::from([
            (
                "templates/z.json".to_owned(),
                RuntimeJsonFile::new("templates/z.json", br#"{"z":1}"#.to_vec()),
            ),
            (
                "templates/a.json".to_owned(),
                RuntimeJsonFile::new("templates/a.json", br#"{"a":1}"#.to_vec()),
            ),
        ]);
        let mut operations = RecordingWatchOperations::default();
        operations.captures.push_back(Ok(changed.clone()));
        for path in ["templates/a.json", "templates/z.json"] {
            operations.decisions.push_back(RuntimeDecision {
                status: DecisionStatus::Blocked,
                runtime_path: path.to_owned(),
                source_path: None,
                source_sha256: None,
                change_kind: ChangeKind::Create,
                reason: "owner_not_found".to_owned(),
                owner: None,
            });
        }
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        let mut engine = WatchEngine::new(
            initial,
            Vec::new(),
            b"initial".to_vec(),
            Duration::from_millis(10),
        );
        engine.tick(Duration::ZERO, &mut operations);

        operations.captures.push_back(Ok(changed.clone()));
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        operations.rechecks.extend([
            Ok(RuntimeDecision {
                status: DecisionStatus::Noop,
                runtime_path: "templates/a.json".to_owned(),
                source_path: None,
                source_sha256: None,
                change_kind: ChangeKind::Create,
                reason: "app_owned_runtime_preserved".to_owned(),
                owner: None,
            }),
            Ok(RuntimeDecision {
                status: DecisionStatus::Blocked,
                runtime_path: "templates/z.json".to_owned(),
                source_path: None,
                source_sha256: None,
                change_kind: ChangeKind::Create,
                reason: "owner_not_found".to_owned(),
                owner: None,
            }),
        ]);
        engine.tick(Duration::from_millis(10), &mut operations);
        assert_eq!(
            operations
                .trace
                .iter()
                .filter(|event| event.starts_with("recheck:"))
                .collect::<Vec<_>>(),
            ["recheck:templates/a.json", "recheck:templates/z.json"]
        );
        assert!(!operations.trace.iter().any(|event| event == "rebuild"));
        assert_eq!(engine.blocked_paths(), ["templates/z.json"]);
    }

    #[test]
    fn blocked_path_missing_from_snapshot_clears_without_decision_or_recheck_and_rebuilds() {
        let runtime_path = "templates/missing.json";
        let mut engine = WatchEngine::new(
            BTreeMap::new(),
            Vec::new(),
            b"stable".to_vec(),
            Duration::ZERO,
        );
        engine.install_decision(&RuntimeDecision {
            status: DecisionStatus::Blocked,
            runtime_path: runtime_path.to_owned(),
            source_path: None,
            source_sha256: None,
            change_kind: ChangeKind::Modify,
            reason: "owner_not_found".to_owned(),
            owner: None,
        });
        engine.pending = true;
        engine.blocked_recheck_pending = true;

        let mut operations = RecordingWatchOperations::default();
        operations
            .captures
            .extend([Ok(BTreeMap::new()), Ok(BTreeMap::new())]);
        operations.signatures.push_back(Ok(b"stable".to_vec()));
        operations.rechecks.push_back(Ok(RuntimeDecision {
            status: DecisionStatus::Blocked,
            runtime_path: runtime_path.to_owned(),
            source_path: None,
            source_sha256: None,
            change_kind: ChangeKind::Modify,
            reason: "owner_not_found".to_owned(),
            owner: None,
        }));
        operations.rebuilds.push_back(Ok(WatchBuildSuccess {
            owners: Vec::new(),
            warning: None,
        }));

        let TickDisposition::Continue(events) = engine.tick(Duration::ZERO, &mut operations) else {
            panic!("missing blocked path must remain recoverable");
        };

        assert_eq!(
            operations.trace,
            ["capture", "signature", "rebuild", "capture"],
            "a blocked path absent from the successful snapshot bypasses decision and recheck"
        );
        assert!(engine.blocked_paths().is_empty());
        assert!(!engine.pending());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, WatchEventType::Rebuild);
    }

    #[test]
    fn consecutive_recheck_batches_begin_new_owner_authority_generations() {
        let runtime_path = "templates/product.json";
        let changed = snapshot(runtime_path, br#"{"value":1}"#);
        let mut operations = RecordingWatchOperations::default();
        operations
            .captures
            .extend(std::iter::repeat_n(Ok(changed.clone()), 5));
        operations.decisions.push_back(RuntimeDecision {
            status: DecisionStatus::Blocked,
            runtime_path: runtime_path.to_owned(),
            source_path: None,
            source_sha256: None,
            change_kind: ChangeKind::Create,
            reason: "owner_not_found".to_owned(),
            owner: None,
        });
        operations.signatures.extend([
            Ok(b"batch-one".to_vec()),
            Ok(b"batch-one".to_vec()),
            Ok(b"batch-two".to_vec()),
            Ok(b"batch-two".to_vec()),
        ]);
        operations.rechecks.extend([
            Ok(RuntimeDecision {
                status: DecisionStatus::Blocked,
                runtime_path: runtime_path.to_owned(),
                source_path: None,
                source_sha256: None,
                change_kind: ChangeKind::Modify,
                reason: "owner_not_found".to_owned(),
                owner: None,
            }),
            Ok(RuntimeDecision {
                status: DecisionStatus::Noop,
                runtime_path: runtime_path.to_owned(),
                source_path: None,
                source_sha256: None,
                change_kind: ChangeKind::Modify,
                reason: "bytes_equal".to_owned(),
                owner: None,
            }),
        ]);
        operations.rebuilds.push_back(Ok(WatchBuildSuccess {
            owners: Vec::new(),
            warning: None,
        }));
        let mut engine = WatchEngine::new(
            BTreeMap::new(),
            Vec::new(),
            b"initial".to_vec(),
            Duration::from_millis(10),
        );

        engine.tick(Duration::ZERO, &mut operations);
        engine.tick(Duration::from_millis(10), &mut operations);
        assert_eq!(engine.blocked_paths(), [runtime_path]);
        engine.tick(Duration::from_millis(20), &mut operations);
        let final_tick = engine.tick(Duration::from_millis(30), &mut operations);

        assert_eq!(
            operations.observed_recheck_generations,
            [1, 2],
            "each signature-triggered recheck batch starts fresh owner authority"
        );
        assert!(engine.blocked_paths().is_empty());
        assert!(!engine.pending());
        assert!(matches!(final_tick, TickDisposition::Continue(_)));
        assert!(operations.trace.iter().any(|event| event == "rebuild"));
    }

    #[test]
    fn recheck_owner_refresh_error_is_once_per_batch_recoverable_and_keeps_blocks() {
        let changed = BTreeMap::from([
            (
                "templates/a.json".to_owned(),
                RuntimeJsonFile::new("templates/a.json", br#"{"a":1}"#.to_vec()),
            ),
            (
                "templates/z.json".to_owned(),
                RuntimeJsonFile::new("templates/z.json", br#"{"z":1}"#.to_vec()),
            ),
        ]);
        let mut operations = RecordingWatchOperations::default();
        operations.captures.push_back(Ok(changed.clone()));
        for path in ["templates/a.json", "templates/z.json"] {
            operations.decisions.push_back(RuntimeDecision {
                status: DecisionStatus::Blocked,
                runtime_path: path.to_owned(),
                source_path: None,
                source_sha256: None,
                change_kind: ChangeKind::Create,
                reason: "owner_not_found".to_owned(),
                owner: None,
            });
        }
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        let mut engine = WatchEngine::new(
            BTreeMap::new(),
            Vec::new(),
            b"initial".to_vec(),
            Duration::from_millis(10),
        );
        engine.tick(Duration::ZERO, &mut operations);

        operations.captures.push_back(Ok(changed));
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        operations.rechecks.extend([
            Err(WatchFailure::new(
                "overlay-manifest-invalid",
                "synthetic refreshed owner failure",
            )),
            Ok(RuntimeDecision {
                status: DecisionStatus::Blocked,
                runtime_path: "templates/z.json".to_owned(),
                source_path: None,
                source_sha256: None,
                change_kind: ChangeKind::Modify,
                reason: "owner_not_found".to_owned(),
                owner: None,
            }),
        ]);

        let TickDisposition::Continue(events) =
            engine.tick(Duration::from_millis(10), &mut operations)
        else {
            panic!("owner refresh failure must not be fatal");
        };

        assert_eq!(
            engine.blocked_paths(),
            ["templates/a.json", "templates/z.json"]
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, WatchEventType::Error);
        assert_eq!(
            events[0].message.as_deref(),
            Some("synthetic refreshed owner failure")
        );
        assert_eq!(
            operations
                .trace
                .iter()
                .filter(|event| event.starts_with("recheck:"))
                .collect::<Vec<_>>(),
            ["recheck:templates/a.json", "recheck:templates/z.json"]
        );
        assert!(!operations.trace.iter().any(|event| event == "rebuild"));
    }

    #[test]
    fn cleanup_success_installs_but_postcommit_capture_failure_keeps_new_owners_and_snapshot() {
        let initial = snapshot("templates/product.json", br#"{"value":1}"#);
        let prior_owner = owner("templates/product.json", "aa", true);
        let installed_owner = owner("templates/product.json", "bb", true);
        let mut operations = RecordingWatchOperations::default();
        operations.captures.push_back(Ok(initial.clone()));
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        operations.rebuilds.push_back(Ok(WatchBuildSuccess {
            owners: vec![installed_owner.clone()],
            warning: Some("published cleanup retained".to_owned()),
        }));
        operations.captures.push_back(Err(WatchFailure::new(
            "post-capture",
            "synthetic postcommit race",
        )));
        let mut engine = WatchEngine::new(
            initial.clone(),
            vec![prior_owner],
            b"initial".to_vec(),
            Duration::ZERO,
        );

        let TickDisposition::Continue(events) = engine.tick(Duration::ZERO, &mut operations) else {
            panic!("published cleanup and postcapture error are recoverable");
        };
        assert!(
            events
                .iter()
                .any(|event| event.event_type == WatchEventType::Warning)
        );
        assert!(events.iter().any(|event| {
            event.event_type == WatchEventType::Error
                && event.message.as_deref() == Some("synthetic postcommit race")
        }));
        assert_eq!(engine.owners()["templates/product.json"], installed_owner);
        assert_eq!(engine.snapshot(), &initial);
        assert!(!engine.pending());
    }

    #[test]
    fn rollback_uncertainty_is_the_only_build_failure_that_is_fatal() {
        let initial = BTreeMap::new();
        let mut operations = RecordingWatchOperations::default();
        operations.captures.push_back(Ok(initial.clone()));
        operations.signatures.push_back(Ok(b"changed".to_vec()));
        operations
            .rebuilds
            .push_back(Err(WatchBuildFailure::RollbackFailed {
                category: "dev-watch-rollback-failed".to_owned(),
            }));
        let mut engine = WatchEngine::new(initial, Vec::new(), b"initial".to_vec(), Duration::ZERO);
        assert_eq!(
            engine.tick(Duration::ZERO, &mut operations),
            TickDisposition::Fatal("dev-watch-rollback-failed".to_owned())
        );
    }

    #[test]
    fn successful_capture_followed_by_signature_error_advances_snapshot_and_skips_rebuild() {
        let initial = snapshot("templates/product.json", br#"{"value":1}"#);
        let changed = snapshot("templates/product.json", br#"{"value":2}"#);
        let mut operations = RecordingWatchOperations::default();
        operations.captures.push_back(Ok(changed.clone()));
        operations.decisions.push_back(RuntimeDecision {
            status: DecisionStatus::Noop,
            runtime_path: "templates/product.json".to_owned(),
            source_path: None,
            source_sha256: None,
            change_kind: ChangeKind::Modify,
            reason: "app_owned_runtime_preserved".to_owned(),
            owner: None,
        });
        operations.signatures.push_back(Err(WatchFailure::new(
            "signature-failed",
            "synthetic signature read failure",
        )));
        let mut engine = WatchEngine::new(initial, Vec::new(), Vec::new(), Duration::ZERO);

        let TickDisposition::Continue(events) = engine.tick(Duration::ZERO, &mut operations) else {
            panic!("signature error after readiness is recoverable");
        };
        assert_eq!(engine.snapshot(), &changed);
        assert_eq!(
            operations.trace,
            ["capture", "decide:templates/product.json", "signature"]
        );
        assert!(events.iter().any(|event| {
            event.event_type == WatchEventType::Error
                && event.message.as_deref() == Some("synthetic signature read failure")
        }));
        assert!(!operations.trace.iter().any(|event| event == "rebuild"));
    }

    #[test]
    fn initial_unsafe_runtime_fails_readiness_before_any_start_event() {
        let fixture = PreparedProjectFixture::new();
        let plan = prepare(fixture.options()).expect("prepare initial runtime");
        let runtime = fixture.runtime();
        let retained = fixture.root.join("retained-runtime");
        fs::rename(&runtime, &retained).expect("move prepared runtime");
        let external = fixture.root.join("external-runtime");
        write(&external, "templates/product.json", br#"{"external":true}"#);
        symlink(&external, &runtime).expect("replace runtime with symlink");

        let error = match prepare_watch(
            &plan,
            WatchSettings {
                interval: GoDuration::from_nanos(20_000_000),
                debounce: GoDuration::from_nanos(30_000_000),
            },
        ) {
            Ok(_) => panic!("unsafe initial capture must fail readiness"),
            Err(error) => error,
        };
        assert_eq!(error.category(), "dev-watch-runtime-capture-unsafe");
    }

    #[test]
    fn json_looking_unsafe_path_is_initial_fatal_and_after_ready_recoverable() {
        let fixture = PreparedProjectFixture::new();
        let plan = prepare(fixture.options()).expect("prepare initial runtime");
        let initial_invalid = write(&fixture.runtime(), "top-level.JSON", br#"{"initial":true}"#);
        let error = match prepare_watch(
            &plan,
            WatchSettings {
                interval: GoDuration::from_nanos(20_000_000),
                debounce: GoDuration::from_nanos(30_000_000),
            },
        ) {
            Ok(_) => panic!("JSON-looking unsafe startup path must fail readiness"),
            Err(error) => error,
        };
        assert_eq!(error.category(), "dev-watch-runtime-capture-unsafe");

        fs::remove_file(initial_invalid).expect("remove initial invalid fixture path");
        let mut prepared = prepare_watch(
            &plan,
            WatchSettings {
                interval: GoDuration::from_nanos(20_000_000),
                debounce: GoDuration::from_nanos(30_000_000),
            },
        )
        .expect("prepare safe watcher");
        let previous_snapshot = prepared.engine.snapshot().clone();
        write(
            &fixture.runtime(),
            "templates/.hidden/after.json",
            br#"{"after":true}"#,
        );

        let TickDisposition::Continue(events) = prepared
            .engine
            .tick(Duration::ZERO, &mut prepared.operations)
        else {
            panic!("after-ready unsafe capture must remain recoverable");
        };

        assert_eq!(prepared.engine.snapshot(), &previous_snapshot);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, WatchEventType::Error);
        assert!(
            events[0]
                .message
                .as_deref()
                .is_some_and(|message| message.contains("unsafe JSON path"))
        );
        assert!(
            !fixture
                .root
                .join("stores/alpha-store/templates/.hidden/after.json")
                .exists()
        );
    }

    #[test]
    fn production_recheck_refreshes_missing_owner_authority_from_composition() {
        let fixture = PreparedProjectFixture::new();
        let plan = prepare(fixture.options()).expect("prepare initial runtime");
        let expected_owner = plan
            .runtime_owners
            .iter()
            .find(|owner| owner.runtime_path == "templates/product.json")
            .cloned()
            .expect("prepared store owner");
        let mut prepared = prepare_watch(
            &plan,
            WatchSettings {
                interval: GoDuration::from_nanos(20_000_000),
                debounce: GoDuration::from_nanos(30_000_000),
            },
        )
        .expect("prepare watcher");

        let decision = prepared
            .operations
            .recheck("templates/product.json", None)
            .expect("refresh missing owner authority");

        assert_eq!(decision.status, DecisionStatus::Noop);
        assert_eq!(decision.reason, "bytes_equal");
        assert_eq!(decision.owner, Some(expected_owner));
    }

    #[test]
    fn production_recheck_resolves_missing_owners_once_and_never_refreshes_existing_owner() {
        let fixture = PreparedProjectFixture::new();
        write(
            &fixture.root,
            "src/templates/neutral-second.json",
            br#"{"second":true}"#,
        );
        let plan = prepare(fixture.options()).expect("prepare two-owner runtime");
        let product_owner = plan
            .runtime_owners
            .iter()
            .find(|owner| owner.runtime_path == "templates/product.json")
            .cloned()
            .expect("prepared product owner");
        let second_owner = plan
            .runtime_owners
            .iter()
            .find(|owner| owner.runtime_path == "templates/neutral-second.json")
            .cloned()
            .expect("prepared second owner");
        let mut prepared = prepare_watch(
            &plan,
            WatchSettings {
                interval: GoDuration::from_nanos(20_000_000),
                debounce: GoDuration::from_nanos(30_000_000),
            },
        )
        .expect("prepare watcher");

        let first = prepared
            .operations
            .recheck("templates/product.json", None)
            .expect("first missing owner refresh");
        assert_eq!(first.status, DecisionStatus::Noop);
        assert_eq!(first.owner, Some(product_owner.clone()));

        fs::write(
            fixture.root.join("overlays/manifest.json"),
            b"invalid after first refresh\n",
        )
        .expect("invalidate later composition resolution");
        let second = prepared
            .operations
            .recheck("templates/neutral-second.json", None)
            .expect("reuse owner refresh for second path");
        assert_eq!(second.status, DecisionStatus::Noop);
        assert_eq!(second.owner, Some(second_owner));

        prepared.operations.begin_recheck();
        let existing = prepared
            .operations
            .recheck("templates/product.json", Some(&product_owner))
            .expect("existing owner skips refresh");
        assert_eq!(existing.status, DecisionStatus::Noop);
        assert_eq!(existing.owner, Some(product_owner));

        let refresh_error = prepared
            .operations
            .recheck("templates/product.json", None)
            .expect_err("first missing owner observes the invalid refreshed authority");
        assert_eq!(refresh_error.category(), "overlay-manifest-invalid");
        let later_missing = prepared
            .operations
            .recheck("templates/neutral-second.json", None)
            .expect("failed owner refresh is not repeated for each sorted path");
        assert_eq!(later_missing.status, DecisionStatus::Blocked);
        assert_eq!(later_missing.reason, "owner_not_found");
    }

    #[test]
    fn production_watch_rebuild_has_absent_review_intent_and_never_rewrites_toml_or_state() {
        let fixture = PreparedProjectFixture::new();
        let plan = prepare(fixture.options()).expect("prepare initial runtime");
        let toml = fixture.root.join("shopify.theme.toml");
        let before_toml = fs::read(&toml).expect("read prepared TOML");
        let state = fixture.root.join(".runtime/shopify/worktree-dev.json");
        fs::write(&state, b"synthetic state sentinel\n").expect("write state sentinel");
        fs::write(
            fixture.root.join("src/layout/theme.liquid"),
            b"managed-after\n",
        )
        .expect("mutate source for watch rebuild");

        let mut prepared = prepare_watch(
            &plan,
            WatchSettings {
                interval: GoDuration::from_nanos(20_000_000),
                debounce: GoDuration::from_nanos(30_000_000),
            },
        )
        .expect("prepare watcher");
        assert_eq!(prepared.interval, Duration::from_millis(20));
        assert!(!prepared.engine.snapshot().is_empty());
        assert_eq!(
            prepared.engine.owners(),
            &plan
                .runtime_owners
                .iter()
                .cloned()
                .map(|owner| (owner.runtime_path.clone(), owner))
                .collect::<BTreeMap<_, _>>(),
            "readiness installs the frozen initial owner authority before the child can start"
        );
        let rebuilt = prepared.operations.rebuild().expect("watch rebuild");

        assert!(!rebuilt.owners.is_empty());
        assert_eq!(fs::read(&toml).unwrap(), before_toml);
        assert_eq!(fs::read(&state).unwrap(), b"synthetic state sentinel\n");
        assert_eq!(
            fs::read(fixture.runtime().join("layout/theme.liquid")).unwrap(),
            b"managed-after\n"
        );
    }

    struct PreparedProjectFixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
    }

    impl PreparedProjectFixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("create prepared watch fixture");
            let root = temp.path().canonicalize().expect("canonical fixture root");
            write(
                &root,
                "src/config/settings_schema.json",
                br#"[{"name":"theme_info","theme_name":"Synthetic Theme","theme_author":"Synthetic Author","theme_version":"1.0.0"}]"#,
            );
            write(&root, "src/layout/theme.liquid", b"managed-before\n");
            write(
                &root,
                "stores/alpha-store/templates/product.json",
                br#"{"store":"alpha"}"#,
            );
            write(
                &root,
                "overlays/manifest.json",
                br#"{"version":2,"id":"synthetic-runtime","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
            );
            write(
                &root,
                "overlays/patches.json",
                br#"{"version":2,"patches":[]}"#,
            );
            write(
                &root,
                "stores-config.yaml",
                b"meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/shopify\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n",
            );
            let status = Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&root)
                .status()
                .expect("launch local git init");
            assert!(status.success());
            Self { _temp: temp, root }
        }

        fn options(&self) -> DevOptions {
            let mut options = DevOptions::try_parse_from([
                "dev",
                "--root",
                self.root.to_str().expect("UTF-8 fixture root"),
                "--store",
                "alpha-store",
                "--watch=true",
            ])
            .expect("parse watch fixture options");
            options.watch_interval = GoDuration::from_nanos(20_000_000);
            options.watch_debounce = GoDuration::from_nanos(30_000_000);
            options
        }

        fn runtime(&self) -> PathBuf {
            self.root.join(".runtime/shopify/alpha-store")
        }
    }

    #[derive(Default)]
    struct RecordingWatchOperations {
        trace: Vec<String>,
        recheck_generation: usize,
        observed_recheck_generations: Vec<usize>,
        captures:
            std::collections::VecDeque<Result<BTreeMap<String, RuntimeJsonFile>, WatchFailure>>,
        decisions: std::collections::VecDeque<RuntimeDecision>,
        rechecks: std::collections::VecDeque<Result<RuntimeDecision, WatchFailure>>,
        signatures: std::collections::VecDeque<Result<Vec<u8>, WatchFailure>>,
        rebuilds: std::collections::VecDeque<Result<WatchBuildSuccess, WatchBuildFailure>>,
    }

    impl WatchOperations for RecordingWatchOperations {
        fn capture(&mut self) -> Result<BTreeMap<String, RuntimeJsonFile>, WatchFailure> {
            self.trace.push("capture".to_owned());
            self.captures.pop_front().expect("configured capture")
        }

        fn decide(
            &mut self,
            change: &RuntimeChange,
            _owner: Option<&MaterializedOwner>,
        ) -> RuntimeDecision {
            self.trace.push(format!("decide:{}", change.path));
            self.decisions.pop_front().expect("configured decision")
        }

        fn begin_recheck(&mut self) {
            self.recheck_generation += 1;
        }

        fn recheck(
            &mut self,
            runtime_path: &str,
            _owner: Option<&MaterializedOwner>,
        ) -> Result<RuntimeDecision, WatchFailure> {
            self.observed_recheck_generations
                .push(self.recheck_generation);
            self.trace.push(format!("recheck:{runtime_path}"));
            self.rechecks.pop_front().expect("configured recheck")
        }

        fn signature(&mut self) -> Result<Vec<u8>, WatchFailure> {
            self.trace.push("signature".to_owned());
            self.signatures.pop_front().expect("configured signature")
        }

        fn rebuild(&mut self) -> Result<WatchBuildSuccess, WatchBuildFailure> {
            self.trace.push("rebuild".to_owned());
            self.rebuilds.pop_front().expect("configured rebuild")
        }
    }

    fn snapshot(path: &str, bytes: &[u8]) -> BTreeMap<String, RuntimeJsonFile> {
        BTreeMap::from([(path.to_owned(), RuntimeJsonFile::new(path, bytes.to_vec()))])
    }

    fn owner(path: &str, sha_prefix: &str, writable: bool) -> MaterializedOwner {
        MaterializedOwner {
            runtime_path: path.to_owned(),
            layer: OwnerLayer::Stores,
            source_path: format!("stores/alpha-store/{path}"),
            source_sha256: sha_prefix.repeat(32),
            source_mode: 0o644,
            runtime_sync_writable: writable,
            blocked_reason: (!writable).then(|| "governed".to_owned()),
        }
    }

    fn metadata_line(root: &Path, relative: &str, file: &Path) -> String {
        let metadata = fs::symlink_metadata(file).expect("fixture metadata");
        let modified = metadata
            .modified()
            .expect("fixture mtime")
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("nonnegative fixture mtime")
            .as_nanos();
        format!(
            "{}/{}|{}|{}\n",
            root.display(),
            relative,
            metadata.len(),
            modified
        )
    }
}
