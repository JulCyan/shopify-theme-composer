//! 不可变 composition plan 的 replacement 与 preserving materialization 边界。

use super::plan::{CompositionPlan, MaterializedOwner, PreflightStatus};
#[cfg(unix)]
use super::tree::{FrozenFile, OpenedTreeScan, TreeKind, freeze_opened_tree};
#[cfg(unix)]
use cap_std::ambient_authority;
#[cfg(unix)]
use cap_std::fs::{
    Dir, DirBuilder, DirBuilderExt, Metadata, MetadataExt, OpenOptions, OpenOptionsExt,
    Permissions, PermissionsExt,
};
#[cfg(unix)]
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(unix)]
use std::ffi::{OsStr, OsString};
use std::fmt;
#[cfg(unix)]
use std::io::{self, Write};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterializationStage {
    Validate,
    Lock,
    StageWrite,
    StageSeal,
    Backup,
    Publish,
    PublishedValidation,
}

impl fmt::Display for MaterializationStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Validate => "validate",
            Self::Lock => "lock",
            Self::StageWrite => "stage-write",
            Self::StageSeal => "stage-seal",
            Self::Backup => "backup",
            Self::Publish => "publish",
            Self::PublishedValidation => "published-validation",
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaterializationOutcome {
    requested_output: PathBuf,
    resolved_output: PathBuf,
    store: String,
    hash_algorithm: String,
    root_sha256: String,
    deliverable: bool,
    committed: bool,
    owners: Vec<MaterializedOwner>,
}

impl MaterializationOutcome {
    fn new_committed(
        plan: &CompositionPlan,
        requested_output: PathBuf,
        resolved_output: PathBuf,
    ) -> Self {
        Self::new_committed_with_hash(
            plan,
            requested_output,
            resolved_output,
            plan.root_sha256().to_owned(),
        )
    }

    fn new_committed_with_hash(
        plan: &CompositionPlan,
        requested_output: PathBuf,
        resolved_output: PathBuf,
        root_sha256: String,
    ) -> Self {
        let mut owners = plan.owners().to_vec();
        owners.sort_by(|left, right| left.runtime_path.cmp(&right.runtime_path));
        Self {
            requested_output,
            resolved_output,
            store: plan.store().to_owned(),
            hash_algorithm: plan.root_hash_algorithm().to_owned(),
            root_sha256,
            deliverable: plan.expected_evaluation().deliverable,
            committed: true,
            owners,
        }
    }

    pub fn requested_output(&self) -> &Path {
        &self.requested_output
    }

    pub fn resolved_output(&self) -> &Path {
        &self.resolved_output
    }

    pub fn store(&self) -> &str {
        &self.store
    }

    pub fn hash_algorithm(&self) -> &str {
        &self.hash_algorithm
    }

    pub fn root_sha256(&self) -> &str {
        &self.root_sha256
    }

    pub fn deliverable(&self) -> bool {
        self.deliverable
    }

    pub fn committed(&self) -> bool {
        self.committed
    }

    pub fn owners(&self) -> &[MaterializedOwner] {
        &self.owners
    }
}

#[derive(Debug)]
pub enum MaterializationError {
    Failed {
        stage: MaterializationStage,
        context: String,
        guidance: String,
    },
    RollbackFailed {
        stage: MaterializationStage,
        context: String,
        guidance: String,
        recovery_paths: Vec<PathBuf>,
    },
    PublishedCleanup {
        outcome: Box<MaterializationOutcome>,
        context: String,
        guidance: String,
        recovery_paths: Vec<PathBuf>,
    },
}

impl MaterializationError {
    fn failed(stage: MaterializationStage, target: &Path, context: impl Into<String>) -> Self {
        Self::failed_with_guidance(stage, target, context, guidance(stage))
    }

    fn failed_with_guidance(
        stage: MaterializationStage,
        target: &Path,
        context: impl Into<String>,
        guidance: impl Into<String>,
    ) -> Self {
        Self::Failed {
            stage,
            context: format!("{}: {}", target.display(), context.into()),
            guidance: guidance.into(),
        }
    }

    pub fn stage(&self) -> Option<MaterializationStage> {
        match self {
            Self::Failed { stage, .. } | Self::RollbackFailed { stage, .. } => Some(*stage),
            Self::PublishedCleanup { .. } => None,
        }
    }

    pub fn committed(&self) -> bool {
        matches!(self, Self::PublishedCleanup { .. })
    }

    pub fn committed_outcome(&self) -> Option<&MaterializationOutcome> {
        match self {
            Self::PublishedCleanup { outcome, .. } => Some(outcome.as_ref()),
            Self::Failed { .. } | Self::RollbackFailed { .. } => None,
        }
    }

    pub fn recovery_paths(&self) -> &[PathBuf] {
        match self {
            Self::RollbackFailed { recovery_paths, .. }
            | Self::PublishedCleanup { recovery_paths, .. } => recovery_paths,
            Self::Failed { .. } => &[],
        }
    }

    pub fn guidance(&self) -> &str {
        match self {
            Self::Failed { guidance, .. }
            | Self::RollbackFailed { guidance, .. }
            | Self::PublishedCleanup { guidance, .. } => guidance,
        }
    }
}

impl fmt::Display for MaterializationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed { stage, context, .. } => {
                write!(formatter, "materialize {stage}: {context}")
            }
            Self::RollbackFailed { stage, context, .. } => {
                write!(formatter, "materialize {stage}: rollback failed: {context}")
            }
            Self::PublishedCleanup { context, .. } => {
                write!(formatter, "materialize cleanup after commit: {context}")
            }
        }
    }
}

impl std::error::Error for MaterializationError {}

pub fn materialize(
    plan: &CompositionPlan,
    requested_output: impl AsRef<Path>,
) -> Result<MaterializationOutcome, MaterializationError> {
    #[cfg(not(unix))]
    {
        let _ = plan;
        return Err(MaterializationError::failed(
            MaterializationStage::Validate,
            requested_output.as_ref(),
            "atomic no-replace transaction renames are unsupported on this platform",
        ));
    }

    #[cfg(unix)]
    {
        let requested_output = requested_output.as_ref();
        ensure_materialization_platform_supported(requested_output)?;
        materialize_unix(plan, requested_output)
    }
}

pub fn materialize_preserving(
    plan: &CompositionPlan,
    requested_output: impl AsRef<Path>,
) -> Result<MaterializationOutcome, MaterializationError> {
    #[cfg(not(unix))]
    {
        let _ = plan;
        return Err(MaterializationError::failed(
            MaterializationStage::Validate,
            requested_output.as_ref(),
            "atomic no-replace transaction renames are unsupported on this platform",
        ));
    }

    #[cfg(unix)]
    {
        let requested_output = requested_output.as_ref();
        ensure_materialization_platform_supported(requested_output)?;
        materialize_preserving_unix(plan, requested_output)
    }
}

#[cfg(unix)]
const MATERIALIZATION_PLATFORM_SUPPORTED: bool = cfg!(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android"
));

#[cfg(unix)]
fn ensure_materialization_platform_supported(
    requested_output: &Path,
) -> Result<(), MaterializationError> {
    if MATERIALIZATION_PLATFORM_SUPPORTED {
        Ok(())
    } else {
        Err(MaterializationError::failed(
            MaterializationStage::Validate,
            requested_output,
            "atomic no-replace transaction renames are unsupported on this platform",
        ))
    }
}

fn guidance(stage: MaterializationStage) -> &'static str {
    match stage {
        MaterializationStage::Validate => {
            "choose a canonical project-local .runtime or dist path ending in the evaluated store"
        }
        MaterializationStage::Lock => {
            "verify no other materialization is active, then remove only a proven stale lock"
        }
        MaterializationStage::StageWrite | MaterializationStage::StageSeal => {
            "inspect the reported stage failure; the prior artifact remains authoritative"
        }
        MaterializationStage::Backup
        | MaterializationStage::Publish
        | MaterializationStage::PublishedValidation => {
            "inspect the reported recovery paths before retrying; do not overwrite them"
        }
    }
}

#[cfg(unix)]
static TRANSACTION_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TransactionHookPoint {
    BeforeParentCreate,
    BeforeLockCreatedMetadata,
    AfterLockPathCreate,
    BeforeLockSetupSync,
    AfterLockCreate,
    BeforeStageCreatedMetadata,
    AfterStagePathCreate,
    BeforeStageSetupSync,
    BeforeStageFileWrite,
    BeforeStageSeal,
    BeforePreservingSnapshot,
    AfterPreservingSnapshot,
    BeforePreservingPublish,
    BeforePreservingFilePublish,
    BeforePreservingFileRename,
    AfterPreservingPriorProofBeforeMove,
    AfterPreservingPriorMoveBeforeInstall,
    BeforePreservingInstallRename,
    AfterPreservingInstallAbsenceProof,
    AfterPreservingFileRenameBeforeVerify,
    AfterPreservingFilePublish,
    BeforePreservingPublishedValidation,
    BeforePreservingRollback,
    BeforeBackup,
    BeforeBackupRename,
    AfterBackupRenameBeforeVerify,
    AfterBackup,
    BeforePublish,
    BeforePublishRename,
    AfterPublishRenameBeforeVerify,
    AfterPublish,
    BeforePublishedValidation,
    BeforeRestore,
    BeforeRestoreRename,
    BeforeQuarantineRename,
    BeforeStageCleanup,
    AfterStageCleanupVerify,
    AfterStageCleanupTombstoneVerify,
    BeforeBackupCleanup,
    AfterBackupCleanupVerify,
    AfterBackupCleanupTombstoneVerify,
    BeforeBackupCleanupMutationSync,
    AfterBackupCleanupDeletionSync,
    BeforeLockCleanup,
    AfterLockCleanupVerify,
    BeforeLockCleanupTombstoneRename,
    AfterLockCleanupTombstoneVerify,
    BeforeLockCleanupMutationSync,
    AfterLockCleanupDeletionSync,
    FinalCleanupSync,
}

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
struct HookPaths {
    output: PathBuf,
    lock: PathBuf,
    stage: Option<PathBuf>,
    cleanup_tombstone: Option<PathBuf>,
    runtime_path: Option<PathBuf>,
}

#[cfg(all(
    unix,
    any(
        not(test),
        not(any(target_vendor = "apple", target_os = "linux", target_os = "android"))
    )
))]
struct HookPaths;

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
impl HookPaths {
    fn new(target: &OutputTarget, stage: Option<&StageObject>) -> Self {
        let parent = target
            .resolved
            .parent()
            .expect("validated output has a parent");
        Self {
            output: target.resolved.clone(),
            lock: parent.join(format!(
                ".{}.materialize.lock",
                target.output_name.to_string_lossy()
            )),
            stage: stage.map(|stage| parent.join(&stage.name)),
            cleanup_tombstone: None,
            runtime_path: None,
        }
    }

    fn with_stage_name(target: &OutputTarget, stage_name: &OsStr) -> Self {
        let parent = target
            .resolved
            .parent()
            .expect("validated output has a parent");
        Self {
            output: target.resolved.clone(),
            lock: parent.join(format!(
                ".{}.materialize.lock",
                target.output_name.to_string_lossy()
            )),
            stage: Some(parent.join(stage_name)),
            cleanup_tombstone: None,
            runtime_path: None,
        }
    }

    fn with_cleanup_tombstone(
        target: &OutputTarget,
        stage: Option<&StageObject>,
        tombstone: &OsStr,
    ) -> Self {
        let parent = target
            .resolved
            .parent()
            .expect("validated output has a parent");
        Self {
            output: target.resolved.clone(),
            lock: parent.join(format!(
                ".{}.materialize.lock",
                target.output_name.to_string_lossy()
            )),
            stage: stage.map(|stage| parent.join(&stage.name)),
            cleanup_tombstone: Some(parent.join(tombstone)),
            runtime_path: None,
        }
    }

    fn with_runtime_path(
        target: &OutputTarget,
        stage: Option<&StageObject>,
        runtime_path: &str,
    ) -> Self {
        let mut paths = Self::new(target, stage);
        paths.runtime_path = Some(target.resolved.join(runtime_path));
        paths
    }
}

#[cfg(all(
    unix,
    any(
        not(test),
        not(any(target_vendor = "apple", target_os = "linux", target_os = "android"))
    )
))]
impl HookPaths {
    fn new(target: &OutputTarget, stage: Option<&StageObject>) -> Self {
        let _ = (target, stage);
        Self
    }

    fn with_stage_name(target: &OutputTarget, stage_name: &OsStr) -> Self {
        let _ = (target, stage_name);
        Self
    }

    fn with_cleanup_tombstone(
        target: &OutputTarget,
        stage: Option<&StageObject>,
        tombstone: &OsStr,
    ) -> Self {
        let _ = (target, stage, tombstone);
        Self
    }

    fn with_runtime_path(
        target: &OutputTarget,
        stage: Option<&StageObject>,
        runtime_path: &str,
    ) -> Self {
        let _ = (target, stage, runtime_path);
        Self
    }
}

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
type TransactionTestHook = Box<dyn FnMut(TransactionHookPoint, &HookPaths) -> Result<(), String>>;

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
thread_local! {
    static TRANSACTION_TEST_HOOK: std::cell::RefCell<Option<TransactionTestHook>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
struct TransactionHookGuard;

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
impl Drop for TransactionHookGuard {
    fn drop(&mut self) {
        TRANSACTION_TEST_HOOK.with(|slot| {
            let _ = slot.borrow_mut().take();
        });
    }
}

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
fn materialize_with_hook<F>(
    plan: &CompositionPlan,
    requested_output: &Path,
    hook: F,
) -> Result<MaterializationOutcome, MaterializationError>
where
    F: FnMut(TransactionHookPoint, &HookPaths) -> Result<(), String> + 'static,
{
    TRANSACTION_TEST_HOOK.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "transaction test hook is already installed"
        );
        *slot.borrow_mut() = Some(Box::new(hook));
    });
    let _guard = TransactionHookGuard;
    materialize(plan, requested_output)
}

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
fn materialize_preserving_with_hook<F>(
    plan: &CompositionPlan,
    requested_output: &Path,
    hook: F,
) -> Result<MaterializationOutcome, MaterializationError>
where
    F: FnMut(TransactionHookPoint, &HookPaths) -> Result<(), String> + 'static,
{
    TRANSACTION_TEST_HOOK.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "transaction test hook is already installed"
        );
        *slot.borrow_mut() = Some(Box::new(hook));
    });
    let _guard = TransactionHookGuard;
    materialize_preserving(plan, requested_output)
}

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
fn call_transaction_hook(point: TransactionHookPoint, paths: &HookPaths) -> Result<(), String> {
    TRANSACTION_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_deref_mut() {
            hook(point, paths)
        } else {
            Ok(())
        }
    })
}

#[cfg(all(
    unix,
    any(
        not(test),
        not(any(target_vendor = "apple", target_os = "linux", target_os = "android"))
    )
))]
fn call_transaction_hook(_point: TransactionHookPoint, _paths: &HookPaths) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
#[derive(Clone, Debug)]
struct OutputTarget {
    requested: PathBuf,
    resolved: PathBuf,
    project_root: PathBuf,
    parent_relative: PathBuf,
    output_name: OsString,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IdentityKind {
    Directory,
    File,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Identity {
    device: u64,
    inode: u64,
    mode: u32,
    kind: IdentityKind,
}

#[cfg(unix)]
impl Identity {
    pub(crate) fn capture(metadata: &Metadata, expected: IdentityKind) -> Result<Self, String> {
        if metadata.is_symlink() {
            return Err("symlink is forbidden".to_owned());
        }
        let kind = if metadata.is_dir() {
            IdentityKind::Directory
        } else if metadata.is_file() {
            IdentityKind::File
        } else {
            return Err("non-regular filesystem object is forbidden".to_owned());
        };
        if kind != expected {
            return Err(match expected {
                IdentityKind::Directory => "expected a real directory".to_owned(),
                IdentityKind::File => "expected a regular file".to_owned(),
            });
        }
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            mode: metadata.mode(),
            kind,
        })
    }

    pub(crate) fn verify(self, metadata: &Metadata, expected: IdentityKind) -> Result<(), String> {
        let current = Self::capture(metadata, expected)?;
        if current != self {
            return Err("filesystem identity or mode changed".to_owned());
        }
        Ok(())
    }

    pub(crate) fn verify_object(
        self,
        metadata: &Metadata,
        expected: IdentityKind,
    ) -> Result<(), String> {
        let current = Self::capture(metadata, expected)?;
        if current.device != self.device || current.inode != self.inode || current.kind != self.kind
        {
            return Err("filesystem object identity changed".to_owned());
        }
        Ok(())
    }
}

#[cfg(unix)]
struct RootContext {
    path: PathBuf,
    directory: Dir,
    identity: Identity,
}

#[cfg(unix)]
impl RootContext {
    fn verify(&self) -> Result<(), String> {
        let ambient = std::fs::symlink_metadata(&self.path)
            .map(Metadata::from_just_metadata)
            .map_err(|error| format!("inspect project root path: {error}"))?;
        self.identity.verify(&ambient, IdentityKind::Directory)?;
        let opened = self
            .directory
            .dir_metadata()
            .map_err(|error| format!("inspect project root handle: {error}"))?;
        self.identity.verify(&opened, IdentityKind::Directory)
    }
}

#[cfg(unix)]
struct ParentContext {
    root: RootContext,
    directory: Dir,
    relative: PathBuf,
    chain: Vec<(PathBuf, Identity)>,
}

#[cfg(unix)]
impl ParentContext {
    fn absolute(&self, name: &OsStr) -> PathBuf {
        self.root.path.join(&self.relative).join(name)
    }

    fn verify(&self) -> Result<(), String> {
        self.root.verify()?;
        for (relative, identity) in &self.chain {
            let metadata = self
                .root
                .directory
                .symlink_metadata(relative)
                .map_err(|error| {
                    format!("inspect output ancestor {}: {error}", relative.display())
                })?;
            identity.verify(&metadata, IdentityKind::Directory)?;
        }
        let opened = self
            .directory
            .dir_metadata()
            .map_err(|error| format!("inspect output parent handle: {error}"))?;
        let expected = self
            .chain
            .last()
            .map(|(_, identity)| *identity)
            .ok_or_else(|| "output parent must remain below project root".to_owned())?;
        expected.verify(&opened, IdentityKind::Directory)
    }

    fn sync(&self) -> Result<(), String> {
        sync_directory(&self.directory).map_err(|error| format!("sync output parent: {error}"))
    }
}

#[cfg(unix)]
struct LockObject {
    name: OsString,
    identity: Identity,
    file: cap_std::fs::File,
}

#[cfg(unix)]
impl LockObject {
    fn verify_at(&self, parent: &ParentContext) -> Result<(), String> {
        parent.verify()?;
        let handle_metadata = self
            .file
            .metadata()
            .map_err(|error| format!("inspect materialization lock handle: {error}"))?;
        self.identity.verify(&handle_metadata, IdentityKind::File)?;
        let path_metadata = parent
            .directory
            .symlink_metadata(&self.name)
            .map_err(|error| format!("inspect materialization lock path: {error}"))?;
        self.identity.verify(&path_metadata, IdentityKind::File)?;
        let reopened = parent
            .directory
            .open(&self.name)
            .map_err(|error| format!("reopen materialization lock through parent: {error}"))?;
        let reopened_metadata = reopened
            .metadata()
            .map_err(|error| format!("inspect reopened materialization lock: {error}"))?;
        self.identity.verify(&reopened_metadata, IdentityKind::File)
    }
}

#[cfg(unix)]
struct StageObject {
    name: OsString,
    backup_name: OsString,
    quarantine_name: OsString,
    identity: Identity,
    directory: Dir,
}

#[cfg(unix)]
impl StageObject {
    fn verify_at(&self, parent: &ParentContext, name: &OsStr) -> Result<(), String> {
        parent.verify()?;
        let path_metadata = parent
            .directory
            .symlink_metadata(name)
            .map_err(|error| format!("inspect transaction directory: {error}"))?;
        self.identity
            .verify(&path_metadata, IdentityKind::Directory)?;
        let handle_metadata = self
            .directory
            .dir_metadata()
            .map_err(|error| format!("inspect transaction directory handle: {error}"))?;
        self.identity
            .verify(&handle_metadata, IdentityKind::Directory)?;
        let reopened = parent
            .directory
            .open_dir(name)
            .map_err(|error| format!("reopen transaction directory through parent: {error}"))?;
        let reopened_metadata = reopened
            .dir_metadata()
            .map_err(|error| format!("inspect reopened transaction directory: {error}"))?;
        self.identity
            .verify(&reopened_metadata, IdentityKind::Directory)
    }
}

#[cfg(unix)]
struct RuntimeObject {
    identity: Identity,
    directory: Dir,
    top_level_directories: BTreeMap<OsString, Identity>,
}

#[cfg(unix)]
#[derive(Clone, Debug)]
struct PreservingFileObject {
    identity: Identity,
    frozen: FrozenFile,
}

#[cfg(unix)]
#[derive(Clone, Debug)]
enum PreservingObjectState {
    Absent,
    IdentityUnverified,
    Proven(PreservingFileObject),
}

#[cfg(unix)]
#[derive(Clone, Debug)]
struct PreservingPathMutation {
    path: String,
    expected_prior: Option<PreservingFileObject>,
    moved_prior: PreservingObjectState,
    installed: PreservingObjectState,
}

#[cfg(unix)]
impl PreservingPathMutation {
    fn new(path: String) -> Self {
        Self {
            path,
            expected_prior: None,
            moved_prior: PreservingObjectState::Absent,
            installed: PreservingObjectState::Absent,
        }
    }
}

#[cfg(unix)]
impl RuntimeObject {
    fn verify_at(&self, parent: &ParentContext, name: &OsStr) -> Result<(), String> {
        parent.verify()?;
        let path_metadata = parent
            .directory
            .symlink_metadata(name)
            .map_err(|error| format!("inspect existing runtime root: {error}"))?;
        self.identity
            .verify(&path_metadata, IdentityKind::Directory)?;
        let opened = self
            .directory
            .dir_metadata()
            .map_err(|error| format!("inspect existing runtime handle: {error}"))?;
        self.identity.verify(&opened, IdentityKind::Directory)?;
        let reopened = parent
            .directory
            .open_dir(name)
            .map_err(|error| format!("reopen existing runtime through parent: {error}"))?;
        let reopened_metadata = reopened
            .dir_metadata()
            .map_err(|error| format!("inspect reopened runtime: {error}"))?;
        self.identity
            .verify(&reopened_metadata, IdentityKind::Directory)?;
        for (directory_name, identity) in &self.top_level_directories {
            let current = self
                .directory
                .symlink_metadata(directory_name)
                .map_err(|error| {
                    format!(
                        "inspect existing runtime directory {}: {error}",
                        directory_name.to_string_lossy()
                    )
                })?;
            identity.verify(&current, IdentityKind::Directory)?;
            let opened = self.directory.open_dir(directory_name).map_err(|error| {
                format!(
                    "open existing runtime directory {}: {error}",
                    directory_name.to_string_lossy()
                )
            })?;
            let opened_metadata = opened.dir_metadata().map_err(|error| {
                format!(
                    "inspect existing runtime directory handle {}: {error}",
                    directory_name.to_string_lossy()
                )
            })?;
            identity.verify(&opened_metadata, IdentityKind::Directory)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn verify_transaction(
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    stage_name: &OsStr,
) -> Result<(), String> {
    lock.verify_at(parent)?;
    stage.verify_at(parent, stage_name)?;
    lock.verify_at(parent)
}

#[cfg(unix)]
struct OldArtifact {
    identity: Identity,
    directory: Dir,
}

#[cfg(unix)]
struct SetupFailure {
    context: String,
    recovery_paths: Vec<PathBuf>,
    observed_unverified_paths: Vec<PathBuf>,
}

#[cfg(unix)]
impl SetupFailure {
    fn cleaned(context: String) -> Self {
        Self {
            context,
            recovery_paths: Vec::new(),
            observed_unverified_paths: Vec::new(),
        }
    }

    fn unverified<'a>(
        context: String,
        parent: &ParentContext,
        names: impl IntoIterator<Item = &'a OsStr>,
    ) -> Self {
        Self {
            context,
            recovery_paths: Vec::new(),
            observed_unverified_paths: observe_unverified_paths(parent, names),
        }
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct CleanupFailure {
    context: String,
    recovery_paths: Vec<PathBuf>,
}

#[cfg(unix)]
impl CleanupFailure {
    fn without_recovery(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            recovery_paths: Vec::new(),
        }
    }
}

#[cfg(unix)]
impl fmt::Display for CleanupFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

#[cfg(unix)]
fn setup_failure_error(
    stage: MaterializationStage,
    target: &OutputTarget,
    mut failure: SetupFailure,
) -> MaterializationError {
    if failure.recovery_paths.is_empty() && failure.observed_unverified_paths.is_empty() {
        return MaterializationError::failed(stage, &target.resolved, failure.context);
    }
    sort_paths(&mut failure.recovery_paths);
    sort_paths(&mut failure.observed_unverified_paths);
    let context = setup_failure_context(failure.context, &failure.observed_unverified_paths);
    MaterializationError::RollbackFailed {
        stage,
        context: format!("{}: {context}", target.resolved.display()),
        guidance: "preserve and inspect the listed recovery paths; do not retry or overwrite them"
            .to_owned(),
        recovery_paths: failure.recovery_paths,
    }
}

#[cfg(unix)]
fn setup_failure_context(context: String, observed_unverified_paths: &[PathBuf]) -> String {
    if observed_unverified_paths.is_empty() {
        return context;
    }
    let label = if observed_unverified_paths.len() == 1 {
        "path"
    } else {
        "paths"
    };
    let paths = observed_unverified_paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{context}; observed unverified setup {label} (non-removable): {paths}; retry is blocked until the observed path is verified and removed manually"
    )
}

#[cfg(unix)]
fn materialize_unix(
    plan: &CompositionPlan,
    requested_output: &Path,
) -> Result<MaterializationOutcome, MaterializationError> {
    let target = validate_target(plan, requested_output)?;
    let root = open_project_root(&target).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, &target.resolved, context)
    })?;
    let parent = prepare_output_parent(root, &target).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, &target.resolved, context)
    })?;
    validate_output_root(&parent, &target.output_name).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, &target.resolved, context)
    })?;

    let lock = acquire_lock(&parent, &target, plan.store())
        .map_err(|failure| setup_failure_error(MaterializationStage::Lock, &target, failure))?;
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::AfterLockCreate,
        &HookPaths::new(&target, None),
    )
    .and_then(|()| lock.verify_at(&parent))
    {
        if let Err(cleanup) =
            remove_verified_lock(&parent, &lock, || Ok(()), |_| Ok(()), |_| Ok(()), || Ok(()))
        {
            return Err(MaterializationError::RollbackFailed {
                stage: MaterializationStage::Lock,
                context: format!(
                    "{}: {context}; rollback: remove lock: {cleanup}",
                    target.resolved.display()
                ),
                guidance:
                    "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                        .to_owned(),
                recovery_paths: cleanup.recovery_paths,
            });
        }
        return Err(MaterializationError::failed(
            MaterializationStage::Lock,
            &target.resolved,
            context,
        ));
    }
    let stage = match allocate_stage(&parent, &target, &lock, plan.store()) {
        Ok(stage) => stage,
        Err(failure)
            if failure.recovery_paths.is_empty()
                && failure.observed_unverified_paths.is_empty() =>
        {
            return finish_before_publish_failure(
                MaterializationStage::StageWrite,
                failure.context,
                &target,
                &parent,
                &lock,
                None,
                None,
            );
        }
        Err(mut failure) => {
            failure.recovery_paths.extend(locate_identity_paths(
                &parent,
                lock.identity,
                IdentityKind::File,
            ));
            return Err(setup_failure_error(
                MaterializationStage::StageWrite,
                &target,
                failure,
            ));
        }
    };

    if let Err(context) = write_frozen_plan(&target, &parent, &lock, &stage, plan) {
        return finish_before_publish_failure(
            MaterializationStage::StageWrite,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        );
    }
    if let Err(context) = verify_transaction(&parent, &lock, &stage, &stage.name)
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::BeforeStageSeal,
                &HookPaths::new(&target, Some(&stage)),
            )
        })
        .and_then(|()| verify_transaction(&parent, &lock, &stage, &stage.name))
        .and_then(|()| seal_and_compare(&parent, &stage, &stage.name, plan))
    {
        return finish_before_publish_failure(
            MaterializationStage::StageSeal,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        );
    }

    if let Err(context) = verify_transaction(&parent, &lock, &stage, &stage.name)
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::BeforeBackup,
                &HookPaths::new(&target, Some(&stage)),
            )
        })
        .and_then(|()| verify_transaction(&parent, &lock, &stage, &stage.name))
    {
        return finish_before_publish_failure(
            MaterializationStage::Backup,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        );
    }
    let old = match backup_existing_output(&parent, &target.output_name, &stage.backup_name, || {
        call_transaction_hook(
            TransactionHookPoint::BeforeBackupRename,
            &HookPaths::new(&target, Some(&stage)),
        )
    }) {
        Ok(old) => old,
        Err(context) => {
            return finish_before_publish_failure(
                MaterializationStage::Backup,
                context,
                &target,
                &parent,
                &lock,
                Some(&stage),
                None,
            );
        }
    };
    if old.is_some()
        && let Err(context) = call_transaction_hook(
            TransactionHookPoint::AfterBackupRenameBeforeVerify,
            &HookPaths::new(&target, Some(&stage)),
        )
        .and_then(|()| verify_transaction(&parent, &lock, &stage, &stage.name))
    {
        return finish_before_publish_failure(
            MaterializationStage::Backup,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            old.as_ref(),
        );
    }

    if let Err(context) = old
        .as_ref()
        .map_or(Ok(()), |old| verify_backup(&parent, &stage, old))
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::AfterBackup,
                &HookPaths::new(&target, Some(&stage)),
            )
        })
        .and_then(|()| verify_transaction(&parent, &lock, &stage, &stage.name))
    {
        return finish_before_publish_failure(
            MaterializationStage::Backup,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            old.as_ref(),
        );
    }

    if let Err(context) = verify_transaction(&parent, &lock, &stage, &stage.name)
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::BeforePublish,
                &HookPaths::new(&target, Some(&stage)),
            )
        })
        .and_then(|()| verify_transaction(&parent, &lock, &stage, &stage.name))
    {
        return finish_before_publish_failure(
            MaterializationStage::Publish,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            old.as_ref(),
        );
    }
    if let Err(context) = publish_stage(&parent, &stage, &target.output_name, || {
        call_transaction_hook(
            TransactionHookPoint::BeforePublishRename,
            &HookPaths::new(&target, Some(&stage)),
        )
    }) {
        return finish_before_publish_failure(
            MaterializationStage::Publish,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            old.as_ref(),
        );
    }
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::AfterPublishRenameBeforeVerify,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| verify_transaction(&parent, &lock, &stage, &target.output_name))
    {
        return finish_after_publish_failure(
            MaterializationStage::Publish,
            context,
            &target,
            &parent,
            &lock,
            &stage,
            old.as_ref(),
        );
    }

    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::AfterPublish,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| verify_transaction(&parent, &lock, &stage, &target.output_name))
    .and_then(|()| {
        call_transaction_hook(
            TransactionHookPoint::BeforePublishedValidation,
            &HookPaths::new(&target, Some(&stage)),
        )
    })
    .and_then(|()| verify_transaction(&parent, &lock, &stage, &target.output_name))
    .and_then(|()| seal_and_compare(&parent, &stage, &target.output_name, plan))
    {
        return finish_after_publish_failure(
            MaterializationStage::PublishedValidation,
            context,
            &target,
            &parent,
            &lock,
            &stage,
            old.as_ref(),
        );
    }
    if let Err(context) = verify_transaction(&parent, &lock, &stage, &target.output_name)
        .and_then(|()| parent.sync())
        .and_then(|()| verify_transaction(&parent, &lock, &stage, &target.output_name))
    {
        return finish_after_publish_failure(
            MaterializationStage::PublishedValidation,
            context,
            &target,
            &parent,
            &lock,
            &stage,
            old.as_ref(),
        );
    }

    let outcome = MaterializationOutcome::new_committed(
        plan,
        target.requested.clone(),
        target.resolved.clone(),
    );
    let mut cleanup_errors = Vec::new();
    let mut recovery_paths = Vec::new();
    if let Some(old) = old.as_ref() {
        let backup_preflight = verify_transaction(&parent, &lock, &stage, &target.output_name)
            .and_then(|()| {
                call_transaction_hook(
                    TransactionHookPoint::BeforeBackupCleanup,
                    &HookPaths::new(&target, Some(&stage)),
                )
            })
            .and_then(|()| verify_transaction(&parent, &lock, &stage, &target.output_name));
        match backup_preflight {
            Err(context) => {
                cleanup_errors.push(format!("backup: {context}"));
                recovery_paths.extend(locate_identity_paths(
                    &parent,
                    old.identity,
                    IdentityKind::Directory,
                ));
            }
            Ok(()) => {
                if let Err(failure) = remove_verified_directory(
                    &parent,
                    &stage.backup_name,
                    old.identity,
                    &old.directory,
                    (
                        || {
                            call_transaction_hook(
                                TransactionHookPoint::AfterBackupCleanupVerify,
                                &HookPaths::new(&target, Some(&stage)),
                            )?;
                            call_transaction_hook(
                                TransactionHookPoint::BeforeBackupCleanupMutationSync,
                                &HookPaths::new(&target, Some(&stage)),
                            )?;
                            verify_transaction(&parent, &lock, &stage, &target.output_name)
                        },
                        |_| Ok(()),
                        |tombstone| {
                            call_transaction_hook(
                                TransactionHookPoint::AfterBackupCleanupTombstoneVerify,
                                &HookPaths::with_cleanup_tombstone(
                                    &target,
                                    Some(&stage),
                                    tombstone,
                                ),
                            )?;
                            verify_transaction(&parent, &lock, &stage, &target.output_name)
                        },
                        || {
                            call_transaction_hook(
                                TransactionHookPoint::AfterBackupCleanupDeletionSync,
                                &HookPaths::new(&target, Some(&stage)),
                            )
                        },
                    ),
                ) {
                    cleanup_errors.push(format!("backup: {}", failure.context));
                    recovery_paths.extend(failure.recovery_paths);
                }
            }
        }
    }
    let lock_preflight = lock.verify_at(&parent).and_then(|()| {
        call_transaction_hook(
            TransactionHookPoint::BeforeLockCleanup,
            &HookPaths::new(&target, Some(&stage)),
        )
    });
    match lock_preflight {
        Err(context) => {
            cleanup_errors.push(format!("lock: {context}"));
            recovery_paths.extend(locate_identity_paths(
                &parent,
                lock.identity,
                IdentityKind::File,
            ));
        }
        Ok(()) => {
            if let Err(failure) = remove_verified_lock(
                &parent,
                &lock,
                || {
                    call_transaction_hook(
                        TransactionHookPoint::AfterLockCleanupVerify,
                        &HookPaths::new(&target, Some(&stage)),
                    )?;
                    call_transaction_hook(
                        TransactionHookPoint::BeforeLockCleanupMutationSync,
                        &HookPaths::new(&target, Some(&stage)),
                    )
                },
                |tombstone| {
                    call_transaction_hook(
                        TransactionHookPoint::BeforeLockCleanupTombstoneRename,
                        &HookPaths::with_cleanup_tombstone(&target, Some(&stage), tombstone),
                    )
                },
                |tombstone| {
                    call_transaction_hook(
                        TransactionHookPoint::AfterLockCleanupTombstoneVerify,
                        &HookPaths::with_cleanup_tombstone(&target, Some(&stage), tombstone),
                    )
                },
                || {
                    call_transaction_hook(
                        TransactionHookPoint::AfterLockCleanupDeletionSync,
                        &HookPaths::new(&target, Some(&stage)),
                    )
                },
            ) {
                cleanup_errors.push(format!("lock: {}", failure.context));
                recovery_paths.extend(failure.recovery_paths);
            }
        }
    }
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::FinalCleanupSync,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| parent.sync())
    {
        cleanup_errors.push(context);
    }
    if cleanup_errors.is_empty() {
        return Ok(outcome);
    }

    sort_paths(&mut recovery_paths);
    Err(MaterializationError::PublishedCleanup {
        outcome: Box::new(outcome),
        context: cleanup_errors.join("; "),
        guidance: "the new artifact is committed; inspect and remove only the listed verified recovery objects"
            .to_owned(),
        recovery_paths,
    })
}

#[cfg(unix)]
fn materialize_preserving_unix(
    plan: &CompositionPlan,
    requested_output: &Path,
) -> Result<MaterializationOutcome, MaterializationError> {
    if plan.expected_evaluation().purpose != "dev" {
        return Err(MaterializationError::failed(
            MaterializationStage::Validate,
            requested_output,
            "preserving materialization is dev-only",
        ));
    }
    let target = validate_target(plan, requested_output)?;
    if target
        .parent_relative
        .components()
        .next()
        .map(|component| component.as_os_str())
        != Some(OsStr::new(".runtime"))
    {
        return Err(MaterializationError::failed(
            MaterializationStage::Validate,
            &target.resolved,
            "preserving materialization must stay in the project .runtime tree",
        ));
    }
    let root = open_project_root(&target).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, &target.resolved, context)
    })?;
    let parent = prepare_output_parent(root, &target).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, &target.resolved, context)
    })?;
    validate_output_root(&parent, &target.output_name).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, &target.resolved, context)
    })?;
    match parent.directory.symlink_metadata(&target.output_name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            drop(parent);
            return materialize_unix(plan, requested_output);
        }
        Err(error) => {
            return Err(MaterializationError::failed(
                MaterializationStage::Validate,
                &target.resolved,
                format!("inspect existing runtime root: {error}"),
            ));
        }
        Ok(metadata) => {
            Identity::capture(&metadata, IdentityKind::Directory).map_err(|context| {
                MaterializationError::failed(
                    MaterializationStage::Validate,
                    &target.resolved,
                    format!("existing runtime root: {context}"),
                )
            })?;
        }
    }

    let lock = acquire_lock(&parent, &target, plan.store())
        .map_err(|failure| setup_failure_error(MaterializationStage::Lock, &target, failure))?;
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::AfterLockCreate,
        &HookPaths::new(&target, None),
    )
    .and_then(|()| lock.verify_at(&parent))
    {
        return Err(preserving_precommit_failure(
            MaterializationStage::Lock,
            context,
            &target,
            &parent,
            &lock,
            None,
            None,
        ));
    }
    let stage = match allocate_stage(&parent, &target, &lock, plan.store()) {
        Ok(stage) => stage,
        Err(failure) => {
            return Err(preserving_precommit_failure(
                MaterializationStage::StageWrite,
                failure.context,
                &target,
                &parent,
                &lock,
                None,
                None,
            ));
        }
    };
    if let Err(context) = write_frozen_files(&target, &parent, &lock, &stage, plan.files(), false) {
        return Err(preserving_precommit_failure(
            MaterializationStage::StageWrite,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        ));
    }
    if let Err(context) = verify_transaction(&parent, &lock, &stage, &stage.name)
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::BeforeStageSeal,
                &HookPaths::new(&target, Some(&stage)),
            )
        })
        .and_then(|()| seal_and_compare(&parent, &stage, &stage.name, plan))
    {
        return Err(preserving_precommit_failure(
            MaterializationStage::StageSeal,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        ));
    }

    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::BeforePreservingSnapshot,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| verify_transaction(&parent, &lock, &stage, &stage.name))
    {
        return Err(preserving_precommit_failure(
            MaterializationStage::Backup,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        ));
    }
    let (runtime, prior_files) = match open_preserving_runtime(&parent, &target.output_name) {
        Ok(snapshot) => snapshot,
        Err(context) => {
            return Err(preserving_precommit_failure(
                MaterializationStage::Backup,
                context,
                &target,
                &parent,
                &lock,
                Some(&stage),
                None,
            ));
        }
    };
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::AfterPreservingSnapshot,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| {
        verify_preserving_transaction(&parent, &lock, &stage, None, &runtime, &target.output_name)
    }) {
        return Err(preserving_precommit_failure(
            MaterializationStage::Backup,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        ));
    }

    let managed = frozen_files_by_path(plan.files());
    let prior = frozen_files_by_path(&prior_files);
    let unmanaged = prior_files
        .iter()
        .filter(|file| !managed.contains_key(&file.path))
        .cloned()
        .collect::<Vec<_>>();
    let expected_files = match canonical_preserving_inventory(plan.files(), &unmanaged) {
        Ok(files) => files,
        Err(context) => {
            return Err(preserving_precommit_failure(
                MaterializationStage::StageSeal,
                context,
                &target,
                &parent,
                &lock,
                Some(&stage),
                None,
            ));
        }
    };
    let desired_hash = match super::tree::root_hash(&expected_files) {
        Ok(hash) => hash,
        Err(error) => {
            return Err(preserving_precommit_failure(
                MaterializationStage::StageSeal,
                format!("hash expected preserving inventory: {error}"),
                &target,
                &parent,
                &lock,
                Some(&stage),
                None,
            ));
        }
    };
    if let Err(context) = write_frozen_files(&target, &parent, &lock, &stage, &unmanaged, false) {
        return Err(preserving_precommit_failure(
            MaterializationStage::StageWrite,
            format!("merge unmanaged runtime into stage: {context}"),
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        ));
    }
    if let Err(context) =
        verify_preserving_merged_stage(&parent, &stage, &expected_files, &desired_hash)
    {
        return Err(preserving_precommit_failure(
            MaterializationStage::StageSeal,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            None,
        ));
    }
    let desired = frozen_files_by_path(&expected_files);
    let changed_paths = preserving_changed_paths(plan.files(), &prior);
    let prior_changed = changed_paths
        .iter()
        .filter_map(|path| prior.get(path).cloned())
        .collect::<Vec<_>>();
    let recovery = if prior_changed.is_empty() {
        None
    } else {
        match allocate_preserving_recovery(&parent, &lock, &stage) {
            Ok(recovery) => Some(recovery),
            Err(context) => {
                return Err(preserving_precommit_failure(
                    MaterializationStage::Backup,
                    context,
                    &target,
                    &parent,
                    &lock,
                    Some(&stage),
                    None,
                ));
            }
        }
    };

    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::BeforePreservingPublish,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| {
        verify_preserving_transaction(
            &parent,
            &lock,
            &stage,
            recovery.as_ref(),
            &runtime,
            &target.output_name,
        )
    }) {
        return Err(preserving_precommit_failure(
            MaterializationStage::Publish,
            context,
            &target,
            &parent,
            &lock,
            Some(&stage),
            recovery.as_ref(),
        ));
    }

    let mut mutations = Vec::new();
    for path in &changed_paths {
        mutations.push(PreservingPathMutation::new(path.clone()));
        let mutation = mutations
            .last_mut()
            .expect("a preserving path mutation was just appended");
        let result = verify_preserving_transaction(
            &parent,
            &lock,
            &stage,
            recovery.as_ref(),
            &runtime,
            &target.output_name,
        )
        .and_then(|()| verify_runtime_file(&runtime, path, prior.get(path)))
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::BeforePreservingFilePublish,
                &HookPaths::with_runtime_path(&target, Some(&stage), path),
            )
        })
        .and_then(|()| {
            let expected = desired
                .get(path)
                .ok_or_else(|| format!("managed path {path} is absent from expected inventory"))?;
            publish_preserving_file(
                &target,
                &parent,
                &lock,
                &stage,
                recovery.as_ref(),
                &runtime,
                &target.output_name,
                path,
                prior.get(path),
                expected,
                mutation,
            )
        });
        if let Err(context) = result {
            return Err(finish_preserving_publication_failure(
                MaterializationStage::Publish,
                context,
                &target,
                &parent,
                &lock,
                &stage,
                recovery.as_ref(),
                &runtime,
                &mut mutations,
            ));
        }
        let post_rename = call_transaction_hook(
            TransactionHookPoint::AfterPreservingFileRenameBeforeVerify,
            &HookPaths::with_runtime_path(&target, Some(&stage), path),
        )
        .and_then(|()| {
            verify_preserving_transaction(
                &parent,
                &lock,
                &stage,
                recovery.as_ref(),
                &runtime,
                &target.output_name,
            )
        })
        .and_then(|()| {
            let expected = desired
                .get(path)
                .ok_or_else(|| format!("managed path {path} is absent from expected inventory"))?;
            let installed = match &mutations
                .last()
                .expect("published path has mutation state")
                .installed
            {
                PreservingObjectState::Proven(installed) => installed,
                PreservingObjectState::Absent | PreservingObjectState::IdentityUnverified => {
                    return Err(format!(
                        "published path {path} lacks exact installed identity proof"
                    ));
                }
            };
            if installed.frozen != *expected {
                return Err(format!(
                    "published path {path} differs from immutable expected inventory"
                ));
            }
            verify_preserving_file_object(
                &runtime.directory,
                path,
                TreeKind::Source,
                installed,
                "published runtime",
            )
        })
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::AfterPreservingFilePublish,
                &HookPaths::with_runtime_path(&target, Some(&stage), path),
            )
        });
        if let Err(context) = post_rename {
            return Err(finish_preserving_publication_failure(
                MaterializationStage::Publish,
                context,
                &target,
                &parent,
                &lock,
                &stage,
                recovery.as_ref(),
                &runtime,
                &mut mutations,
            ));
        }
    }

    let validation = call_transaction_hook(
        TransactionHookPoint::BeforePreservingPublishedValidation,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| {
        verify_preserving_transaction(
            &parent,
            &lock,
            &stage,
            recovery.as_ref(),
            &runtime,
            &target.output_name,
        )
    })
    .and_then(|()| scan_runtime_matches(&runtime, &expected_files, &desired_hash))
    .and_then(|()| verify_runtime_changed_file_modes(&runtime, &changed_paths, &desired))
    .and_then(|()| {
        verify_preserving_transaction(
            &parent,
            &lock,
            &stage,
            recovery.as_ref(),
            &runtime,
            &target.output_name,
        )
    });
    if let Err(context) = validation {
        return Err(finish_preserving_publication_failure(
            MaterializationStage::PublishedValidation,
            context,
            &target,
            &parent,
            &lock,
            &stage,
            recovery.as_ref(),
            &runtime,
            &mut mutations,
        ));
    }

    let outcome = MaterializationOutcome::new_committed_with_hash(
        plan,
        target.requested.clone(),
        target.resolved.clone(),
        desired_hash,
    );
    match cleanup_preserving_transaction(&target, &parent, &lock, Some(&stage), recovery.as_ref()) {
        Ok(()) => Ok(outcome),
        Err(failure) => {
            let recovery_paths = preserving_recovery_paths(
                &parent,
                &lock,
                Some(&stage),
                recovery.as_ref(),
                failure.recovery_paths,
            );
            Err(MaterializationError::PublishedCleanup {
                outcome: Box::new(outcome),
                context: preserving_failure_context(
                    failure.context,
                    &parent,
                    &lock,
                    Some(&stage),
                    recovery.as_ref(),
                    &recovery_paths,
                ),
                guidance: "the preserving runtime is committed; inspect and remove only the listed verified recovery objects"
                    .to_owned(),
                recovery_paths,
            })
        }
    }
}

#[cfg(unix)]
fn frozen_files_by_path(files: &[FrozenFile]) -> BTreeMap<String, FrozenFile> {
    files
        .iter()
        .cloned()
        .map(|file| (file.path.clone(), file))
        .collect()
}

#[cfg(unix)]
fn canonical_preserving_inventory(
    managed: &[FrozenFile],
    unmanaged: &[FrozenFile],
) -> Result<Vec<FrozenFile>, String> {
    let mut expected = BTreeMap::new();
    for file in managed.iter().chain(unmanaged) {
        if expected.insert(file.path.clone(), file.clone()).is_some() {
            return Err(format!(
                "duplicate path in expected preserving inventory: {}",
                file.path
            ));
        }
    }
    Ok(expected.into_values().collect())
}

#[cfg(unix)]
fn preserving_changed_paths(
    managed: &[FrozenFile],
    prior: &BTreeMap<String, FrozenFile>,
) -> Vec<String> {
    let mut paths = managed
        .iter()
        .filter(|file| {
            prior
                .get(&file.path)
                .is_none_or(|existing| existing.bytes != file.bytes || existing.mode != file.mode)
        })
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

#[cfg(unix)]
fn open_preserving_runtime(
    parent: &ParentContext,
    name: &OsStr,
) -> Result<(RuntimeObject, Vec<FrozenFile>), String> {
    parent.verify()?;
    let metadata = parent
        .directory
        .symlink_metadata(name)
        .map_err(|error| format!("inspect existing runtime root: {error}"))?;
    let identity = Identity::capture(&metadata, IdentityKind::Directory)?;
    let directory = parent
        .directory
        .open_dir(name)
        .map_err(|error| format!("open existing runtime root: {error}"))?;
    let opened = directory
        .dir_metadata()
        .map_err(|error| format!("inspect existing runtime handle: {error}"))?;
    identity.verify(&opened, IdentityKind::Directory)?;
    let scan = freeze_opened_tree(&directory, TreeKind::Store)
        .map_err(|error| format!("scan existing runtime: {error}"))?;
    let mut top_level_directories = BTreeMap::new();
    for path in &scan.directories {
        if path.contains('/') {
            continue;
        }
        let name = OsString::from(path);
        let metadata = directory
            .symlink_metadata(&name)
            .map_err(|error| format!("inspect runtime directory {path}: {error}"))?;
        top_level_directories.insert(name, Identity::capture(&metadata, IdentityKind::Directory)?);
    }
    let runtime = RuntimeObject {
        identity,
        directory,
        top_level_directories,
    };
    runtime.verify_at(parent, name)?;
    Ok((runtime, scan.tree.files))
}

#[cfg(unix)]
fn verify_preserving_transaction(
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    recovery: Option<&StageObject>,
    runtime: &RuntimeObject,
    output_name: &OsStr,
) -> Result<(), String> {
    verify_transaction(parent, lock, stage, &stage.name)?;
    if let Some(recovery) = recovery {
        recovery.verify_at(parent, &recovery.name)?;
    }
    runtime.verify_at(parent, output_name)?;
    lock.verify_at(parent)
}

#[cfg(unix)]
fn scan_transaction_directory(
    parent: &ParentContext,
    directory: &StageObject,
    name: &OsStr,
) -> Result<OpenedTreeScan, String> {
    directory.verify_at(parent, name)?;
    let scan = freeze_opened_tree(&directory.directory, TreeKind::Source)
        .map_err(|error| format!("scan transaction directory: {error}"))?;
    directory.verify_at(parent, name)?;
    Ok(scan)
}

#[cfg(unix)]
fn verify_preserving_merged_stage(
    parent: &ParentContext,
    stage: &StageObject,
    expected: &[FrozenFile],
    expected_hash: &str,
) -> Result<(), String> {
    let scan = scan_transaction_directory(parent, stage, &stage.name)?;
    if scan.tree.files != expected {
        return Err("merged preserving stage differs from immutable expected inventory".to_owned());
    }
    if scan.tree.root_sha256.as_deref() != Some(expected_hash) {
        return Err("merged preserving stage hash differs from expected inventory".to_owned());
    }
    verify_exact_artifact_modes(&stage.directory, expected, &scan.directories)?;
    stage.verify_at(parent, &stage.name)
}

#[cfg(unix)]
fn allocate_preserving_recovery(
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
) -> Result<StageObject, String> {
    verify_transaction(parent, lock, stage, &stage.name)?;
    let name = stage.backup_name.clone();
    if object_exists(&parent.directory, &name)? {
        return Err("reserved preserving recovery path is occupied".to_owned());
    }
    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    parent
        .directory
        .create_dir_with(&name, &builder)
        .map_err(|error| format!("create preserving recovery: {error}"))?;
    let metadata = parent
        .directory
        .symlink_metadata(&name)
        .map_err(|error| format!("inspect preserving recovery: {error}"))?;
    let created = Identity::capture(&metadata, IdentityKind::Directory)?;
    parent
        .directory
        .set_permissions(&name, Permissions::from_mode(0o700))
        .map_err(|error| format!("set preserving recovery mode: {error}"))?;
    let metadata = parent
        .directory
        .symlink_metadata(&name)
        .map_err(|error| format!("reinspect preserving recovery: {error}"))?;
    created.verify_object(&metadata, IdentityKind::Directory)?;
    let identity = Identity::capture(&metadata, IdentityKind::Directory)?;
    if metadata.mode() & 0o7777 != 0o700 {
        return Err("preserving recovery mode is not 0700".to_owned());
    }
    let directory = parent
        .directory
        .open_dir(&name)
        .map_err(|error| format!("open preserving recovery: {error}"))?;
    let opened = directory
        .dir_metadata()
        .map_err(|error| format!("inspect preserving recovery handle: {error}"))?;
    identity.verify(&opened, IdentityKind::Directory)?;
    parent.sync()?;
    verify_transaction(parent, lock, stage, &stage.name)?;
    let recovery = StageObject {
        name,
        backup_name: OsString::new(),
        quarantine_name: OsString::new(),
        identity,
        directory,
    };
    recovery.verify_at(parent, &recovery.name)?;
    Ok(recovery)
}

#[cfg(unix)]
fn verify_runtime_file(
    runtime: &RuntimeObject,
    path: &str,
    expected: Option<&FrozenFile>,
) -> Result<(), String> {
    let scan = freeze_opened_tree(&runtime.directory, TreeKind::Store)
        .map_err(|error| format!("scan runtime before path mutation: {error}"))?;
    let current = scan.tree.files.iter().find(|file| file.path == path);
    match (current, expected) {
        (None, None) => Ok(()),
        (Some(current), Some(expected)) if current == expected => Ok(()),
        _ => Err(format!("runtime file {path} changed after snapshot")),
    }
}

#[cfg(unix)]
fn verify_runtime_changed_file_modes(
    runtime: &RuntimeObject,
    changed_paths: &[String],
    desired: &BTreeMap<String, FrozenFile>,
) -> Result<(), String> {
    for path in changed_paths {
        let expected = desired
            .get(path)
            .ok_or_else(|| format!("changed path {path} is absent from expected inventory"))?;
        verify_exact_frozen_file_mode(&runtime.directory, expected)?;
    }
    Ok(())
}

#[cfg(unix)]
fn capture_preserving_file_object(
    directory: &Dir,
    path: &str,
    kind: TreeKind,
    context: &str,
) -> Result<PreservingFileObject, String> {
    let before = directory
        .symlink_metadata(path)
        .map_err(|error| format!("inspect {context} path {path}: {error}"))?;
    let identity = Identity::capture(&before, IdentityKind::File)?;
    let opened = directory
        .open(path)
        .map_err(|error| format!("open {context} path {path}: {error}"))?;
    let opened_before = opened
        .metadata()
        .map_err(|error| format!("inspect opened {context} path {path}: {error}"))?;
    identity.verify(&opened_before, IdentityKind::File)?;
    let scan = freeze_opened_tree(directory, kind)
        .map_err(|error| format!("scan {context} while proving {path}: {error}"))?;
    let frozen = scan
        .tree
        .files
        .into_iter()
        .find(|file| file.path == path)
        .ok_or_else(|| format!("{context} path {path} disappeared during proof"))?;
    let after = directory
        .symlink_metadata(path)
        .map_err(|error| format!("reinspect {context} path {path}: {error}"))?;
    identity.verify(&after, IdentityKind::File)?;
    let opened_after = opened
        .metadata()
        .map_err(|error| format!("reinspect opened {context} path {path}: {error}"))?;
    identity.verify(&opened_after, IdentityKind::File)?;
    Ok(PreservingFileObject { identity, frozen })
}

#[cfg(unix)]
fn verify_preserving_file_object(
    directory: &Dir,
    path: &str,
    kind: TreeKind,
    expected: &PreservingFileObject,
    context: &str,
) -> Result<(), String> {
    let current = capture_preserving_file_object(directory, path, kind, context)?;
    if current.identity != expected.identity {
        return Err(format!("{context} path {path} identity or mode changed"));
    }
    if current.frozen != expected.frozen {
        return Err(format!("{context} path {path} bytes or Git mode changed"));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_preserving_file_identity(
    directory: &Dir,
    path: &str,
    expected: Identity,
    context: &str,
) -> Result<(), String> {
    let metadata = directory
        .symlink_metadata(path)
        .map_err(|error| format!("inspect {context} path {path}: {error}"))?;
    expected
        .verify_object(&metadata, IdentityKind::File)
        .map_err(|error| format!("{context} path {path}: {error}"))?;
    let opened = directory
        .open(path)
        .map_err(|error| format!("open {context} path {path}: {error}"))?;
    let opened_metadata = opened
        .metadata()
        .map_err(|error| format!("inspect opened {context} path {path}: {error}"))?;
    expected
        .verify_object(&opened_metadata, IdentityKind::File)
        .map_err(|error| format!("opened {context} path {path}: {error}"))
}

#[cfg(unix)]
fn verify_preserving_rollback_candidate(
    directory: &Dir,
    path: &str,
    kind: TreeKind,
    expected: &PreservingFileObject,
    context: &str,
) -> Result<(), String> {
    verify_preserving_file_identity(directory, path, expected.identity, context)?;
    let current = capture_preserving_file_object(directory, path, kind, context)?;
    if current.identity.device != expected.identity.device
        || current.identity.inode != expected.identity.inode
        || current.identity.kind != expected.identity.kind
    {
        return Err(format!("{context} path {path} object identity changed"));
    }
    if current.frozen != expected.frozen {
        return Err(format!("{context} path {path} bytes or Git mode changed"));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_preserving_path_absent(directory: &Dir, path: &str, context: &str) -> Result<(), String> {
    match directory.symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!("{context} path {path} is occupied")),
        Err(error) => Err(format!("inspect {context} path {path}: {error}")),
    }
}

#[cfg(unix)]
fn ensure_capability_directory(
    root: &Dir,
    relative: &Path,
    requested_mode: u32,
    context: &str,
) -> Result<Dir, String> {
    let mut directory = root
        .try_clone()
        .map_err(|error| format!("clone {context} capability: {error}"))?;
    let mut traversed = PathBuf::new();
    for component in relative.components() {
        let name = component.as_os_str();
        traversed.push(name);
        let metadata = match directory.symlink_metadata(name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                directory.create_dir(name).map_err(|error| {
                    format!(
                        "create {context} directory {}: {error}",
                        traversed.display()
                    )
                })?;
                directory
                    .set_permissions(name, Permissions::from_mode(requested_mode))
                    .map_err(|error| {
                        format!(
                            "set {context} directory mode {}: {error}",
                            traversed.display()
                        )
                    })?;
                directory.symlink_metadata(name).map_err(|error| {
                    format!(
                        "inspect {context} directory {}: {error}",
                        traversed.display()
                    )
                })?
            }
            Err(error) => {
                return Err(format!(
                    "inspect {context} directory {}: {error}",
                    traversed.display()
                ));
            }
        };
        let identity = Identity::capture(&metadata, IdentityKind::Directory)?;
        let child = directory.open_dir(name).map_err(|error| {
            format!("open {context} directory {}: {error}", traversed.display())
        })?;
        let opened = child.dir_metadata().map_err(|error| {
            format!(
                "inspect {context} directory handle {}: {error}",
                traversed.display()
            )
        })?;
        identity.verify(&opened, IdentityKind::Directory)?;
        let current = directory.symlink_metadata(name).map_err(|error| {
            format!(
                "verify {context} directory {}: {error}",
                traversed.display()
            )
        })?;
        identity.verify(&current, IdentityKind::Directory)?;
        directory = child;
    }
    Ok(directory)
}

#[cfg(unix)]
pub(crate) fn open_capability_directory(
    root: &Dir,
    relative: &Path,
    context: &str,
) -> Result<Dir, String> {
    let mut directory = root
        .try_clone()
        .map_err(|error| format!("clone {context} capability: {error}"))?;
    let mut traversed = PathBuf::new();
    for component in relative.components() {
        let name = component.as_os_str();
        traversed.push(name);
        let metadata = directory.symlink_metadata(name).map_err(|error| {
            format!(
                "inspect existing {context} directory {}: {error}",
                traversed.display()
            )
        })?;
        let identity = Identity::capture(&metadata, IdentityKind::Directory)?;
        let child = directory.open_dir(name).map_err(|error| {
            format!(
                "open existing {context} directory {}: {error}",
                traversed.display()
            )
        })?;
        let opened = child.dir_metadata().map_err(|error| {
            format!(
                "inspect opened {context} directory {}: {error}",
                traversed.display()
            )
        })?;
        identity.verify(&opened, IdentityKind::Directory)?;
        let current = directory.symlink_metadata(name).map_err(|error| {
            format!(
                "verify existing {context} directory {}: {error}",
                traversed.display()
            )
        })?;
        identity.verify(&current, IdentityKind::Directory)?;
        directory = child;
    }
    Ok(directory)
}

#[cfg(unix)]
fn ensure_runtime_directory(runtime: &RuntimeObject, relative: &Path) -> Result<Dir, String> {
    ensure_capability_directory(&runtime.directory, relative, 0o755, "runtime")
}

#[cfg(unix)]
fn verify_preserving_stage_file(
    parent: &ParentContext,
    stage: &StageObject,
    path: &str,
    expected: &FrozenFile,
) -> Result<(), String> {
    if expected.path != path {
        return Err(format!(
            "expected preserving path {} does not match requested path {path}",
            expected.path
        ));
    }
    stage.verify_at(parent, &stage.name)?;
    let scan = freeze_opened_tree(&stage.directory, TreeKind::Source)
        .map_err(|error| format!("scan preserving stage before file rename: {error}"))?;
    let current = scan.tree.files.iter().find(|file| file.path == path);
    if current != Some(expected) {
        return Err(format!(
            "managed stage file {path} differs from expected inventory before rename"
        ));
    }
    verify_exact_frozen_file_mode(&stage.directory, expected)?;
    stage.verify_at(parent, &stage.name)
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn publish_preserving_file(
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    recovery: Option<&StageObject>,
    runtime: &RuntimeObject,
    output_name: &OsStr,
    path: &str,
    prior: Option<&FrozenFile>,
    expected: &FrozenFile,
    mutation: &mut PreservingPathMutation,
) -> Result<(), String> {
    let relative = Path::new(path);
    let parent_path = relative
        .parent()
        .ok_or_else(|| format!("managed runtime path has no parent: {path}"))?;
    let _directory = if prior.is_some() {
        open_capability_directory(&runtime.directory, parent_path, "runtime")?
    } else {
        ensure_runtime_directory(runtime, parent_path)?
    };
    call_transaction_hook(
        TransactionHookPoint::BeforePreservingFileRename,
        &HookPaths::with_runtime_path(target, Some(stage), path),
    )?;
    verify_preserving_transaction(parent, lock, stage, recovery, runtime, output_name)?;
    verify_runtime_file(runtime, path, prior)?;
    verify_preserving_stage_file(parent, stage, path, expected)?;
    let staged = capture_preserving_file_object(
        &stage.directory,
        path,
        TreeKind::Source,
        "managed preserving stage",
    )?;
    if staged.frozen != *expected {
        return Err(format!(
            "managed stage file {path} differs from immutable expected inventory"
        ));
    }
    mutation.expected_prior = match prior {
        Some(prior) => {
            let expected_prior = capture_preserving_file_object(
                &runtime.directory,
                path,
                TreeKind::Source,
                "expected prior runtime",
            )?;
            if expected_prior.frozen != *prior {
                return Err(format!("runtime file {path} changed during prior proof"));
            }
            Some(expected_prior)
        }
        None => {
            verify_preserving_path_absent(&runtime.directory, path, "runtime destination")?;
            None
        }
    };
    call_transaction_hook(
        TransactionHookPoint::AfterPreservingPriorProofBeforeMove,
        &HookPaths::with_runtime_path(target, Some(stage), path),
    )?;
    verify_preserving_transaction(parent, lock, stage, recovery, runtime, output_name)?;
    if let Some(expected_prior) = mutation.expected_prior.as_ref() {
        let recovery = recovery
            .ok_or_else(|| format!("preserving recovery is missing prior runtime file {path}"))?;
        let recovery_parent =
            ensure_capability_directory(&recovery.directory, parent_path, 0o700, "recovery")?;
        verify_preserving_path_absent(&recovery.directory, path, "recovery destination")?;
        rename_noreplace_between(&runtime.directory, relative, &recovery.directory, relative)
            .map_err(|error| format!("move actual runtime file {path} to recovery: {error}"))?;
        mutation.moved_prior = PreservingObjectState::IdentityUnverified;
        sync_directory(&_directory)
            .map_err(|error| format!("sync runtime after moving prior file {path}: {error}"))?;
        sync_directory(&recovery_parent)
            .map_err(|error| format!("sync recovery after moving prior file {path}: {error}"))?;
        let actual = capture_preserving_file_object(
            &recovery.directory,
            path,
            TreeKind::Source,
            "actual moved prior",
        )?;
        mutation.moved_prior = PreservingObjectState::Proven(actual.clone());
        if actual.identity != expected_prior.identity || actual.frozen != expected_prior.frozen {
            return Err(format!(
                "actual moved runtime file {path} differs from the expected prior object"
            ));
        }
        call_transaction_hook(
            TransactionHookPoint::AfterPreservingPriorMoveBeforeInstall,
            &HookPaths::with_runtime_path(target, Some(stage), path),
        )?;
    }
    call_transaction_hook(
        TransactionHookPoint::BeforePreservingInstallRename,
        &HookPaths::with_runtime_path(target, Some(stage), path),
    )?;
    verify_preserving_transaction(parent, lock, stage, recovery, runtime, output_name)?;
    verify_preserving_file_object(
        &stage.directory,
        path,
        TreeKind::Source,
        &staged,
        "managed preserving stage",
    )?;
    verify_preserving_path_absent(&runtime.directory, path, "runtime install destination")?;
    call_transaction_hook(
        TransactionHookPoint::AfterPreservingInstallAbsenceProof,
        &HookPaths::with_runtime_path(target, Some(stage), path),
    )?;
    let stage_parent =
        ensure_capability_directory(&stage.directory, parent_path, 0o755, "preserving stage")?;
    rename_noreplace_between(&stage.directory, relative, &runtime.directory, relative)
        .map_err(|error| format!("install managed stage file {path} into runtime: {error}"))?;
    mutation.installed = PreservingObjectState::IdentityUnverified;
    sync_directory(&stage_parent)
        .map_err(|error| format!("sync stage after installing managed file {path}: {error}"))?;
    sync_directory(&_directory)
        .map_err(|error| format!("sync runtime after installing managed file {path}: {error}"))?;
    let installed = capture_preserving_file_object(
        &runtime.directory,
        path,
        TreeKind::Source,
        "installed managed runtime",
    )?;
    if installed.identity != staged.identity || installed.frozen != staged.frozen {
        return Err(format!(
            "installed managed runtime file {path} is not the exact staged object"
        ));
    }
    mutation.installed = PreservingObjectState::Proven(installed);
    Ok(())
}

#[cfg(unix)]
fn scan_runtime_matches(
    runtime: &RuntimeObject,
    expected_files: &[FrozenFile],
    expected_hash: &str,
) -> Result<(), String> {
    let scan = freeze_opened_tree(&runtime.directory, TreeKind::Source)
        .map_err(|error| format!("scan published preserving runtime: {error}"))?;
    if scan.tree.files != expected_files {
        return Err("published preserving runtime files differ from merged stage".to_owned());
    }
    if scan.tree.root_sha256.as_deref() != Some(expected_hash) {
        return Err(format!(
            "published preserving runtime hash differs from merged stage {expected_hash}"
        ));
    }
    Ok(())
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn rollback_preserving_files(
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    recovery: Option<&StageObject>,
    runtime: &RuntimeObject,
    output_name: &OsStr,
    mutations: &mut [PreservingPathMutation],
) -> Result<(), String> {
    call_transaction_hook(
        TransactionHookPoint::BeforePreservingRollback,
        &HookPaths::new(target, Some(stage)),
    )?;
    verify_preserving_transaction(parent, lock, stage, recovery, runtime, output_name)?;
    for mutation in mutations.iter_mut().rev() {
        let path = mutation.path.clone();
        let relative = Path::new(&path);
        let parent_path = relative
            .parent()
            .ok_or_else(|| format!("managed rollback path has no parent: {path}"))?;
        let runtime_parent =
            open_capability_directory(&runtime.directory, parent_path, "rollback runtime")?;
        let mut removed_candidate = false;
        match mutation.installed.clone() {
            PreservingObjectState::Absent => {}
            PreservingObjectState::IdentityUnverified => {
                return Err(format!(
                    "installed managed runtime file {path} lacks exact identity proof"
                ));
            }
            PreservingObjectState::Proven(installed) => {
                verify_preserving_rollback_candidate(
                    &runtime.directory,
                    &path,
                    TreeKind::Source,
                    &installed,
                    "installed rollback candidate",
                )?;
                let stage_parent = open_capability_directory(
                    &stage.directory,
                    parent_path,
                    "rollback preserving stage",
                )?;
                verify_preserving_path_absent(
                    &stage.directory,
                    &path,
                    "rollback stage destination",
                )?;
                rename_noreplace_between(&runtime.directory, relative, &stage.directory, relative)
                    .map_err(|error| {
                        format!("quarantine installed managed runtime file {path}: {error}")
                    })?;
                mutation.installed = PreservingObjectState::IdentityUnverified;
                sync_directory(&runtime_parent).map_err(|error| {
                    format!("sync runtime after quarantining managed file {path}: {error}")
                })?;
                sync_directory(&stage_parent).map_err(|error| {
                    format!("sync stage after quarantining managed file {path}: {error}")
                })?;
                verify_preserving_rollback_candidate(
                    &stage.directory,
                    &path,
                    TreeKind::Source,
                    &installed,
                    "quarantined rollback candidate",
                )?;
                mutation.installed = PreservingObjectState::Absent;
                removed_candidate = true;
            }
        }

        match mutation.moved_prior.clone() {
            PreservingObjectState::Absent => {
                if removed_candidate && mutation.expected_prior.is_none() {
                    verify_preserving_path_absent(
                        &runtime.directory,
                        &path,
                        "rolled-back addition destination",
                    )?;
                }
            }
            PreservingObjectState::IdentityUnverified => {
                return Err(format!(
                    "actual moved prior file {path} lacks exact identity proof"
                ));
            }
            PreservingObjectState::Proven(actual_prior) => {
                let recovery = recovery.ok_or_else(|| {
                    format!("preserving recovery is missing actual prior runtime file {path}")
                })?;
                recovery.verify_at(parent, &recovery.name)?;
                verify_preserving_file_object(
                    &recovery.directory,
                    &path,
                    TreeKind::Source,
                    &actual_prior,
                    "actual prior recovery",
                )?;
                verify_preserving_path_absent(
                    &runtime.directory,
                    &path,
                    "prior restore destination",
                )?;
                let recovery_parent = open_capability_directory(
                    &recovery.directory,
                    parent_path,
                    "rollback recovery",
                )?;
                rename_noreplace_between(
                    &recovery.directory,
                    relative,
                    &runtime.directory,
                    relative,
                )
                .map_err(|error| format!("restore actual prior runtime file {path}: {error}"))?;
                mutation.moved_prior = PreservingObjectState::IdentityUnverified;
                sync_directory(&recovery_parent).map_err(|error| {
                    format!("sync recovery after restoring prior file {path}: {error}")
                })?;
                sync_directory(&runtime_parent).map_err(|error| {
                    format!("sync runtime after restoring prior file {path}: {error}")
                })?;
                verify_preserving_file_object(
                    &runtime.directory,
                    &path,
                    TreeKind::Source,
                    &actual_prior,
                    "restored actual prior runtime",
                )?;
                mutation.moved_prior = PreservingObjectState::Absent;
            }
        }
    }
    runtime.verify_at(parent, output_name)?;
    Ok(())
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn finish_preserving_publication_failure(
    stage_kind: MaterializationStage,
    context: String,
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    recovery: Option<&StageObject>,
    runtime: &RuntimeObject,
    mutations: &mut [PreservingPathMutation],
) -> MaterializationError {
    if let Err(rollback) = rollback_preserving_files(
        target,
        parent,
        lock,
        stage,
        recovery,
        runtime,
        &target.output_name,
        mutations,
    ) {
        let recovery_paths =
            preserving_recovery_paths(parent, lock, Some(stage), recovery, Vec::new());
        return MaterializationError::RollbackFailed {
            stage: stage_kind,
            context: preserving_failure_context(
                format!(
                    "{}: {context}; preserving rollback: {rollback}",
                    target.resolved.display()
                ),
                parent,
                lock,
                Some(stage),
                recovery,
                &recovery_paths,
            ),
            guidance:
                "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                    .to_owned(),
            recovery_paths,
        };
    }
    preserving_precommit_failure(
        stage_kind,
        context,
        target,
        parent,
        lock,
        Some(stage),
        recovery,
    )
}

#[cfg(unix)]
fn preserving_precommit_failure(
    stage_kind: MaterializationStage,
    context: String,
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: Option<&StageObject>,
    recovery: Option<&StageObject>,
) -> MaterializationError {
    match cleanup_preserving_transaction(target, parent, lock, stage, recovery) {
        Ok(()) => MaterializationError::failed(stage_kind, &target.resolved, context),
        Err(cleanup) => {
            let recovery_paths =
                preserving_recovery_paths(parent, lock, stage, recovery, cleanup.recovery_paths);
            MaterializationError::RollbackFailed {
                stage: stage_kind,
                context: preserving_failure_context(
                    format!(
                        "{}: {context}; cleanup preserving transaction: {}",
                        target.resolved.display(),
                        cleanup.context
                    ),
                    parent,
                    lock,
                    stage,
                    recovery,
                    &recovery_paths,
                ),
                guidance:
                    "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                        .to_owned(),
                recovery_paths,
            }
        }
    }
}

#[cfg(unix)]
fn cleanup_preserving_transaction(
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: Option<&StageObject>,
    recovery: Option<&StageObject>,
) -> Result<(), CleanupFailure> {
    if let Some(stage) = stage {
        call_transaction_hook(
            TransactionHookPoint::BeforeStageCleanup,
            &HookPaths::new(target, Some(stage)),
        )
        .map_err(CleanupFailure::without_recovery)?;
        remove_verified_directory(
            parent,
            &stage.name,
            stage.identity,
            &stage.directory,
            (
                || {
                    call_transaction_hook(
                        TransactionHookPoint::AfterStageCleanupVerify,
                        &HookPaths::new(target, Some(stage)),
                    )
                },
                |_| Ok(()),
                |tombstone| {
                    call_transaction_hook(
                        TransactionHookPoint::AfterStageCleanupTombstoneVerify,
                        &HookPaths::with_cleanup_tombstone(target, Some(stage), tombstone),
                    )
                },
                || Ok(()),
            ),
        )?;
    }
    if let Some(recovery) = recovery {
        call_transaction_hook(
            TransactionHookPoint::BeforeBackupCleanup,
            &HookPaths::new(target, stage),
        )
        .map_err(CleanupFailure::without_recovery)?;
        remove_verified_directory(
            parent,
            &recovery.name,
            recovery.identity,
            &recovery.directory,
            (
                || {
                    call_transaction_hook(
                        TransactionHookPoint::AfterBackupCleanupVerify,
                        &HookPaths::new(target, stage),
                    )?;
                    call_transaction_hook(
                        TransactionHookPoint::BeforeBackupCleanupMutationSync,
                        &HookPaths::new(target, stage),
                    )
                },
                |_| Ok(()),
                |tombstone| {
                    call_transaction_hook(
                        TransactionHookPoint::AfterBackupCleanupTombstoneVerify,
                        &HookPaths::with_cleanup_tombstone(target, stage, tombstone),
                    )
                },
                || {
                    call_transaction_hook(
                        TransactionHookPoint::AfterBackupCleanupDeletionSync,
                        &HookPaths::new(target, stage),
                    )
                },
            ),
        )?;
    }
    call_transaction_hook(
        TransactionHookPoint::BeforeLockCleanup,
        &HookPaths::new(target, stage),
    )
    .map_err(CleanupFailure::without_recovery)?;
    remove_verified_lock(
        parent,
        lock,
        || {
            call_transaction_hook(
                TransactionHookPoint::AfterLockCleanupVerify,
                &HookPaths::new(target, stage),
            )?;
            call_transaction_hook(
                TransactionHookPoint::BeforeLockCleanupMutationSync,
                &HookPaths::new(target, stage),
            )
        },
        |tombstone| {
            call_transaction_hook(
                TransactionHookPoint::BeforeLockCleanupTombstoneRename,
                &HookPaths::with_cleanup_tombstone(target, stage, tombstone),
            )
        },
        |tombstone| {
            call_transaction_hook(
                TransactionHookPoint::AfterLockCleanupTombstoneVerify,
                &HookPaths::with_cleanup_tombstone(target, stage, tombstone),
            )
        },
        || {
            call_transaction_hook(
                TransactionHookPoint::AfterLockCleanupDeletionSync,
                &HookPaths::new(target, stage),
            )
        },
    )?;
    call_transaction_hook(
        TransactionHookPoint::FinalCleanupSync,
        &HookPaths::new(target, stage),
    )
    .and_then(|()| parent.sync())
    .map_err(CleanupFailure::without_recovery)
}

#[cfg(unix)]
fn preserving_recovery_paths(
    parent: &ParentContext,
    lock: &LockObject,
    stage: Option<&StageObject>,
    recovery: Option<&StageObject>,
    mut paths: Vec<PathBuf>,
) -> Vec<PathBuf> {
    if parent.verify().is_err() {
        return Vec::new();
    }
    paths.extend(locate_identity_paths(
        parent,
        lock.identity,
        IdentityKind::File,
    ));
    if let Some(stage) = stage {
        paths.extend(locate_identity_paths(
            parent,
            stage.identity,
            IdentityKind::Directory,
        ));
    }
    if let Some(recovery) = recovery {
        paths.extend(locate_identity_paths(
            parent,
            recovery.identity,
            IdentityKind::Directory,
        ));
    }
    sort_paths(&mut paths);
    paths
}

#[cfg(unix)]
fn preserving_failure_context(
    context: String,
    parent: &ParentContext,
    lock: &LockObject,
    stage: Option<&StageObject>,
    recovery: Option<&StageObject>,
    recovery_paths: &[PathBuf],
) -> String {
    let mut observed = Vec::new();
    for (name, identity, kind) in
        std::iter::once((lock.name.as_os_str(), lock.identity, IdentityKind::File))
            .chain(stage.into_iter().map(|stage| {
                (
                    stage.name.as_os_str(),
                    stage.identity,
                    IdentityKind::Directory,
                )
            }))
            .chain(recovery.into_iter().map(|recovery| {
                (
                    recovery.name.as_os_str(),
                    recovery.identity,
                    IdentityKind::Directory,
                )
            }))
    {
        let proven_at_expected_path = parent
            .directory
            .symlink_metadata(name)
            .ok()
            .is_some_and(|metadata| identity.verify(&metadata, kind).is_ok())
            && parent.verify().is_ok();
        let absolute = parent.absolute(name);
        if !proven_at_expected_path && !recovery_paths.contains(&absolute) {
            observed.push(absolute);
        }
    }
    sort_paths(&mut observed);
    if observed.is_empty() {
        context
    } else {
        let paths = observed
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        format!("{context}; observed unverified transaction path (non-removable): {paths}")
    }
}

#[cfg(unix)]
fn validate_target(
    plan: &CompositionPlan,
    requested_output: &Path,
) -> Result<OutputTarget, MaterializationError> {
    validate_path_bytes(requested_output).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, requested_output, context)
    })?;
    let project_root = plan.repository().project_root.clone();
    let canonical_root = project_root.canonicalize().map_err(|error| {
        MaterializationError::failed(
            MaterializationStage::Validate,
            requested_output,
            format!("canonicalize frozen project root: {error}"),
        )
    })?;
    if canonical_root.as_os_str() != project_root.as_os_str() {
        return Err(MaterializationError::failed(
            MaterializationStage::Validate,
            requested_output,
            "frozen project root is no longer canonical",
        ));
    }

    let absolute = if requested_output.is_absolute() {
        requested_output.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| {
                MaterializationError::failed(
                    MaterializationStage::Validate,
                    requested_output,
                    format!("resolve current working directory: {error}"),
                )
            })?
            .join(requested_output)
    };
    let resolved = clean_absolute(&absolute).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Validate, requested_output, context)
    })?;
    let relative = resolved.strip_prefix(&project_root).map_err(|_| {
        resolved_validation_error(
            requested_output,
            &resolved,
            "output must stay inside the project .runtime or dist tree",
        )
    })?;

    for input in [
        project_root.join("src"),
        project_root.join("stores").join(plan.store()),
        project_root.join("overlays"),
    ] {
        if resolved.starts_with(&input) || input.starts_with(&resolved) {
            return Err(resolved_validation_error(
                requested_output,
                &resolved,
                format!("output overlaps input root {}", input.display()),
            ));
        }
    }

    let components = relative
        .components()
        .map(|component| component.as_os_str().to_owned())
        .collect::<Vec<_>>();
    if components.len() < 2 {
        return Err(resolved_validation_error(
            requested_output,
            &resolved,
            "output must be a store-scoped path inside project .runtime or dist",
        ));
    }
    if !matches!(components[0].to_str(), Some(".runtime" | "dist")) {
        return Err(resolved_validation_error(
            requested_output,
            &resolved,
            "output must stay inside the project .runtime or dist tree",
        ));
    }
    if components.last().map(OsString::as_os_str) != Some(OsStr::new(plan.store())) {
        return Err(resolved_validation_error(
            requested_output,
            &resolved,
            "output must end with the evaluated store",
        ));
    }
    if plan.preflight_status() == PreflightStatus::ReviewOnly
        && components[0] != OsStr::new(".runtime")
    {
        return Err(MaterializationError::failed_with_guidance(
            MaterializationStage::Validate,
            requested_output,
            format!(
                "resolved output {}: review-only output must stay in the project .runtime tree",
                resolved.display()
            ),
            format!(
                "choose a canonical project-local .runtime/.../{} target for review-only output",
                plan.store()
            ),
        ));
    }
    let output_name = components
        .last()
        .expect("validated output has a final component")
        .clone();
    let parent_relative = components[..components.len() - 1]
        .iter()
        .collect::<PathBuf>();
    Ok(OutputTarget {
        requested: requested_output.to_path_buf(),
        resolved,
        project_root,
        parent_relative,
        output_name,
    })
}

#[cfg(unix)]
fn resolved_validation_error(
    requested: &Path,
    resolved: &Path,
    context: impl Into<String>,
) -> MaterializationError {
    MaterializationError::failed(
        MaterializationStage::Validate,
        requested,
        format!("resolved output {}: {}", resolved.display(), context.into()),
    )
}

#[cfg(unix)]
fn validate_path_bytes(path: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;

    if path.as_os_str().as_bytes().contains(&0) {
        return Err("output path contains NUL".to_owned());
    }
    Ok(())
}

#[cfg(unix)]
fn clean_absolute(path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;

    if !path.is_absolute() {
        return Err("output path could not be resolved as absolute".to_owned());
    }
    let mut clean = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(segment) => clean.push(segment),
            Component::ParentDir => {
                if !clean.pop() {
                    return Err("output path escapes the filesystem root".to_owned());
                }
            }
            Component::Prefix(_) => {
                return Err("platform path prefixes are unsupported".to_owned());
            }
        }
    }
    Ok(clean)
}

#[cfg(unix)]
fn open_project_root(target: &OutputTarget) -> Result<RootContext, String> {
    let before = std::fs::symlink_metadata(&target.project_root)
        .map(Metadata::from_just_metadata)
        .map_err(|error| format!("inspect project root: {error}"))?;
    let identity = Identity::capture(&before, IdentityKind::Directory)?;
    let directory = Dir::open_ambient_dir(&target.project_root, ambient_authority())
        .map_err(|error| format!("open project root: {error}"))?;
    let opened = directory
        .dir_metadata()
        .map_err(|error| format!("inspect project root handle: {error}"))?;
    identity.verify(&opened, IdentityKind::Directory)?;
    let root = RootContext {
        path: target.project_root.clone(),
        directory,
        identity,
    };
    root.verify()?;
    Ok(root)
}

#[cfg(unix)]
fn prepare_output_parent(
    root: RootContext,
    target: &OutputTarget,
) -> Result<ParentContext, String> {
    validate_existing_ancestors(&root, target)?;
    call_transaction_hook(
        TransactionHookPoint::BeforeParentCreate,
        &HookPaths::new(target, None),
    )?;
    root.verify()?;

    let mut directory = root
        .directory
        .try_clone()
        .map_err(|error| format!("clone project root capability: {error}"))?;
    let mut relative = PathBuf::new();
    let mut chain = Vec::new();
    for component in target.parent_relative.components() {
        let name = component.as_os_str();
        relative.push(name);
        let (metadata, created) = match directory.symlink_metadata(name) {
            Ok(metadata) => (metadata, false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                directory.create_dir(name).map_err(|error| {
                    format!("create output ancestor {}: {error}", relative.display())
                })?;
                directory
                    .set_permissions(name, Permissions::from_mode(0o755))
                    .map_err(|error| {
                        format!("set output ancestor mode {}: {error}", relative.display())
                    })?;
                sync_directory(&directory).map_err(|error| {
                    format!(
                        "sync output ancestor parent {}: {error}",
                        relative.display()
                    )
                })?;
                (
                    directory.symlink_metadata(name).map_err(|error| {
                        format!(
                            "inspect created output ancestor {}: {error}",
                            relative.display()
                        )
                    })?,
                    true,
                )
            }
            Err(error) => {
                return Err(format!(
                    "inspect output ancestor {}: {error}",
                    relative.display()
                ));
            }
        };
        let identity = Identity::capture(&metadata, IdentityKind::Directory)?;
        if created && metadata.mode() & 0o7777 != 0o755 {
            return Err(format!(
                "output ancestor {} must have mode 0755",
                relative.display()
            ));
        }
        let child = directory
            .open_dir(name)
            .map_err(|error| format!("open output ancestor {}: {error}", relative.display()))?;
        let opened = child.dir_metadata().map_err(|error| {
            format!(
                "inspect output ancestor handle {}: {error}",
                relative.display()
            )
        })?;
        identity.verify(&opened, IdentityKind::Directory)?;
        let current = directory
            .symlink_metadata(name)
            .map_err(|error| format!("verify output ancestor {}: {error}", relative.display()))?;
        identity.verify(&current, IdentityKind::Directory)?;
        chain.push((relative.clone(), identity));
        directory = child;
    }
    let parent = ParentContext {
        root,
        directory,
        relative: target.parent_relative.clone(),
        chain,
    };
    parent.verify()?;
    Ok(parent)
}

#[cfg(unix)]
fn validate_existing_ancestors(root: &RootContext, target: &OutputTarget) -> Result<(), String> {
    let mut directory = root
        .directory
        .try_clone()
        .map_err(|error| format!("clone project root capability: {error}"))?;
    let mut relative = PathBuf::new();
    let mut all_parents_exist = true;
    for component in target.parent_relative.components() {
        let name = component.as_os_str();
        relative.push(name);
        let metadata = match directory.symlink_metadata(name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                all_parents_exist = false;
                break;
            }
            Err(error) => {
                return Err(format!(
                    "inspect output ancestor {}: {error}",
                    relative.display()
                ));
            }
        };
        let identity = Identity::capture(&metadata, IdentityKind::Directory)
            .map_err(|reason| format!("output ancestor {}: {reason}", relative.display()))?;
        let child = directory
            .open_dir(name)
            .map_err(|error| format!("open output ancestor {}: {error}", relative.display()))?;
        let opened = child.dir_metadata().map_err(|error| {
            format!(
                "inspect output ancestor handle {}: {error}",
                relative.display()
            )
        })?;
        identity.verify(&opened, IdentityKind::Directory)?;
        let current = directory
            .symlink_metadata(name)
            .map_err(|error| format!("verify output ancestor {}: {error}", relative.display()))?;
        identity.verify(&current, IdentityKind::Directory)?;
        directory = child;
    }
    if all_parents_exist {
        validate_output_metadata(&directory, &target.output_name)?;
    }
    root.verify()
}

#[cfg(unix)]
fn validate_output_root(parent: &ParentContext, name: &OsStr) -> Result<(), String> {
    parent.verify()?;
    validate_output_metadata(&parent.directory, name)?;
    parent.verify()
}

#[cfg(unix)]
fn validate_output_metadata(parent: &Dir, name: &OsStr) -> Result<(), String> {
    match parent.symlink_metadata(name) {
        Ok(metadata) => Identity::capture(&metadata, IdentityKind::Directory)
            .map(|_| ())
            .map_err(|reason| format!("existing output root: {reason}")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("inspect existing output root: {error}")),
    }
}

#[cfg(unix)]
fn acquire_lock(
    parent: &ParentContext,
    target: &OutputTarget,
    store: &str,
) -> Result<LockObject, SetupFailure> {
    parent.verify().map_err(SetupFailure::cleaned)?;
    let name = OsString::from(format!(".{store}.materialize.lock"));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true).mode(0o600);
    let mut file = parent
        .directory
        .open_with(&name, &options)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                SetupFailure::cleaned("exclusive materialization lock already exists".to_owned())
            } else {
                SetupFailure::cleaned(format!("create exclusive materialization lock: {error}"))
            }
        })?;
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::BeforeLockCreatedMetadata,
        &HookPaths::new(target, None),
    ) {
        return Err(SetupFailure::unverified(
            context,
            parent,
            [name.as_os_str()],
        ));
    }
    let created = file.metadata().map_err(|error| {
        SetupFailure::unverified(
            format!("inspect created lock handle: {error}"),
            parent,
            [name.as_os_str()],
        )
    })?;
    let created_identity = Identity::capture(&created, IdentityKind::File)
        .map_err(|context| SetupFailure::unverified(context, parent, [name.as_os_str()]))?;
    let setup = (|| {
        call_transaction_hook(
            TransactionHookPoint::AfterLockPathCreate,
            &HookPaths::new(target, None),
        )?;
        parent.verify()?;
        let current = parent
            .directory
            .symlink_metadata(&name)
            .map_err(|error| format!("verify created lock before setup mutation: {error}"))?;
        created_identity.verify_object(&current, IdentityKind::File)?;
        file.set_permissions(Permissions::from_mode(0o600))
            .map_err(|error| format!("set materialization lock mode: {error}"))?;
        let opened = file
            .metadata()
            .map_err(|error| format!("inspect materialization lock handle: {error}"))?;
        let identity = Identity::capture(&opened, IdentityKind::File)?;
        if opened.mode() & 0o7777 != 0o600 {
            return Err("materialization lock mode is not 0600".to_owned());
        }
        let path_metadata = parent
            .directory
            .symlink_metadata(&name)
            .map_err(|error| format!("inspect materialization lock path: {error}"))?;
        identity.verify(&path_metadata, IdentityKind::File)?;
        writeln!(file, "{}", std::process::id())
            .map_err(|error| format!("write materialization lock owner: {error}"))?;
        let path_metadata = parent
            .directory
            .symlink_metadata(&name)
            .map_err(|error| format!("verify materialization lock before sync: {error}"))?;
        identity.verify(&path_metadata, IdentityKind::File)?;
        file.sync_all()
            .map_err(|error| format!("sync materialization lock: {error}"))?;
        call_transaction_hook(
            TransactionHookPoint::BeforeLockSetupSync,
            &HookPaths::new(target, None),
        )?;
        parent.sync()?;
        parent.verify()?;
        Ok(identity)
    })();
    let identity = match setup {
        Ok(identity) => identity,
        Err(context) => {
            return match cleanup_created_lock(parent, &name, &file, created_identity) {
                Ok(()) => Err(SetupFailure::cleaned(context)),
                Err(cleanup) => Err(SetupFailure {
                    context: format!("{context}; cleanup created lock: {}", cleanup.context),
                    recovery_paths: cleanup.recovery_paths,
                    observed_unverified_paths: Vec::new(),
                }),
            };
        }
    };
    Ok(LockObject {
        name,
        identity,
        file,
    })
}

#[cfg(unix)]
fn allocate_stage(
    parent: &ParentContext,
    target: &OutputTarget,
    lock: &LockObject,
    store: &str,
) -> Result<StageObject, SetupFailure> {
    for attempt in 0..32_u64 {
        parent.verify().map_err(SetupFailure::cleaned)?;
        lock.verify_at(parent).map_err(|context| SetupFailure {
            context,
            recovery_paths: locate_identity_paths(parent, lock.identity, IdentityKind::File),
            observed_unverified_paths: Vec::new(),
        })?;
        let suffix = transaction_suffix(attempt);
        let name = OsString::from(format!(".{store}.stage-{suffix}"));
        let backup_name = OsString::from(format!(".{store}.backup-{suffix}"));
        let quarantine_name = OsString::from(format!(".{store}.quarantine-{suffix}"));
        if object_exists(&parent.directory, &backup_name).map_err(SetupFailure::cleaned)?
            || object_exists(&parent.directory, &quarantine_name).map_err(SetupFailure::cleaned)?
        {
            continue;
        }
        let mut directory_builder = DirBuilder::new();
        directory_builder.mode(0o700);
        match parent.directory.create_dir_with(&name, &directory_builder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(SetupFailure::cleaned(format!(
                    "create sibling stage: {error}"
                )));
            }
        }
        if let Err(context) = call_transaction_hook(
            TransactionHookPoint::BeforeStageCreatedMetadata,
            &HookPaths::with_stage_name(target, &name),
        ) {
            return Err(SetupFailure::unverified(
                context,
                parent,
                [name.as_os_str()],
            ));
        }
        let created_metadata = parent.directory.symlink_metadata(&name).map_err(|error| {
            SetupFailure::unverified(
                format!("inspect created sibling stage: {error}"),
                parent,
                [name.as_os_str()],
            )
        })?;
        let created_identity = Identity::capture(&created_metadata, IdentityKind::Directory)
            .map_err(|context| SetupFailure::unverified(context, parent, [name.as_os_str()]))?;
        let setup = (|| {
            call_transaction_hook(
                TransactionHookPoint::AfterStagePathCreate,
                &HookPaths::with_stage_name(target, &name),
            )?;
            lock.verify_at(parent)?;
            let current = parent
                .directory
                .symlink_metadata(&name)
                .map_err(|error| format!("verify created stage before setup mutation: {error}"))?;
            created_identity.verify_object(&current, IdentityKind::Directory)?;
            parent
                .directory
                .set_permissions(&name, Permissions::from_mode(0o700))
                .map_err(|error| format!("set sibling stage mode: {error}"))?;
            let path_metadata = parent
                .directory
                .symlink_metadata(&name)
                .map_err(|error| format!("inspect sibling stage: {error}"))?;
            created_identity.verify_object(&path_metadata, IdentityKind::Directory)?;
            let identity = Identity::capture(&path_metadata, IdentityKind::Directory)?;
            if path_metadata.mode() & 0o7777 != 0o700 {
                return Err("sibling stage mode is not 0700".to_owned());
            }
            let directory = parent
                .directory
                .open_dir(&name)
                .map_err(|error| format!("open sibling stage: {error}"))?;
            let opened = directory
                .dir_metadata()
                .map_err(|error| format!("inspect sibling stage handle: {error}"))?;
            identity.verify(&opened, IdentityKind::Directory)?;
            call_transaction_hook(
                TransactionHookPoint::BeforeStageSetupSync,
                &HookPaths::with_stage_name(target, &name),
            )?;
            lock.verify_at(parent)?;
            parent.sync()?;
            let stage = StageObject {
                name: name.clone(),
                backup_name,
                quarantine_name,
                identity,
                directory,
            };
            stage.verify_at(parent, &stage.name)?;
            Ok(stage)
        })();
        return match setup {
            Ok(stage) => Ok(stage),
            Err(context) if lock.verify_at(parent).is_err() => {
                let mut recovery_paths =
                    locate_identity_paths(parent, created_identity, IdentityKind::Directory);
                recovery_paths.extend(locate_identity_paths(
                    parent,
                    lock.identity,
                    IdentityKind::File,
                ));
                sort_paths(&mut recovery_paths);
                Err(SetupFailure {
                    context: format!("{context}; cleanup stopped because lock proof failed"),
                    recovery_paths,
                    observed_unverified_paths: Vec::new(),
                })
            }
            Err(context) => match cleanup_created_directory(parent, &name, created_identity) {
                Ok(()) => Err(SetupFailure::cleaned(context)),
                Err(cleanup) => Err(SetupFailure {
                    context: format!("{context}; cleanup created stage: {}", cleanup.context),
                    recovery_paths: cleanup.recovery_paths,
                    observed_unverified_paths: Vec::new(),
                }),
            },
        };
    }
    Err(SetupFailure::cleaned(
        "could not allocate an unoccupied sibling stage and recovery path".to_owned(),
    ))
}

#[cfg(unix)]
fn transaction_suffix(attempt: u64) -> String {
    let counter = TRANSACTION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seed = format!("{}:{nanos}:{counter}:{attempt}", std::process::id());
    let digest = format!("{:x}", Sha256::digest(seed.as_bytes()));
    digest[..24].to_owned()
}

#[cfg(unix)]
fn write_frozen_plan(
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    plan: &CompositionPlan,
) -> Result<(), String> {
    write_frozen_files(target, parent, lock, stage, plan.files(), true)
}

#[cfg(unix)]
fn write_frozen_files(
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    files: &[FrozenFile],
    sync_files: bool,
) -> Result<(), String> {
    lock.verify_at(parent)?;
    stage.verify_at(parent, &stage.name)?;
    for file in files {
        lock.verify_at(parent)?;
        stage.verify_at(parent, &stage.name)?;
        call_transaction_hook(
            TransactionHookPoint::BeforeStageFileWrite,
            &HookPaths::new(target, Some(stage)),
        )?;
        lock.verify_at(parent)?;
        stage.verify_at(parent, &stage.name)?;
        let filesystem_mode = match file.mode {
            0o100644 => 0o644,
            0o100755 => 0o755,
            mode => {
                return Err(format!(
                    "unsupported frozen file mode {mode:o} for {}",
                    file.path
                ));
            }
        };
        let path = Path::new(&file.path);
        let parent_path = path
            .parent()
            .ok_or_else(|| format!("frozen path has no parent: {}", file.path))?;
        let file_name = path
            .file_name()
            .ok_or_else(|| format!("frozen path has no file name: {}", file.path))?;
        let directory = ensure_stage_directory(parent, lock, stage, parent_path)?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .create_new(true)
            .mode(filesystem_mode);
        verify_transaction(parent, lock, stage, &stage.name)?;
        let mut output = directory
            .open_with(file_name, &options)
            .map_err(|error| format!("{}: exclusive create: {error}", file.path))?;
        verify_transaction(parent, lock, stage, &stage.name)?;
        output
            .set_permissions(Permissions::from_mode(filesystem_mode))
            .map_err(|error| format!("{}: set mode: {error}", file.path))?;
        verify_transaction(parent, lock, stage, &stage.name)?;
        output
            .write_all(&file.bytes)
            .map_err(|error| format!("{}: write frozen bytes: {error}", file.path))?;
        verify_transaction(parent, lock, stage, &stage.name)?;
        if sync_files {
            output
                .sync_all()
                .map_err(|error| format!("{}: sync file: {error}", file.path))?;
        }
        let opened = output
            .metadata()
            .map_err(|error| format!("{}: inspect file handle: {error}", file.path))?;
        let identity = Identity::capture(&opened, IdentityKind::File)?;
        if opened.mode() & 0o7777 != filesystem_mode {
            return Err(format!("{}: published mode does not match plan", file.path));
        }
        let current = directory
            .symlink_metadata(file_name)
            .map_err(|error| format!("{}: verify file path: {error}", file.path))?;
        identity.verify(&current, IdentityKind::File)?;
        sync_directory(&directory)
            .map_err(|error| format!("{}: sync containing directory: {error}", file.path))?;
    }
    sync_directory(&stage.directory).map_err(|error| format!("sync stage directory: {error}"))?;
    lock.verify_at(parent)?;
    stage.verify_at(parent, &stage.name)
}

#[cfg(unix)]
fn ensure_stage_directory(
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    relative: &Path,
) -> Result<Dir, String> {
    verify_transaction(parent, lock, stage, &stage.name)?;
    let mut directory = stage
        .directory
        .try_clone()
        .map_err(|error| format!("clone stage capability: {error}"))?;
    let mut traversed = PathBuf::new();
    for component in relative.components() {
        let name = component.as_os_str();
        traversed.push(name);
        let metadata = match directory.symlink_metadata(name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                verify_transaction(parent, lock, stage, &stage.name)?;
                directory.create_dir(name).map_err(|error| {
                    format!("create stage directory {}: {error}", traversed.display())
                })?;
                verify_transaction(parent, lock, stage, &stage.name)?;
                directory
                    .set_permissions(name, Permissions::from_mode(0o755))
                    .map_err(|error| {
                        format!("set stage directory mode {}: {error}", traversed.display())
                    })?;
                verify_transaction(parent, lock, stage, &stage.name)?;
                sync_directory(&directory).map_err(|error| {
                    format!(
                        "sync stage directory parent {}: {error}",
                        traversed.display()
                    )
                })?;
                directory.symlink_metadata(name).map_err(|error| {
                    format!("inspect stage directory {}: {error}", traversed.display())
                })?
            }
            Err(error) => {
                return Err(format!(
                    "inspect stage directory {}: {error}",
                    traversed.display()
                ));
            }
        };
        let identity = Identity::capture(&metadata, IdentityKind::Directory)?;
        if metadata.mode() & 0o7777 != 0o755 {
            return Err(format!(
                "stage directory {} mode is not 0755",
                traversed.display()
            ));
        }
        let child = directory
            .open_dir(name)
            .map_err(|error| format!("open stage directory {}: {error}", traversed.display()))?;
        let opened = child.dir_metadata().map_err(|error| {
            format!(
                "inspect stage directory handle {}: {error}",
                traversed.display()
            )
        })?;
        identity.verify(&opened, IdentityKind::Directory)?;
        let current = directory
            .symlink_metadata(name)
            .map_err(|error| format!("verify stage directory {}: {error}", traversed.display()))?;
        identity.verify(&current, IdentityKind::Directory)?;
        verify_transaction(parent, lock, stage, &stage.name)?;
        directory = child;
    }
    Ok(directory)
}

#[cfg(unix)]
fn seal_and_compare(
    parent: &ParentContext,
    stage: &StageObject,
    published_name: &OsStr,
    plan: &CompositionPlan,
) -> Result<(), String> {
    stage.verify_at(parent, published_name)?;
    let scanned = freeze_opened_tree(&stage.directory, TreeKind::Source)
        .map_err(|error| format!("rescan artifact: {error}"))?;
    if scanned.tree.files != plan.files() {
        return Err(
            "rescanned artifact files, bytes, or modes do not match frozen plan".to_owned(),
        );
    }
    let expected_directories = expected_artifact_directories(plan);
    if scanned.directories != expected_directories {
        return Err(
            "rescanned artifact directory inventory contains an extra or omission".to_owned(),
        );
    }
    if scanned.tree.root_sha256.as_deref() != Some(plan.root_sha256()) {
        return Err(format!(
            "rescanned root hash does not match frozen plan {}",
            plan.root_sha256()
        ));
    }
    verify_exact_artifact_modes(&stage.directory, plan.files(), &scanned.directories)?;
    stage.verify_at(parent, published_name)
}

#[cfg(unix)]
fn expected_artifact_directories(plan: &CompositionPlan) -> Vec<String> {
    let mut directories = BTreeSet::new();
    for file in plan.files() {
        let mut parent = Path::new(&file.path).parent();
        while let Some(path) = parent {
            if path.as_os_str().is_empty() {
                break;
            }
            directories.insert(path.to_string_lossy().into_owned());
            parent = path.parent();
        }
    }
    directories.into_iter().collect()
}

#[cfg(unix)]
fn verify_exact_artifact_modes(
    stage: &Dir,
    files: &[FrozenFile],
    directories: &[String],
) -> Result<(), String> {
    for directory in directories {
        let metadata = stage
            .symlink_metadata(directory)
            .map_err(|error| format!("{directory}: inspect artifact directory mode: {error}"))?;
        Identity::capture(&metadata, IdentityKind::Directory)?;
        if metadata.mode() & 0o7777 != 0o755 {
            return Err(format!("{directory}: artifact directory mode is not 0755"));
        }
    }
    for file in files {
        verify_exact_frozen_file_mode(stage, file)?;
    }
    Ok(())
}

#[cfg(unix)]
fn verify_exact_frozen_file_mode(root: &Dir, file: &FrozenFile) -> Result<(), String> {
    let metadata = root
        .symlink_metadata(&file.path)
        .map_err(|error| format!("{}: inspect artifact mode: {error}", file.path))?;
    let expected = match file.mode {
        0o100644 => 0o644,
        0o100755 => 0o755,
        mode => {
            return Err(format!(
                "unsupported frozen file mode {mode:o} for {}",
                file.path
            ));
        }
    };
    if metadata.mode() & 0o7777 != expected {
        return Err(format!("{}: filesystem mode differs from plan", file.path));
    }
    Ok(())
}

#[cfg(unix)]
fn backup_existing_output<F>(
    parent: &ParentContext,
    output_name: &OsStr,
    backup_name: &OsStr,
    before_rename: F,
) -> Result<Option<OldArtifact>, String>
where
    F: FnOnce() -> Result<(), String>,
{
    parent.verify()?;
    if object_exists(&parent.directory, backup_name)? {
        return Err("reserved backup recovery path is occupied".to_owned());
    }
    let metadata = match parent.directory.symlink_metadata(output_name) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("inspect prior output root: {error}")),
    };
    let identity = Identity::capture(&metadata, IdentityKind::Directory)
        .map_err(|reason| format!("prior output root: {reason}"))?;
    let directory = parent
        .directory
        .open_dir(output_name)
        .map_err(|error| format!("open prior output root: {error}"))?;
    let opened = directory
        .dir_metadata()
        .map_err(|error| format!("inspect prior output handle: {error}"))?;
    identity.verify(&opened, IdentityKind::Directory)?;
    let current = parent
        .directory
        .symlink_metadata(output_name)
        .map_err(|error| format!("verify prior output root: {error}"))?;
    identity.verify(&current, IdentityKind::Directory)?;
    before_rename()?;
    rename_noreplace(parent, output_name, backup_name)
        .map_err(|error| format!("rename prior output to backup: {error}"))?;
    Ok(Some(OldArtifact {
        identity,
        directory,
    }))
}

#[cfg(unix)]
fn verify_backup(
    parent: &ParentContext,
    stage: &StageObject,
    old: &OldArtifact,
) -> Result<(), String> {
    let backup = parent
        .directory
        .symlink_metadata(&stage.backup_name)
        .map_err(|error| format!("inspect backup root: {error}"))?;
    old.identity.verify(&backup, IdentityKind::Directory)?;
    let opened = old
        .directory
        .dir_metadata()
        .map_err(|error| format!("inspect backup root handle: {error}"))?;
    old.identity.verify(&opened, IdentityKind::Directory)?;
    parent.sync()?;
    parent.verify()
}

#[cfg(unix)]
fn publish_stage<F>(
    parent: &ParentContext,
    stage: &StageObject,
    output_name: &OsStr,
    before_rename: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<(), String>,
{
    stage.verify_at(parent, &stage.name)?;
    if object_exists(&parent.directory, output_name)? {
        return Err("output path became occupied before publish".to_owned());
    }
    before_rename()?;
    rename_noreplace(parent, &stage.name, output_name)
        .map_err(|error| format!("rename stage to output: {error}"))?;
    Ok(())
}

#[cfg(unix)]
fn finish_before_publish_failure(
    stage_name: MaterializationStage,
    context: String,
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: Option<&StageObject>,
    old: Option<&OldArtifact>,
) -> Result<MaterializationOutcome, MaterializationError> {
    if let Err(error) = lock.verify_at(parent) {
        let recovery_paths = transaction_recovery_paths(parent, lock, stage, old);
        return Err(MaterializationError::RollbackFailed {
            stage: stage_name,
            context: format!(
                "{}: {context}; rollback stopped because lock proof failed: {error}",
                target.resolved.display()
            ),
            guidance:
                "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                    .to_owned(),
            recovery_paths,
        });
    }
    if let Some(old) = old
        && let Err(error) = restore_backup(
            parent,
            &target.output_name,
            target,
            lock,
            stage.expect("backup requires allocated stage"),
            &stage.expect("backup requires allocated stage").name,
            old,
        )
    {
        let stage = stage.expect("backup requires allocated stage");
        let recovery_paths = transaction_recovery_paths(parent, lock, Some(stage), Some(old));
        return Err(MaterializationError::RollbackFailed {
            stage: stage_name,
            context: format!(
                "{}: {context}; rollback: restore prior output: {error}",
                target.resolved.display()
            ),
            guidance:
                "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                    .to_owned(),
            recovery_paths,
        });
    }
    if let Some(stage) = stage {
        let cleanup_preflight = verify_transaction(parent, lock, stage, &stage.name)
            .and_then(|()| {
                call_transaction_hook(
                    TransactionHookPoint::BeforeStageCleanup,
                    &HookPaths::new(target, Some(stage)),
                )
            })
            .and_then(|()| verify_transaction(parent, lock, stage, &stage.name));
        if let Err(error) = cleanup_preflight {
            let recovery_paths = transaction_recovery_paths(parent, lock, Some(stage), None);
            return Err(rollback_cleanup_error(
                stage_name,
                target,
                &context,
                "remove stage",
                &error,
                recovery_paths,
            ));
        }
        if let Err(mut failure) = remove_verified_directory(
            parent,
            &stage.name,
            stage.identity,
            &stage.directory,
            (
                || {
                    call_transaction_hook(
                        TransactionHookPoint::AfterStageCleanupVerify,
                        &HookPaths::new(target, Some(stage)),
                    )
                },
                |_| Ok(()),
                |tombstone| {
                    call_transaction_hook(
                        TransactionHookPoint::AfterStageCleanupTombstoneVerify,
                        &HookPaths::with_cleanup_tombstone(target, Some(stage), tombstone),
                    )
                },
                || Ok(()),
            ),
        ) {
            failure.recovery_paths.extend(locate_identity_paths(
                parent,
                lock.identity,
                IdentityKind::File,
            ));
            return Err(rollback_cleanup_error(
                stage_name,
                target,
                &context,
                "remove stage",
                &failure.context,
                failure.recovery_paths,
            ));
        }
    }
    let lock_preflight = call_transaction_hook(
        TransactionHookPoint::BeforeLockCleanup,
        &HookPaths::new(target, stage),
    );
    if let Err(error) = lock_preflight {
        return Err(rollback_cleanup_error(
            stage_name,
            target,
            &context,
            "remove lock",
            &error,
            locate_identity_paths(parent, lock.identity, IdentityKind::File),
        ));
    }
    if let Err(failure) = remove_verified_lock(
        parent,
        lock,
        || {
            call_transaction_hook(
                TransactionHookPoint::AfterLockCleanupVerify,
                &HookPaths::new(target, stage),
            )
        },
        |tombstone| {
            call_transaction_hook(
                TransactionHookPoint::BeforeLockCleanupTombstoneRename,
                &HookPaths::with_cleanup_tombstone(target, stage, tombstone),
            )
        },
        |tombstone| {
            call_transaction_hook(
                TransactionHookPoint::AfterLockCleanupTombstoneVerify,
                &HookPaths::with_cleanup_tombstone(target, stage, tombstone),
            )
        },
        || Ok(()),
    ) {
        return Err(rollback_cleanup_error(
            stage_name,
            target,
            &context,
            "remove lock",
            &failure.context,
            failure.recovery_paths,
        ));
    }
    Err(MaterializationError::failed(
        stage_name,
        &target.resolved,
        context,
    ))
}

#[cfg(unix)]
fn rollback_cleanup_error(
    stage: MaterializationStage,
    target: &OutputTarget,
    primary: &str,
    cleanup_action: &str,
    cleanup_context: &str,
    mut recovery_paths: Vec<PathBuf>,
) -> MaterializationError {
    sort_paths(&mut recovery_paths);
    MaterializationError::RollbackFailed {
        stage,
        context: format!(
            "{}: {primary}; rollback: {cleanup_action}: {cleanup_context}",
            target.resolved.display()
        ),
        guidance: "preserve and inspect the listed recovery paths; do not retry or overwrite them"
            .to_owned(),
        recovery_paths,
    }
}

#[cfg(unix)]
fn finish_after_publish_failure(
    stage_name: MaterializationStage,
    context: String,
    target: &OutputTarget,
    parent: &ParentContext,
    lock: &LockObject,
    stage: &StageObject,
    old: Option<&OldArtifact>,
) -> Result<MaterializationOutcome, MaterializationError> {
    if let Err(error) = lock.verify_at(parent) {
        let recovery_paths = transaction_recovery_paths(parent, lock, Some(stage), old);
        return Err(MaterializationError::RollbackFailed {
            stage: stage_name,
            context: format!(
                "{}: {context}; rollback stopped because lock proof failed: {error}",
                target.resolved.display()
            ),
            guidance:
                "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                    .to_owned(),
            recovery_paths,
        });
    }
    if let Err(error) = quarantine_published(parent, target, &target.output_name, lock, stage) {
        let recovery_paths = transaction_recovery_paths(parent, lock, Some(stage), old);
        return Err(MaterializationError::RollbackFailed {
            stage: stage_name,
            context: format!(
                "{}: {context}; rollback: quarantine new output: {error}",
                target.resolved.display()
            ),
            guidance:
                "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                    .to_owned(),
            recovery_paths,
        });
    }
    if let Some(old) = old
        && let Err(error) = restore_backup(
            parent,
            &target.output_name,
            target,
            lock,
            stage,
            &stage.quarantine_name,
            old,
        )
    {
        let recovery_paths = transaction_recovery_paths(parent, lock, Some(stage), Some(old));
        return Err(MaterializationError::RollbackFailed {
            stage: stage_name,
            context: format!(
                "{}: {context}; rollback: restore prior output: {error}",
                target.resolved.display()
            ),
            guidance:
                "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                    .to_owned(),
            recovery_paths,
        });
    }
    let cleanup_preflight = verify_transaction(parent, lock, stage, &stage.quarantine_name)
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::BeforeStageCleanup,
                &HookPaths::new(target, Some(stage)),
            )
        })
        .and_then(|()| verify_transaction(parent, lock, stage, &stage.quarantine_name));
    if let Err(error) = cleanup_preflight {
        let recovery_paths = transaction_recovery_paths(parent, lock, Some(stage), None);
        return Err(rollback_cleanup_error(
            stage_name,
            target,
            &context,
            "remove quarantined output",
            &error,
            recovery_paths,
        ));
    }
    if let Err(mut failure) = remove_verified_directory(
        parent,
        &stage.quarantine_name,
        stage.identity,
        &stage.directory,
        (
            || {
                call_transaction_hook(
                    TransactionHookPoint::AfterStageCleanupVerify,
                    &HookPaths::new(target, Some(stage)),
                )
            },
            |_| Ok(()),
            |tombstone| {
                call_transaction_hook(
                    TransactionHookPoint::AfterStageCleanupTombstoneVerify,
                    &HookPaths::with_cleanup_tombstone(target, Some(stage), tombstone),
                )
            },
            || Ok(()),
        ),
    ) {
        failure.recovery_paths.extend(locate_identity_paths(
            parent,
            lock.identity,
            IdentityKind::File,
        ));
        return Err(rollback_cleanup_error(
            stage_name,
            target,
            &context,
            "remove quarantined output",
            &failure.context,
            failure.recovery_paths,
        ));
    }
    let lock_preflight = call_transaction_hook(
        TransactionHookPoint::BeforeLockCleanup,
        &HookPaths::new(target, Some(stage)),
    );
    if let Err(error) = lock_preflight {
        return Err(rollback_cleanup_error(
            stage_name,
            target,
            &context,
            "remove lock",
            &error,
            locate_identity_paths(parent, lock.identity, IdentityKind::File),
        ));
    }
    if let Err(failure) = remove_verified_lock(
        parent,
        lock,
        || {
            call_transaction_hook(
                TransactionHookPoint::AfterLockCleanupVerify,
                &HookPaths::new(target, Some(stage)),
            )
        },
        |tombstone| {
            call_transaction_hook(
                TransactionHookPoint::BeforeLockCleanupTombstoneRename,
                &HookPaths::with_cleanup_tombstone(target, Some(stage), tombstone),
            )
        },
        |tombstone| {
            call_transaction_hook(
                TransactionHookPoint::AfterLockCleanupTombstoneVerify,
                &HookPaths::with_cleanup_tombstone(target, Some(stage), tombstone),
            )
        },
        || Ok(()),
    ) {
        return Err(rollback_cleanup_error(
            stage_name,
            target,
            &context,
            "remove lock",
            &failure.context,
            failure.recovery_paths,
        ));
    }
    Err(MaterializationError::failed(
        stage_name,
        &target.resolved,
        context,
    ))
}

#[cfg(unix)]
fn restore_backup(
    parent: &ParentContext,
    output_name: &OsStr,
    target: &OutputTarget,
    lock: &LockObject,
    stage: &StageObject,
    stage_location: &OsStr,
    old: &OldArtifact,
) -> Result<(), String> {
    verify_transaction(parent, lock, stage, stage_location)?;
    call_transaction_hook(
        TransactionHookPoint::BeforeRestore,
        &HookPaths::new(target, Some(stage)),
    )?;
    verify_transaction(parent, lock, stage, stage_location)?;
    if object_exists(&parent.directory, output_name)? {
        return Err("cannot restore backup while output path is occupied".to_owned());
    }
    let backup = parent
        .directory
        .symlink_metadata(&stage.backup_name)
        .map_err(|error| format!("inspect backup before restore: {error}"))?;
    old.identity.verify(&backup, IdentityKind::Directory)?;
    let opened = old
        .directory
        .dir_metadata()
        .map_err(|error| format!("inspect backup handle before restore: {error}"))?;
    old.identity.verify(&opened, IdentityKind::Directory)?;
    call_transaction_hook(
        TransactionHookPoint::BeforeRestoreRename,
        &HookPaths::new(target, Some(stage)),
    )?;
    rename_noreplace(parent, &stage.backup_name, output_name)
        .map_err(|error| format!("rename backup to output: {error}"))?;
    let restored = parent
        .directory
        .symlink_metadata(output_name)
        .map_err(|error| format!("inspect restored output: {error}"))?;
    old.identity.verify(&restored, IdentityKind::Directory)?;
    verify_transaction(parent, lock, stage, stage_location)?;
    parent.sync()?;
    verify_transaction(parent, lock, stage, stage_location)
}

#[cfg(unix)]
fn quarantine_published(
    parent: &ParentContext,
    target: &OutputTarget,
    output_name: &OsStr,
    lock: &LockObject,
    stage: &StageObject,
) -> Result<(), String> {
    verify_transaction(parent, lock, stage, output_name)?;
    if object_exists(&parent.directory, &stage.quarantine_name)? {
        return Err("reserved quarantine recovery path is occupied".to_owned());
    }
    call_transaction_hook(
        TransactionHookPoint::BeforeQuarantineRename,
        &HookPaths::new(target, Some(stage)),
    )?;
    rename_noreplace(parent, output_name, &stage.quarantine_name)
        .map_err(|error| format!("rename new output to quarantine: {error}"))?;
    verify_transaction(parent, lock, stage, &stage.quarantine_name)?;
    parent.sync()?;
    verify_transaction(parent, lock, stage, &stage.quarantine_name)
}

#[cfg(unix)]
fn remove_verified_directory<F, B, H, G>(
    parent: &ParentContext,
    name: &OsStr,
    identity: Identity,
    opened: &Dir,
    hooks: (F, B, H, G),
) -> Result<(), CleanupFailure>
where
    F: FnOnce() -> Result<(), String>,
    B: FnMut(&OsStr) -> Result<(), String>,
    H: FnOnce(&OsStr) -> Result<(), String>,
    G: FnOnce() -> Result<(), String>,
{
    let (after_verify, before_tombstone_rename, after_tombstone_verify, after_delete) = hooks;
    parent.verify().map_err(|context| {
        cleanup_failure_for_identity(parent, context, identity, IdentityKind::Directory, [name])
    })?;
    let metadata = parent.directory.symlink_metadata(name).map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("inspect directory before cleanup: {error}"),
            identity,
            IdentityKind::Directory,
            [name],
        )
    })?;
    identity
        .verify(&metadata, IdentityKind::Directory)
        .map_err(|context| {
            cleanup_failure_for_identity(parent, context, identity, IdentityKind::Directory, [name])
        })?;
    let handle = opened.dir_metadata().map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("inspect directory handle before cleanup: {error}"),
            identity,
            IdentityKind::Directory,
            [name],
        )
    })?;
    identity
        .verify(&handle, IdentityKind::Directory)
        .map_err(|context| {
            cleanup_failure_for_identity(parent, context, identity, IdentityKind::Directory, [name])
        })?;
    after_verify().map_err(|context| {
        cleanup_failure_for_identity(parent, context, identity, IdentityKind::Directory, [name])
    })?;
    let tombstone = move_to_cleanup_tombstone(
        parent,
        name,
        identity,
        IdentityKind::Directory,
        before_tombstone_rename,
    )?;
    let moved = match parent.directory.symlink_metadata(&tombstone) {
        Ok(moved) => moved,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("inspect cleanup tombstone directory: {error}"),
                identity,
                IdentityKind::Directory,
                [&tombstone, name],
            ));
        }
    };
    if let Err(mismatch) = identity.verify(&moved, IdentityKind::Directory) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("cleanup target changed before mutation: {mismatch}"),
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        ));
    }
    if let Err(error) = after_tombstone_verify(&tombstone) {
        return Err(restore_after_cleanup_failure(
            parent,
            name,
            &tombstone,
            identity,
            IdentityKind::Directory,
            error,
        ));
    }
    let current = match parent.directory.symlink_metadata(&tombstone) {
        Ok(current) => current,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("reinspect cleanup tombstone directory: {error}"),
                identity,
                IdentityKind::Directory,
                [&tombstone, name],
            ));
        }
    };
    if let Err(mismatch) = identity.verify(&current, IdentityKind::Directory) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("cleanup tombstone changed before handle removal: {mismatch}"),
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        ));
    }
    let removal_handle = match opened.try_clone() {
        Ok(handle) => handle,
        Err(error) => {
            return Err(restore_after_cleanup_failure(
                parent,
                name,
                &tombstone,
                identity,
                IdentityKind::Directory,
                format!("clone verified directory cleanup handle: {error}"),
            ));
        }
    };
    if let Err(error) = removal_handle.remove_open_dir_all() {
        return Err(restore_after_cleanup_failure(
            parent,
            name,
            &tombstone,
            identity,
            IdentityKind::Directory,
            format!("remove verified directory by handle: {error}"),
        ));
    }
    if object_exists(&parent.directory, &tombstone).map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        )
    })? {
        return Err(cleanup_failure_for_identity(
            parent,
            "replacement occupied directory tombstone during cleanup",
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        ));
    }
    after_delete().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        )
    })?;
    parent.sync().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        )
    })?;
    parent.verify().map_err(CleanupFailure::without_recovery)
}

#[cfg(unix)]
fn remove_verified_lock<F, B, H, G>(
    parent: &ParentContext,
    lock: &LockObject,
    after_verify: F,
    before_tombstone_rename: B,
    after_tombstone_verify: H,
    after_delete: G,
) -> Result<(), CleanupFailure>
where
    F: FnOnce() -> Result<(), String>,
    B: FnMut(&OsStr) -> Result<(), String>,
    H: FnOnce(&OsStr) -> Result<(), String>,
    G: FnOnce() -> Result<(), String>,
{
    parent.verify().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            lock.identity,
            IdentityKind::File,
            [&lock.name],
        )
    })?;
    let metadata = parent
        .directory
        .symlink_metadata(&lock.name)
        .map_err(|error| {
            cleanup_failure_for_identity(
                parent,
                format!("inspect lock before cleanup: {error}"),
                lock.identity,
                IdentityKind::File,
                [&lock.name],
            )
        })?;
    lock.identity
        .verify(&metadata, IdentityKind::File)
        .map_err(|context| {
            cleanup_failure_for_identity(
                parent,
                context,
                lock.identity,
                IdentityKind::File,
                [&lock.name],
            )
        })?;
    after_verify().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            lock.identity,
            IdentityKind::File,
            [&lock.name],
        )
    })?;
    let tombstone = move_to_cleanup_tombstone(
        parent,
        &lock.name,
        lock.identity,
        IdentityKind::File,
        before_tombstone_rename,
    )?;
    let moved = match parent.directory.symlink_metadata(&tombstone) {
        Ok(moved) => moved,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("inspect cleanup tombstone lock: {error}"),
                lock.identity,
                IdentityKind::File,
                [&tombstone, &lock.name],
            ));
        }
    };
    if let Err(mismatch) = lock.identity.verify(&moved, IdentityKind::File) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("cleanup target changed before mutation: {mismatch}"),
            lock.identity,
            IdentityKind::File,
            [&tombstone, &lock.name],
        ));
    }
    if let Err(error) = after_tombstone_verify(&tombstone) {
        return Err(restore_after_cleanup_failure(
            parent,
            &lock.name,
            &tombstone,
            lock.identity,
            IdentityKind::File,
            error,
        ));
    }
    let current = match parent.directory.symlink_metadata(&tombstone) {
        Ok(current) => current,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("reinspect cleanup tombstone lock: {error}"),
                lock.identity,
                IdentityKind::File,
                [&tombstone, &lock.name],
            ));
        }
    };
    if let Err(mismatch) = lock.identity.verify(&current, IdentityKind::File) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("cleanup tombstone changed before file removal: {mismatch}"),
            lock.identity,
            IdentityKind::File,
            [&tombstone, &lock.name],
        ));
    }
    if let Err(error) = parent.directory.remove_file(&tombstone) {
        return Err(restore_after_cleanup_failure(
            parent,
            &lock.name,
            &tombstone,
            lock.identity,
            IdentityKind::File,
            format!("remove verified lock tombstone: {error}"),
        ));
    }
    if object_exists(&parent.directory, &tombstone).map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            lock.identity,
            IdentityKind::File,
            [&tombstone, &lock.name],
        )
    })? {
        return Err(cleanup_failure_for_identity(
            parent,
            "verified lock tombstone still exists after cleanup",
            lock.identity,
            IdentityKind::File,
            [&tombstone, &lock.name],
        ));
    }
    after_delete().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            lock.identity,
            IdentityKind::File,
            [&tombstone, &lock.name],
        )
    })?;
    parent.sync().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            lock.identity,
            IdentityKind::File,
            [&tombstone, &lock.name],
        )
    })?;
    parent.verify().map_err(CleanupFailure::without_recovery)
}

#[cfg(unix)]
fn move_to_cleanup_tombstone<B>(
    parent: &ParentContext,
    name: &OsStr,
    identity: Identity,
    kind: IdentityKind,
    mut before_rename: B,
) -> Result<OsString, CleanupFailure>
where
    B: FnMut(&OsStr) -> Result<(), String>,
{
    for attempt in 0..32_u64 {
        let tombstone = cleanup_tombstone_name(name, attempt);
        before_rename(&tombstone).map_err(|context| {
            cleanup_failure_for_identity(
                parent,
                context,
                identity,
                kind,
                [name, tombstone.as_os_str()],
            )
        })?;
        parent.verify().map_err(|context| {
            cleanup_failure_for_identity(
                parent,
                context,
                identity,
                kind,
                [name, tombstone.as_os_str()],
            )
        })?;
        match rename_noreplace(parent, name, &tombstone) {
            Ok(()) => return Ok(tombstone),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(cleanup_failure_for_identity(
                    parent,
                    format!("move object to cleanup tombstone: {error}"),
                    identity,
                    kind,
                    [name, tombstone.as_os_str()],
                ));
            }
        }
    }
    Err(cleanup_failure_for_identity(
        parent,
        "could not atomically reserve an unoccupied cleanup tombstone",
        identity,
        kind,
        [name],
    ))
}

#[cfg(unix)]
fn cleanup_tombstone_name(name: &OsStr, attempt: u64) -> OsString {
    let mut tombstone = name.to_os_string();
    tombstone.push(".cleanup-");
    tombstone.push(transaction_suffix(attempt));
    tombstone
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
fn rename_noreplace(parent: &ParentContext, old: &OsStr, new: &OsStr) -> io::Result<()> {
    rename_noreplace_between(
        &parent.directory,
        Path::new(old),
        &parent.directory,
        Path::new(new),
    )
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
pub(crate) fn rename_noreplace_between(
    old_directory: &Dir,
    old: &Path,
    new_directory: &Dir,
    new: &Path,
) -> io::Result<()> {
    rustix::fs::renameat_with(
        old_directory,
        old,
        new_directory,
        new,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from)
}

#[cfg(all(
    unix,
    not(any(target_vendor = "apple", target_os = "linux", target_os = "android"))
))]
fn rename_noreplace(_parent: &ParentContext, _old: &OsStr, _new: &OsStr) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace cleanup rename is unsupported on this platform",
    ))
}

#[cfg(all(
    unix,
    not(any(target_vendor = "apple", target_os = "linux", target_os = "android"))
))]
pub(crate) fn rename_noreplace_between(
    _old_directory: &Dir,
    _old: &Path,
    _new_directory: &Dir,
    _new: &Path,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace cross-capability rename is unsupported on this platform",
    ))
}

#[cfg(unix)]
fn cleanup_failure_for_identity<I, N>(
    parent: &ParentContext,
    context: impl Into<String>,
    identity: Identity,
    kind: IdentityKind,
    observed_names: I,
) -> CleanupFailure
where
    I: IntoIterator<Item = N>,
    N: AsRef<OsStr>,
{
    let observed_names = observed_names
        .into_iter()
        .map(|name| name.as_ref().to_os_string())
        .collect::<BTreeSet<_>>();
    let unproven_conflicts = observed_names
        .iter()
        .filter(|name| match parent.directory.symlink_metadata(name) {
            Ok(metadata) => identity.verify_object(&metadata, kind).is_err(),
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        })
        .count();
    let context = context.into();
    let context = if unproven_conflicts == 0 {
        context
    } else {
        format!(
            "{context}; observed {unproven_conflicts} unproven conflicting path(s) outside recovery targets"
        )
    };
    CleanupFailure {
        context,
        recovery_paths: locate_identity_paths(parent, identity, kind),
    }
}

#[cfg(unix)]
fn locate_identity_paths(
    parent: &ParentContext,
    identity: Identity,
    kind: IdentityKind,
) -> Vec<PathBuf> {
    let Ok(entries) = parent.directory.entries() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Ok(metadata) = parent.directory.symlink_metadata(&name) else {
            continue;
        };
        if identity.verify_object(&metadata, kind).is_ok() {
            paths.push(parent.absolute(&name));
        }
    }
    sort_paths(&mut paths);
    paths
}

#[cfg(unix)]
fn observe_unverified_paths<'a>(
    parent: &ParentContext,
    names: impl IntoIterator<Item = &'a OsStr>,
) -> Vec<PathBuf> {
    let mut paths = names
        .into_iter()
        .filter_map(|name| match parent.directory.symlink_metadata(name) {
            Ok(_) => Some(parent.absolute(name)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => Some(parent.absolute(name)),
        })
        .collect::<Vec<_>>();
    sort_paths(&mut paths);
    paths
}

#[cfg(unix)]
fn transaction_recovery_paths(
    parent: &ParentContext,
    lock: &LockObject,
    stage: Option<&StageObject>,
    old: Option<&OldArtifact>,
) -> Vec<PathBuf> {
    let mut paths = locate_identity_paths(parent, lock.identity, IdentityKind::File);
    if let Some(stage) = stage {
        paths.extend(locate_identity_paths(
            parent,
            stage.identity,
            IdentityKind::Directory,
        ));
    }
    if let Some(old) = old {
        paths.extend(locate_identity_paths(
            parent,
            old.identity,
            IdentityKind::Directory,
        ));
    }
    sort_paths(&mut paths);
    paths
}

#[cfg(unix)]
fn restore_after_cleanup_failure(
    parent: &ParentContext,
    original: &OsStr,
    tombstone: &OsStr,
    identity: Identity,
    kind: IdentityKind,
    context: String,
) -> CleanupFailure {
    match restore_proven_cleanup_tombstone(parent, tombstone, original, identity, kind) {
        Ok(()) => cleanup_failure_for_identity(parent, context, identity, kind, [original]),
        Err(restore) => CleanupFailure {
            context: format!("{context}; restore cleanup tombstone: {}", restore.context),
            recovery_paths: restore.recovery_paths,
        },
    }
}

#[cfg(unix)]
fn restore_proven_cleanup_tombstone(
    parent: &ParentContext,
    tombstone: &OsStr,
    original: &OsStr,
    identity: Identity,
    kind: IdentityKind,
) -> Result<(), CleanupFailure> {
    let metadata = parent
        .directory
        .symlink_metadata(tombstone)
        .map_err(|error| {
            cleanup_failure_for_identity(
                parent,
                format!("inspect cleanup tombstone before restore: {error}"),
                identity,
                kind,
                [tombstone, original],
            )
        })?;
    identity
        .verify_object(&metadata, kind)
        .map_err(|mismatch| {
            cleanup_failure_for_identity(
                parent,
                format!("cleanup tombstone is not the expected object: {mismatch}"),
                identity,
                kind,
                [tombstone, original],
            )
        })?;
    rename_noreplace(parent, tombstone, original).map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("atomically restore cleanup tombstone: {error}"),
            identity,
            kind,
            [tombstone, original],
        )
    })?;
    let restored = parent
        .directory
        .symlink_metadata(original)
        .map_err(|error| {
            cleanup_failure_for_identity(
                parent,
                format!("inspect restored cleanup object: {error}"),
                identity,
                kind,
                [tombstone, original],
            )
        })?;
    identity
        .verify_object(&restored, kind)
        .map_err(|mismatch| {
            cleanup_failure_for_identity(
                parent,
                format!("restored cleanup object changed: {mismatch}"),
                identity,
                kind,
                [tombstone, original],
            )
        })?;
    parent.sync().map_err(|context| {
        cleanup_failure_for_identity(parent, context, identity, kind, [tombstone, original])
    })?;
    parent.verify().map_err(|context| {
        cleanup_failure_for_identity(parent, context, identity, kind, [tombstone, original])
    })
}

#[cfg(unix)]
fn cleanup_created_lock(
    parent: &ParentContext,
    name: &OsStr,
    file: &cap_std::fs::File,
    identity: Identity,
) -> Result<(), CleanupFailure> {
    let opened = file.metadata().map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("inspect created lock handle: {error}"),
            identity,
            IdentityKind::File,
            [name],
        )
    })?;
    identity
        .verify_object(&opened, IdentityKind::File)
        .map_err(|context| {
            cleanup_failure_for_identity(parent, context, identity, IdentityKind::File, [name])
        })?;
    let current = parent.directory.symlink_metadata(name).map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("inspect created lock path: {error}"),
            identity,
            IdentityKind::File,
            [name],
        )
    })?;
    identity
        .verify_object(&current, IdentityKind::File)
        .map_err(|context| {
            cleanup_failure_for_identity(parent, context, identity, IdentityKind::File, [name])
        })?;
    let tombstone =
        move_to_cleanup_tombstone(parent, name, identity, IdentityKind::File, |_| Ok(()))?;
    let moved = match parent.directory.symlink_metadata(&tombstone) {
        Ok(moved) => moved,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("inspect created lock cleanup tombstone: {error}"),
                identity,
                IdentityKind::File,
                [&tombstone, name],
            ));
        }
    };
    if let Err(mismatch) = identity.verify_object(&moved, IdentityKind::File) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("created lock changed before cleanup: {mismatch}"),
            identity,
            IdentityKind::File,
            [&tombstone, name],
        ));
    }
    let current = match parent.directory.symlink_metadata(&tombstone) {
        Ok(current) => current,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("reinspect created lock cleanup tombstone: {error}"),
                identity,
                IdentityKind::File,
                [&tombstone, name],
            ));
        }
    };
    if let Err(mismatch) = identity.verify_object(&current, IdentityKind::File) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("created lock tombstone changed: {mismatch}"),
            identity,
            IdentityKind::File,
            [&tombstone, name],
        ));
    }
    if let Err(error) = parent.directory.remove_file(&tombstone) {
        return Err(restore_after_cleanup_failure(
            parent,
            name,
            &tombstone,
            identity,
            IdentityKind::File,
            format!("remove created lock tombstone: {error}"),
        ));
    }
    if object_exists(&parent.directory, &tombstone).map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            identity,
            IdentityKind::File,
            [&tombstone, name],
        )
    })? {
        return Err(cleanup_failure_for_identity(
            parent,
            "created lock tombstone still exists after cleanup",
            identity,
            IdentityKind::File,
            [&tombstone, name],
        ));
    }
    parent.sync().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            identity,
            IdentityKind::File,
            [&tombstone, name],
        )
    })?;
    parent.verify().map_err(CleanupFailure::without_recovery)
}

#[cfg(unix)]
fn cleanup_created_directory(
    parent: &ParentContext,
    name: &OsStr,
    identity: Identity,
) -> Result<(), CleanupFailure> {
    let current = parent.directory.symlink_metadata(name).map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("inspect created directory path: {error}"),
            identity,
            IdentityKind::Directory,
            [name],
        )
    })?;
    identity
        .verify_object(&current, IdentityKind::Directory)
        .map_err(|context| {
            cleanup_failure_for_identity(parent, context, identity, IdentityKind::Directory, [name])
        })?;
    let opened = parent.directory.open_dir(name).map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("open created directory for cleanup: {error}"),
            identity,
            IdentityKind::Directory,
            [name],
        )
    })?;
    let opened_metadata = opened.dir_metadata().map_err(|error| {
        cleanup_failure_for_identity(
            parent,
            format!("inspect created directory cleanup handle: {error}"),
            identity,
            IdentityKind::Directory,
            [name],
        )
    })?;
    identity
        .verify_object(&opened_metadata, IdentityKind::Directory)
        .map_err(|context| {
            cleanup_failure_for_identity(parent, context, identity, IdentityKind::Directory, [name])
        })?;
    let tombstone =
        move_to_cleanup_tombstone(parent, name, identity, IdentityKind::Directory, |_| Ok(()))?;
    let moved = match parent.directory.symlink_metadata(&tombstone) {
        Ok(moved) => moved,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("inspect created directory cleanup tombstone: {error}"),
                identity,
                IdentityKind::Directory,
                [&tombstone, name],
            ));
        }
    };
    if let Err(mismatch) = identity.verify_object(&moved, IdentityKind::Directory) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("created directory changed before cleanup: {mismatch}"),
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        ));
    }
    let current = match parent.directory.symlink_metadata(&tombstone) {
        Ok(current) => current,
        Err(error) => {
            return Err(cleanup_failure_for_identity(
                parent,
                format!("reinspect created directory cleanup tombstone: {error}"),
                identity,
                IdentityKind::Directory,
                [&tombstone, name],
            ));
        }
    };
    if let Err(mismatch) = identity.verify_object(&current, IdentityKind::Directory) {
        return Err(cleanup_failure_for_identity(
            parent,
            format!("created directory tombstone changed: {mismatch}"),
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        ));
    }
    if let Err(error) = opened.remove_open_dir_all() {
        return Err(restore_after_cleanup_failure(
            parent,
            name,
            &tombstone,
            identity,
            IdentityKind::Directory,
            format!("remove created directory by handle: {error}"),
        ));
    }
    if object_exists(&parent.directory, &tombstone).map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        )
    })? {
        return Err(cleanup_failure_for_identity(
            parent,
            "replacement occupied created directory tombstone during cleanup",
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        ));
    }
    parent.sync().map_err(|context| {
        cleanup_failure_for_identity(
            parent,
            context,
            identity,
            IdentityKind::Directory,
            [&tombstone, name],
        )
    })?;
    parent.verify().map_err(CleanupFailure::without_recovery)
}

#[cfg(unix)]
fn object_exists(directory: &Dir, name: &OsStr) -> Result<bool, String> {
    match directory.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("inspect sibling transaction path: {error}")),
    }
}

#[cfg(unix)]
fn sync_directory(directory: &Dir) -> io::Result<()> {
    directory.try_clone()?.into_std_file().sync_all()
}

#[cfg(unix)]
fn sort_paths(paths: &mut Vec<PathBuf>) {
    let mut unique = BTreeSet::new();
    unique.extend(paths.drain(..));
    paths.extend(unique);
}

#[cfg(all(
    test,
    unix,
    not(any(target_vendor = "apple", target_os = "linux", target_os = "android"))
))]
mod unsupported_unix_tests {
    use super::*;

    #[test]
    fn platform_guard_rejects_before_transaction_code_can_run() {
        let requested = Path::new("dist/alpha-store");
        let error = ensure_materialization_platform_supported(requested)
            .expect_err("unsupported Unix must fail at the public entry guard");

        assert_eq!(error.stage(), Some(MaterializationStage::Validate));
        assert!(!error.committed());
        assert!(error.recovery_paths().is_empty());
        assert_eq!(
            error.to_string(),
            "materialize validate: dist/alpha-store: atomic no-replace transaction renames are unsupported on this platform"
        );
    }
}

#[cfg(all(
    test,
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
mod tests {
    use super::*;
    use crate::composition::plan::{
        CompositionPurpose, inspect_composition, inspect_composition_for_purpose,
        tests::review_only_plan_fixture,
    };
    use crate::composition::tree::freeze_tree;
    use std::fs;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        plan: CompositionPlan,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("create transaction fixture");
            let root = temp.path().canonicalize().expect("canonical fixture root");
            write(
                &root,
                "src/config/settings_schema.json",
                br#"[{"name":"theme_info","theme_name":"Neutral Theme","theme_author":"Example Author","theme_version":"1.0.0"}]"#,
            );
            write(&root, "src/layout/theme.liquid", b"new-theme\n");
            write(&root, "src/assets/tool.js", b"new-tool\n");
            fs::set_permissions(
                root.join("src/assets/tool.js"),
                fs::Permissions::from_mode(0o755),
            )
            .expect("make fixture executable");
            fs::create_dir_all(root.join("stores/alpha-store")).expect("create store layer");
            write(
                &root,
                "overlays/manifest.json",
                br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
            );
            write(
                &root,
                "overlays/patches.json",
                br#"{"version":2,"patches":[]}"#,
            );
            fs::write(
                root.join("stores-config.yaml"),
                r#"meta:
  version: 1
defaults:
  sourcePath: src
  runtimePath: .runtime/theme
  distPath: dist
stores:
  - id: alpha-store
    label: Alpha Store
    shopifyStore: example.myshopify.com
    enabled: true
    golden: true
    overlayPath: stores/alpha-store
    rolloutStatus: baseline-imported
"#,
            )
            .expect("write registry");
            let initialized = Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&root)
                .status()
                .expect("launch local git init");
            assert!(initialized.success());
            let plan = inspect_composition(&root, "alpha-store").expect("construct plan");
            Self {
                _temp: temp,
                root,
                plan,
            }
        }

        fn output(&self) -> PathBuf {
            self.root.join("dist/alpha-store")
        }

        fn runtime_output(&self) -> PathBuf {
            self.root.join(".runtime/theme/alpha-store")
        }

        fn dev_plan(&self) -> CompositionPlan {
            inspect_composition_for_purpose(&self.root, "alpha-store", CompositionPurpose::Dev)
                .expect("construct immutable dev plan")
        }

        fn seed_runtime_from_plan(&self, plan: &CompositionPlan) {
            for file in plan.files() {
                write(&self.runtime_output(), &file.path, &file.bytes);
                let mode = match file.mode {
                    0o100644 => 0o644,
                    0o100755 => 0o755,
                    other => panic!("unexpected frozen mode {other:o}"),
                };
                fs::set_permissions(
                    self.runtime_output().join(&file.path),
                    fs::Permissions::from_mode(mode),
                )
                .expect("set seeded runtime mode");
            }
        }

        fn create_old(&self) {
            write(
                &self.root,
                "dist/alpha-store/layout/theme.liquid",
                b"last-good\n",
            );
        }

        fn assert_old(&self) {
            assert_eq!(
                fs::read(self.output().join("layout/theme.liquid"))
                    .expect("read last-good artifact"),
                b"last-good\n"
            );
        }
    }

    fn write(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("fixture path has parent"))
            .expect("create fixture directory");
        fs::write(path, bytes).expect("write fixture file");
    }

    fn transaction_paths(parent: &Path) -> Vec<PathBuf> {
        let mut paths = fs::read_dir(parent)
            .into_iter()
            .flatten()
            .map(|entry| entry.expect("read transaction entry").path())
            .filter(|path| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| name.starts_with(".alpha-store."))
            })
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    fn sibling_paths(parent: &Path) -> Vec<PathBuf> {
        let mut paths = fs::read_dir(parent)
            .expect("read sibling inventory")
            .map(|entry| entry.expect("read sibling entry").path())
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    fn transaction_sibling(stage: &Path, kind: &str) -> PathBuf {
        let name = stage
            .file_name()
            .and_then(OsStr::to_str)
            .expect("UTF-8 transaction name");
        let sibling = name.replacen(".stage-", &format!(".{kind}-"), 1);
        stage.with_file_name(sibling)
    }

    fn injected(
        point: TransactionHookPoint,
    ) -> impl FnMut(TransactionHookPoint, &HookPaths) -> Result<(), String> {
        move |current, _| {
            if current == point {
                Err(format!("injected {current:?}"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn preserving_addition_never_overwrites_an_after_proof_occupant() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let added = output.join("config/settings_schema.json");
        fs::remove_file(&added).expect("remove managed destination for addition");
        let unchanged = output.join("layout/theme.liquid");
        let unchanged_before = fs::metadata(&unchanged).expect("inspect unchanged managed file");
        let occupant_identity = Arc::new(Mutex::new(None::<u64>));
        let occupant_identity_hook = occupant_identity.clone();
        let added_hook = added.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingInstallAbsenceProof
                && paths.runtime_path.as_deref() == Some(added_hook.as_path())
            {
                fs::write(&added_hook, b"concurrent-addition-occupant\n")
                    .expect("create destination after final absence proof");
                let metadata = fs::metadata(&added_hook).expect("inspect concurrent occupant");
                *occupant_identity_hook
                    .lock()
                    .expect("record concurrent occupant identity") = Some(metadata.ino());
            }
            Ok(())
        })
        .expect_err("after-proof destination occupant must prevent publication");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.committed());
        assert_eq!(
            fs::read(&added).expect("read preserved destination occupant"),
            b"concurrent-addition-occupant\n"
        );
        assert_eq!(
            fs::metadata(&added)
                .expect("reinspect destination occupant")
                .ino(),
            occupant_identity
                .lock()
                .expect("read concurrent occupant identity")
                .expect("hook recorded concurrent occupant identity")
        );
        let unchanged_after = fs::metadata(&unchanged).expect("reinspect unchanged managed file");
        assert_eq!(unchanged_after.ino(), unchanged_before.ino());
        assert_eq!(
            fs::read(unchanged).expect("read unchanged managed file"),
            b"new-theme\n"
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_replacement_restores_the_actual_after_proof_swap_occupant() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        let detached_prior = fixture
            .root
            .join(".runtime/theme/detached-prior-theme.liquid");
        let managed_hook = managed.clone();
        let detached_hook = detached_prior.clone();
        let replacement_identity = Arc::new(Mutex::new(None::<u64>));
        let replacement_identity_hook = replacement_identity.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingPriorProofBeforeMove
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                fs::rename(&managed_hook, &detached_hook).expect("detach expected prior object");
                fs::write(&managed_hook, b"after-proof-replacement\n")
                    .expect("create after-proof replacement");
                fs::set_permissions(&managed_hook, fs::Permissions::from_mode(0o644))
                    .expect("set replacement physical mode");
                *replacement_identity_hook
                    .lock()
                    .expect("record replacement identity") = Some(
                    fs::metadata(&managed_hook)
                        .expect("inspect replacement")
                        .ino(),
                );
            }
            Ok(())
        })
        .expect_err("actual moved replacement must not be overwritten");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(
            fs::read(&managed).expect("read restored replacement"),
            b"after-proof-replacement\n"
        );
        assert_eq!(
            fs::metadata(&managed).expect("reinspect replacement").ino(),
            replacement_identity
                .lock()
                .expect("read replacement identity")
                .expect("hook recorded replacement identity")
        );
        assert_eq!(
            fs::read(&detached_prior).expect("read detached expected prior object"),
            b"prior-theme\n"
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_replacement_restores_an_after_proof_same_inode_rewrite() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        let prior_inode = fs::metadata(&managed).expect("inspect prior object").ino();
        let managed_hook = managed.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingPriorProofBeforeMove
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                fs::write(&managed_hook, b"after-proof-same-inode-rewrite\n")
                    .expect("rewrite expected prior object after proof");
                assert_eq!(
                    fs::metadata(&managed_hook)
                        .expect("inspect rewritten prior object")
                        .ino(),
                    prior_inode
                );
            }
            Ok(())
        })
        .expect_err("same-inode rewritten actual object must not be overwritten");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(
            fs::read(&managed).expect("read restored rewritten object"),
            b"after-proof-same-inode-rewrite\n"
        );
        assert_eq!(
            fs::metadata(&managed)
                .expect("reinspect restored rewritten object")
                .ino(),
            prior_inode
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_replacement_deletion_after_proof_never_false_commits() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        let managed_hook = managed.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingPriorProofBeforeMove
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                fs::remove_file(&managed_hook).expect("delete expected prior after proof");
            }
            Ok(())
        })
        .expect_err("after-proof deletion must not become committed publication");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.committed());
        assert!(!managed.exists());
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_replacement_retains_prior_when_install_destination_is_reoccupied() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        let detached_baseline_prior = fixture
            .root
            .join(".runtime/theme/detached-baseline-prior-theme.liquid");
        let managed_hook = managed.clone();
        let detached_hook = detached_baseline_prior.clone();
        let occupant_identity = Arc::new(Mutex::new(None::<u64>));
        let occupant_identity_hook = occupant_identity.clone();
        let cleanup_calls = Arc::new(Mutex::new(0_usize));
        let cleanup_calls_hook = cleanup_calls.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingPriorMoveBeforeInstall
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                if managed_hook.exists() {
                    fs::rename(&managed_hook, &detached_hook)
                        .expect("detach baseline prior before simulating occupant");
                }
                fs::write(&managed_hook, b"between-move-and-install-occupant\n")
                    .expect("create install destination occupant");
                *occupant_identity_hook
                    .lock()
                    .expect("record install occupant identity") = Some(
                    fs::metadata(&managed_hook)
                        .expect("inspect install occupant")
                        .ino(),
                );
            }
            if matches!(
                point,
                TransactionHookPoint::BeforeStageCleanup
                    | TransactionHookPoint::BeforeBackupCleanup
                    | TransactionHookPoint::BeforeLockCleanup
                    | TransactionHookPoint::FinalCleanupSync
            ) {
                *cleanup_calls_hook.lock().expect("record cleanup hook") += 1;
            }
            Ok(())
        })
        .expect_err("reoccupied install destination must prevent publication");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.committed());
        assert_eq!(*cleanup_calls.lock().expect("read cleanup calls"), 0);
        assert_eq!(
            fs::read(&managed).expect("read install occupant"),
            b"between-move-and-install-occupant\n"
        );
        assert_eq!(
            fs::metadata(&managed)
                .expect("reinspect install occupant")
                .ino(),
            occupant_identity
                .lock()
                .expect("read install occupant identity")
                .expect("hook recorded install occupant identity")
        );
        let recovery = error
            .recovery_paths()
            .iter()
            .find(|path| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| name.contains(".backup-"))
            })
            .expect("identity-proven recovery directory is actionable");
        assert_eq!(
            fs::read(recovery.join("layout/theme.liquid")).expect("read actual prior in recovery"),
            b"prior-theme\n"
        );
        assert!(error.recovery_paths().iter().all(|path| path.exists()));
        let retry = materialize_preserving(&plan, &output)
            .expect_err("retained verified lock must physically block retry");
        assert_eq!(retry.stage(), Some(MaterializationStage::Lock));
    }

    #[test]
    fn preserving_rollback_refuses_a_byte_identical_different_inode_replacement() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        let detached_candidate = fixture
            .root
            .join(".runtime/theme/detached-installed-candidate.liquid");
        let managed_hook = managed.clone();
        let detached_hook = detached_candidate.clone();
        let replacement_identity = Arc::new(Mutex::new(None::<u64>));
        let replacement_identity_hook = replacement_identity.clone();
        let cleanup_calls = Arc::new(Mutex::new(0_usize));
        let cleanup_calls_hook = cleanup_calls.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingFileRenameBeforeVerify
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                fs::rename(&managed_hook, &detached_hook).expect("detach installed candidate");
                fs::write(&managed_hook, b"new-theme\n")
                    .expect("create byte-identical external replacement");
                fs::set_permissions(&managed_hook, fs::Permissions::from_mode(0o644))
                    .expect("set byte-identical replacement mode");
                *replacement_identity_hook
                    .lock()
                    .expect("record byte-identical replacement identity") = Some(
                    fs::metadata(&managed_hook)
                        .expect("inspect byte-identical replacement")
                        .ino(),
                );
            }
            if matches!(
                point,
                TransactionHookPoint::BeforeStageCleanup
                    | TransactionHookPoint::BeforeBackupCleanup
                    | TransactionHookPoint::BeforeLockCleanup
                    | TransactionHookPoint::FinalCleanupSync
            ) {
                *cleanup_calls_hook.lock().expect("record cleanup hook") += 1;
            }
            Ok(())
        })
        .expect_err("rollback authority must be exact installed object identity");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(*cleanup_calls.lock().expect("read cleanup calls"), 0);
        assert_eq!(
            fs::read(&managed).expect("read external replacement"),
            b"new-theme\n"
        );
        assert_eq!(
            fs::metadata(&managed)
                .expect("reinspect external replacement")
                .ino(),
            replacement_identity
                .lock()
                .expect("read byte-identical replacement identity")
                .expect("hook recorded replacement identity")
        );
        assert_eq!(
            fs::read(&detached_candidate).expect("read detached installed candidate"),
            b"new-theme\n"
        );
        assert!(error.recovery_paths().iter().all(|path| path.exists()));
        let retry = materialize_preserving(&plan, &output)
            .expect_err("retained verified lock must physically block retry");
        assert_eq!(retry.stage(), Some(MaterializationStage::Lock));
    }

    #[test]
    fn preserving_rollback_reports_only_proven_transaction_identity_paths() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        let detached_candidate = fixture
            .root
            .join(".runtime/theme/proof-only-detached-candidate.liquid");
        let moved_lock = fixture
            .root
            .join(".runtime/theme/.alpha-store.proven-original-lock");
        let managed_hook = managed.clone();
        let detached_hook = detached_candidate.clone();
        let moved_lock_hook = moved_lock.clone();
        let expected_lock = fixture
            .root
            .join(".runtime/theme/.alpha-store.materialize.lock");
        let expected_lock_hook = expected_lock.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingFileRenameBeforeVerify
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                fs::rename(&managed_hook, &detached_hook).expect("detach installed candidate");
                fs::write(&managed_hook, b"new-theme\n")
                    .expect("create byte-identical external replacement");
                fs::set_permissions(&managed_hook, fs::Permissions::from_mode(0o644))
                    .expect("set external replacement mode");
            }
            if point == TransactionHookPoint::BeforePreservingRollback {
                assert_eq!(paths.lock, expected_lock_hook);
                fs::rename(&paths.lock, &moved_lock_hook)
                    .expect("move proven transaction lock identity");
                fs::write(&paths.lock, b"unverified-lock-replacement\n")
                    .expect("create unverified expected lock path replacement");
                fs::set_permissions(&paths.lock, fs::Permissions::from_mode(0o600))
                    .expect("set unverified replacement lock mode");
            }
            Ok(())
        })
        .expect_err("lost rollback and lock proof must retain proof-only inventory");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.recovery_paths().contains(&expected_lock));
        assert!(error.recovery_paths().contains(&moved_lock));
        assert!(error.recovery_paths().iter().all(|path| path.exists()));
        assert!(
            error
                .to_string()
                .contains(&expected_lock.display().to_string())
        );
        assert!(error.to_string().contains("non-removable"));
        assert_eq!(
            fs::read(&expected_lock).expect("read unverified replacement lock"),
            b"unverified-lock-replacement\n"
        );
        let retry = materialize_preserving(&plan, &output)
            .expect_err("unverified expected lock path must physically block retry");
        assert_eq!(retry.stage(), Some(MaterializationStage::Lock));
    }

    #[test]
    fn preserving_new_namespace_hooks_reject_ancestor_root_and_top_level_swaps() {
        for case in ["ancestor", "runtime", "top-level"] {
            let fixture = Fixture::new();
            let plan = fixture.dev_plan();
            let output = fixture.runtime_output();
            fixture.seed_runtime_from_plan(&plan);
            let managed = output.join("layout/theme.liquid");
            fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
            let output_hook = output.clone();
            let parent = output
                .parent()
                .expect("runtime output has parent")
                .to_path_buf();
            let moved = match case {
                "ancestor" => fixture.root.join(".runtime/moved-theme-parent"),
                "runtime" => fixture.root.join(".runtime/theme/moved-runtime-root"),
                "top-level" => fixture.root.join(".runtime/theme/moved-layout"),
                _ => unreachable!(),
            };
            let moved_hook = moved.clone();
            let parent_hook = parent.clone();

            let error = materialize_preserving_with_hook(&plan, &output, move |point, _| {
                let should_swap = match case {
                    "ancestor" => {
                        point == TransactionHookPoint::AfterPreservingPriorProofBeforeMove
                    }
                    "runtime" => {
                        point == TransactionHookPoint::AfterPreservingPriorMoveBeforeInstall
                    }
                    "top-level" => point == TransactionHookPoint::BeforePreservingInstallRename,
                    _ => unreachable!(),
                };
                if should_swap {
                    match case {
                        "ancestor" => {
                            fs::rename(&parent_hook, &moved_hook).expect("move output ancestor");
                            fs::create_dir(&parent_hook).expect("replace output ancestor");
                        }
                        "runtime" => {
                            fs::rename(&output_hook, &moved_hook).expect("move runtime root");
                            fs::create_dir(&output_hook).expect("replace runtime root");
                        }
                        "top-level" => {
                            fs::rename(output_hook.join("layout"), &moved_hook)
                                .expect("move existing top-level runtime directory");
                            fs::create_dir(output_hook.join("layout"))
                                .expect("replace existing top-level runtime directory");
                        }
                        _ => unreachable!(),
                    }
                }
                Ok(())
            })
            .expect_err("new namespace hook identity swap must fail closed");

            assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
            assert_eq!(error.stage(), Some(MaterializationStage::Publish));
            assert!(!error.committed());
            assert!(moved.exists());
            match case {
                "ancestor" => {
                    assert!(error.recovery_paths().is_empty());
                    assert_eq!(
                        fs::read_dir(&parent)
                            .expect("read untouched replacement ancestor")
                            .count(),
                        0
                    );
                }
                "runtime" => {
                    assert!(error.recovery_paths().iter().all(|path| path.exists()));
                    assert_eq!(
                        fs::read_dir(&output)
                            .expect("read untouched replacement runtime")
                            .count(),
                        0
                    );
                }
                "top-level" => {
                    assert!(error.recovery_paths().iter().all(|path| path.exists()));
                    assert_eq!(
                        fs::read_dir(output.join("layout"))
                            .expect("read untouched replacement top-level directory")
                            .count(),
                        0
                    );
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn preserving_preidentity_lock_residue_is_observed_but_not_actionable() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);

        let error = materialize_preserving_with_hook(
            &plan,
            &output,
            injected(TransactionHookPoint::BeforeLockCreatedMetadata),
        )
        .expect_err("preidentity preserving lock setup must fail closed");

        let lock = fixture
            .root
            .join(".runtime/theme/.alpha-store.materialize.lock");
        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert!(error.recovery_paths().is_empty());
        assert!(lock.exists());
        assert!(error.to_string().contains(&lock.display().to_string()));
        assert!(error.to_string().contains("non-removable"));
        let retry = materialize_preserving(&plan, &output)
            .expect_err("unverified lock residue must physically block retry");
        assert_eq!(retry.stage(), Some(MaterializationStage::Lock));
    }

    #[test]
    fn preserving_committed_cleanup_failure_keeps_the_successful_outcome() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        fs::write(output.join("layout/theme.liquid"), b"prior-theme\n")
            .expect("seed changed managed runtime");

        let error = materialize_preserving_with_hook(
            &plan,
            &output,
            injected(TransactionHookPoint::AfterStageCleanupVerify),
        )
        .expect_err("committed preserving cleanup hook must return a typed warning");

        assert!(matches!(
            error,
            MaterializationError::PublishedCleanup { .. }
        ));
        assert!(error.committed());
        assert_eq!(error.stage(), None);
        let outcome = error
            .committed_outcome()
            .expect("published cleanup retains successful outcome");
        assert!(outcome.committed());
        assert_eq!(outcome.root_sha256(), plan.root_sha256());
        assert_eq!(outcome.owners(), plan.owners());
        assert_eq!(
            fs::read(output.join("layout/theme.liquid")).expect("read committed runtime"),
            b"new-theme\n"
        );
        assert_eq!(error.recovery_paths().len(), 3);
        assert!(error.recovery_paths().iter().all(|path| path.exists()));
    }

    #[test]
    fn preserving_ordinary_failures_reverse_one_and_multiple_applied_paths() {
        for fail_after in [1_usize, 2] {
            let fixture = Fixture::new();
            let plan = fixture.dev_plan();
            let output = fixture.runtime_output();
            fixture.seed_runtime_from_plan(&plan);
            write(&output, "assets/tool.js", b"prior-tool\n");
            write(&output, "layout/theme.liquid", b"prior-theme\n");
            let before = freeze_tree(&output, TreeKind::Source).expect("freeze prior runtime");
            let published = Arc::new(Mutex::new(Vec::new()));
            let published_hook = published.clone();

            let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
                if point == TransactionHookPoint::AfterPreservingFilePublish {
                    let path = paths
                        .runtime_path
                        .clone()
                        .expect("published hook has runtime path");
                    let mut paths = published_hook.lock().expect("record published paths");
                    paths.push(path);
                    if paths.len() == fail_after {
                        return Err(format!("injected failure after {fail_after} publishes"));
                    }
                }
                Ok(())
            })
            .expect_err("later ordinary publication failure must roll back");

            assert!(matches!(error, MaterializationError::Failed { .. }));
            assert_eq!(error.stage(), Some(MaterializationStage::Publish));
            assert_eq!(
                published.lock().expect("read published paths").len(),
                fail_after
            );
            assert_eq!(
                freeze_tree(&output, TreeKind::Source).expect("freeze restored runtime"),
                before
            );
            assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
        }
    }

    #[test]
    fn preserving_proven_rollback_restores_exact_prior_identity_and_physical_mode() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        fs::set_permissions(&managed, fs::Permissions::from_mode(0o1644))
            .expect("seed prior special physical mode");
        let prior = fs::metadata(&managed).expect("inspect exact prior object");
        let managed_hook = managed.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingFilePublish
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                return Err("force exact actual-object rollback".to_owned());
            }
            Ok(())
        })
        .expect_err("post-publication failure must restore the exact prior object");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(
            fs::read(&managed).expect("read exact restored prior bytes"),
            b"prior-theme\n"
        );
        let restored = fs::metadata(&managed).expect("inspect exact restored prior object");
        assert_eq!(restored.ino(), prior.ino());
        assert_eq!(restored.permissions().mode() & 0o7777, 0o1644);
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_proven_rollback_returns_an_added_destination_to_absent() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("config/settings_schema.json");
        fs::remove_file(&managed).expect("remove managed destination for addition");
        let managed_hook = managed.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingFilePublish
                && paths.runtime_path.as_deref() == Some(managed_hook.as_path())
            {
                return Err("force addition rollback".to_owned());
            }
            Ok(())
        })
        .expect_err("post-publication addition failure must roll back to absent");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!managed.exists());
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_post_rename_failure_records_the_applied_path_before_rollback() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        write(&output, "layout/theme.liquid", b"prior-theme\n");

        let error = materialize_preserving_with_hook(
            &plan,
            &output,
            injected(TransactionHookPoint::AfterPreservingFileRenameBeforeVerify),
        )
        .expect_err("first post-rename verification must roll back the applied path");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(
            fs::read(output.join("layout/theme.liquid")).expect("read restored managed path"),
            b"prior-theme\n"
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_ordinary_rollback_keeps_an_unrelated_concurrent_change() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        write(&output, "layout/theme.liquid", b"prior-theme\n");
        write(&output, "assets/runtime-only.bin", b"prior-unmanaged\n");
        let unmanaged = output.join("assets/runtime-only.bin");
        let unmanaged_hook = unmanaged.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, _| {
            if point == TransactionHookPoint::AfterPreservingFilePublish {
                fs::write(&unmanaged_hook, b"concurrent-unmanaged\n")
                    .expect("mutate unrelated runtime file");
                return Err("force ordinary rollback".to_owned());
            }
            Ok(())
        })
        .expect_err("publication hook must force rollback");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(
            fs::read(output.join("layout/theme.liquid")).expect("read restored managed file"),
            b"prior-theme\n"
        );
        assert_eq!(
            fs::read(unmanaged).expect("read unrelated concurrent file"),
            b"concurrent-unmanaged\n"
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_rollback_refuses_to_overwrite_a_concurrently_changed_applied_path() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        write(&output, "layout/theme.liquid", b"prior-theme\n");
        let applied = Arc::new(Mutex::new(None::<PathBuf>));
        let applied_hook = applied.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingFilePublish {
                *applied_hook.lock().expect("record applied path") = paths.runtime_path.clone();
                return Err("force rollback after publication".to_owned());
            }
            if point == TransactionHookPoint::BeforePreservingRollback {
                let path = applied_hook
                    .lock()
                    .expect("read applied path")
                    .clone()
                    .expect("an applied path was recorded");
                fs::write(path, b"concurrent-managed\n")
                    .expect("mutate applied destination before rollback proof");
            }
            Ok(())
        })
        .expect_err("lost rollback proof must be typed fatal");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(
            fs::read(output.join("layout/theme.liquid")).expect("read concurrent replacement"),
            b"concurrent-managed\n"
        );
        let retained = transaction_paths(&fixture.root.join(".runtime/theme"));
        assert!(
            retained
                .iter()
                .any(|path| path.extension() == Some(OsStr::new("lock")))
        );
        assert!(retained.iter().any(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.contains(".backup-"))
        }));
        assert!(!error.recovery_paths().is_empty());
    }

    #[test]
    fn preserving_precommit_identity_swaps_fail_at_the_exact_gate() {
        for swap_root in [true, false] {
            let fixture = Fixture::new();
            let plan = fixture.dev_plan();
            let output = fixture.runtime_output();
            fixture.seed_runtime_from_plan(&plan);
            write(&output, "layout/theme.liquid", b"prior-theme\n");
            let output_hook = output.clone();
            let moved = if swap_root {
                fixture.root.join(".runtime/moved-runtime-root")
            } else {
                fixture.root.join(".runtime/moved-assets")
            };
            let moved_hook = moved.clone();

            let error = materialize_preserving_with_hook(&plan, &output, move |point, _| {
                if point == TransactionHookPoint::AfterPreservingSnapshot {
                    if swap_root {
                        fs::rename(&output_hook, &moved_hook).expect("move runtime root");
                        fs::create_dir(&output_hook).expect("replace runtime root");
                    } else {
                        fs::rename(output_hook.join("assets"), &moved_hook)
                            .expect("move top-level runtime directory");
                        fs::create_dir(output_hook.join("assets"))
                            .expect("replace top-level runtime directory");
                    }
                }
                Ok(())
            })
            .expect_err("runtime identity drift must fail closed");

            assert!(matches!(error, MaterializationError::Failed { .. }));
            assert_eq!(error.stage(), Some(MaterializationStage::Backup));
            assert!(
                error
                    .to_string()
                    .contains("filesystem identity or mode changed"),
                "unexpected identity error: {error}"
            );
            assert!(moved.exists());
            assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
        }
    }

    fn assert_post_seal_managed_bytes_mutation_fails(relative: &str, existing: bool) {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let runtime_path = output.join(relative);
        if existing {
            fs::write(&runtime_path, b"prior-managed\n").expect("seed changed managed runtime");
        } else {
            fs::remove_file(&runtime_path).expect("remove managed runtime for addition");
        }
        let before = freeze_tree(&output, TreeKind::Source).expect("freeze prior runtime");
        let relative = relative.to_owned();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingSnapshot {
                let stage = paths.stage.as_ref().expect("snapshot hook has stage path");
                fs::write(stage.join(&relative), b"post-seal-mutated\n")
                    .expect("mutate sealed managed stage bytes");
            }
            Ok(())
        })
        .expect_err("post-seal managed bytes cannot become desired authority");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::StageSeal));
        assert!(!error.committed());
        assert!(error.committed_outcome().is_none());
        assert!(error.recovery_paths().is_empty());
        assert_eq!(
            freeze_tree(&output, TreeKind::Source).expect("freeze unchanged runtime"),
            before
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_rejects_post_seal_changed_managed_bytes() {
        assert_post_seal_managed_bytes_mutation_fails("layout/theme.liquid", true);
    }

    #[test]
    fn preserving_rejects_post_seal_added_managed_bytes() {
        assert_post_seal_managed_bytes_mutation_fails("config/settings_schema.json", false);
    }

    fn assert_post_seal_managed_mode_mutation_fails(mutated_mode: u32) {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        write(&output, "layout/theme.liquid", b"prior-theme\n");
        let before = freeze_tree(&output, TreeKind::Source).expect("freeze prior runtime");

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingSnapshot {
                let stage = paths.stage.as_ref().expect("snapshot hook has stage path");
                let managed = stage.join("layout/theme.liquid");
                fs::set_permissions(&managed, fs::Permissions::from_mode(mutated_mode))
                    .expect("mutate sealed managed physical mode");
                assert_eq!(
                    fs::metadata(&managed)
                        .expect("inspect mutated managed stage mode")
                        .permissions()
                        .mode()
                        & 0o7777,
                    mutated_mode
                );
            }
            Ok(())
        })
        .expect_err("same-Git-class physical mode drift must fail precommit");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::StageSeal));
        assert!(!error.committed());
        assert!(error.committed_outcome().is_none());
        assert!(error.recovery_paths().is_empty());
        assert_eq!(
            freeze_tree(&output, TreeKind::Source).expect("freeze unchanged runtime"),
            before
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_rejects_post_seal_managed_physical_mode_drift() {
        assert_post_seal_managed_mode_mutation_fails(0o600);
    }

    #[test]
    fn preserving_rejects_post_seal_managed_special_mode_drift() {
        assert_post_seal_managed_mode_mutation_fails(0o1644);
    }

    fn assert_preserving_pre_rename_mode_drift_fails(mutated_mode: u32) {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        fs::set_permissions(&managed, fs::Permissions::from_mode(0o644))
            .expect("set prior managed physical mode");
        let before = freeze_tree(&output, TreeKind::Source).expect("freeze prior runtime");
        let prior_metadata = fs::metadata(&managed).expect("inspect prior managed file");
        let expected_runtime_path = managed.clone();
        let hook_calls = Arc::new(Mutex::new(0_usize));
        let hook_calls_mut = hook_calls.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::BeforePreservingFileRename
                && paths.runtime_path.as_deref() == Some(expected_runtime_path.as_path())
            {
                let stage = paths.stage.as_ref().expect("rename hook has stage path");
                let staged = stage.join("layout/theme.liquid");
                fs::set_permissions(&staged, fs::Permissions::from_mode(mutated_mode))
                    .expect("mutate managed stage physical mode before rename");
                assert_eq!(
                    fs::metadata(&staged)
                        .expect("inspect mutated managed stage")
                        .permissions()
                        .mode()
                        & 0o7777,
                    mutated_mode
                );
                *hook_calls_mut.lock().expect("record pre-rename hook") += 1;
            }
            Ok(())
        })
        .expect_err("pre-rename stage mode drift must fail before namespace mutation");

        assert_eq!(*hook_calls.lock().expect("read pre-rename hook"), 1);
        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.committed());
        assert!(error.committed_outcome().is_none());
        assert!(error.recovery_paths().is_empty());
        assert_eq!(
            freeze_tree(&output, TreeKind::Source).expect("freeze unchanged runtime"),
            before
        );
        let current = fs::metadata(&managed).expect("inspect unchanged managed file");
        assert_eq!(current.ino(), prior_metadata.ino());
        assert_eq!(current.permissions().mode() & 0o7777, 0o644);
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_pre_rename_rejects_managed_physical_mode_drift() {
        assert_preserving_pre_rename_mode_drift_fails(0o600);
    }

    #[test]
    fn preserving_pre_rename_rejects_managed_special_mode_drift() {
        assert_preserving_pre_rename_mode_drift_fails(0o1644);
    }

    fn assert_preserving_post_rename_mode_drift_rolls_back(mutated_mode: u32) {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let managed = output.join("layout/theme.liquid");
        fs::write(&managed, b"prior-theme\n").expect("seed changed managed runtime");
        fs::set_permissions(&managed, fs::Permissions::from_mode(0o644))
            .expect("set prior managed physical mode");
        let before = freeze_tree(&output, TreeKind::Source).expect("freeze prior runtime");
        let expected_runtime_path = managed.clone();
        let hook_calls = Arc::new(Mutex::new(0_usize));
        let hook_calls_mut = hook_calls.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::AfterPreservingFileRenameBeforeVerify
                && paths.runtime_path.as_deref() == Some(expected_runtime_path.as_path())
            {
                fs::set_permissions(
                    &expected_runtime_path,
                    fs::Permissions::from_mode(mutated_mode),
                )
                .expect("mutate published managed physical mode before verification");
                assert_eq!(
                    fs::metadata(&expected_runtime_path)
                        .expect("inspect mutated published managed file")
                        .permissions()
                        .mode()
                        & 0o7777,
                    mutated_mode
                );
                *hook_calls_mut.lock().expect("record post-rename hook") += 1;
            }
            Ok(())
        })
        .expect_err("post-rename mode drift must enter reverse rollback");

        assert_eq!(*hook_calls.lock().expect("read post-rename hook"), 1);
        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.committed());
        assert!(error.committed_outcome().is_none());
        assert!(error.recovery_paths().is_empty());
        assert_eq!(
            freeze_tree(&output, TreeKind::Source).expect("freeze rolled-back runtime"),
            before
        );
        assert_eq!(
            fs::metadata(&managed)
                .expect("inspect restored managed file")
                .permissions()
                .mode()
                & 0o7777,
            0o644
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_post_rename_rejects_managed_physical_mode_drift() {
        assert_preserving_post_rename_mode_drift_rolls_back(0o600);
    }

    #[test]
    fn preserving_post_rename_rejects_managed_special_mode_drift() {
        assert_preserving_post_rename_mode_drift_rolls_back(0o1644);
    }

    #[test]
    fn preserving_final_validation_rejects_changed_mode_drift_but_keeps_equal_special_bits() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        let changed = output.join("layout/theme.liquid");
        fs::write(&changed, b"prior-theme\n").expect("seed changed managed runtime");
        fs::set_permissions(&changed, fs::Permissions::from_mode(0o644))
            .expect("set prior changed mode");
        let equal = output.join("assets/tool.js");
        fs::set_permissions(&equal, fs::Permissions::from_mode(0o1755))
            .expect("seed equal managed special mode");
        let equal_before = fs::metadata(&equal).expect("inspect equal managed file");
        assert_eq!(equal_before.permissions().mode() & 0o7777, 0o1755);
        let before = freeze_tree(&output, TreeKind::Source).expect("freeze prior runtime");
        let changed_hook = changed.clone();
        let hook_calls = Arc::new(Mutex::new(0_usize));
        let hook_calls_mut = hook_calls.clone();

        let error = materialize_preserving_with_hook(&plan, &output, move |point, _| {
            if point == TransactionHookPoint::BeforePreservingPublishedValidation {
                fs::set_permissions(&changed_hook, fs::Permissions::from_mode(0o600))
                    .expect("mutate changed managed mode before final validation");
                assert_eq!(
                    fs::metadata(&changed_hook)
                        .expect("inspect final mode mutation")
                        .permissions()
                        .mode()
                        & 0o7777,
                    0o600
                );
                *hook_calls_mut.lock().expect("record final validation hook") += 1;
            }
            Ok(())
        })
        .expect_err("final changed-path mode drift must roll back before commit");

        assert_eq!(*hook_calls.lock().expect("read final validation hook"), 1);
        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(
            error.stage(),
            Some(MaterializationStage::PublishedValidation)
        );
        assert!(!error.committed());
        assert!(error.committed_outcome().is_none());
        assert!(error.recovery_paths().is_empty());
        assert_eq!(
            freeze_tree(&output, TreeKind::Source).expect("freeze rolled-back runtime"),
            before
        );
        let equal_after = fs::metadata(&equal).expect("inspect retained equal managed file");
        assert_eq!(equal_after.ino(), equal_before.ino());
        assert_eq!(equal_after.permissions().mode() & 0o7777, 0o1755);
        assert_eq!(
            fs::metadata(&changed)
                .expect("inspect restored changed managed file")
                .permissions()
                .mode()
                & 0o7777,
            0o644
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn preserving_pre_rename_failure_may_leave_only_residual_empty_directories() {
        let fixture = Fixture::new();
        let plan = fixture.dev_plan();
        let output = fixture.runtime_output();
        fixture.seed_runtime_from_plan(&plan);
        fs::remove_file(output.join("config/settings_schema.json"))
            .expect("remove managed file before preserving add");
        fs::remove_dir(output.join("config")).expect("remove now-empty managed directory");
        let expected_runtime_path = output.join("config/settings_schema.json");

        let error = materialize_preserving_with_hook(&plan, &output, move |point, paths| {
            if point == TransactionHookPoint::BeforePreservingFileRename
                && paths.runtime_path.as_deref() == Some(expected_runtime_path.as_path())
            {
                return Err("injected failure after nested directory creation".to_owned());
            }
            Ok(())
        })
        .expect_err("pre-rename hook must fail publication");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        let residual = output.join("config");
        assert!(residual.is_dir());
        assert_eq!(
            fs::read_dir(residual)
                .expect("read residual directory")
                .count(),
            0
        );
        assert!(transaction_paths(&fixture.root.join(".runtime/theme")).is_empty());
    }

    #[test]
    fn review_only_runtime_replacement_deletes_stale_and_reports_non_deliverable() {
        let (fixture, plan) = review_only_plan_fixture();
        let root = plan.repository().project_root.clone();
        let output = root.join(".runtime/review/alpha-store");
        write(
            &root,
            ".runtime/review/alpha-store/assets/stale.js",
            b"stale\n",
        );
        write(
            &root,
            ".runtime/review/alpha-store/templates/reviewed.json",
            b"last-good\n",
        );
        write(
            &root,
            "overlays/templates/reviewed.json",
            br#"{"layer":"ambient-after-plan"}"#,
        );
        write(
            &root,
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );

        let outcome = materialize(&plan, &output).expect("publish review-only runtime");

        assert!(outcome.committed());
        assert!(!outcome.deliverable());
        assert_eq!(outcome.root_sha256(), plan.root_sha256());
        assert_eq!(outcome.hash_algorithm(), "theme-tree-sha256-v2");
        assert_eq!(outcome.store(), "alpha-store");
        assert!(!output.join("assets/stale.js").exists());
        let reviewed = output.join("templates/reviewed.json");
        assert_eq!(
            fs::read(&reviewed).expect("read current frozen review payload"),
            br#"{"layer":"current-overlay-drift"}"#
        );
        assert_eq!(
            fs::metadata(reviewed)
                .expect("inspect review payload mode")
                .permissions()
                .mode()
                & 0o7777,
            0o755
        );
        assert!(!plan.expected_evaluation().deliverable);
        drop(fixture);
    }

    #[test]
    fn review_only_dist_is_rejected_before_any_transaction_side_effect() {
        let (fixture, plan) = review_only_plan_fixture();
        let root = plan.repository().project_root.clone();
        let output = root.join("dist/alpha-store");
        let sentinel = output.join("sentinel.txt");
        let sibling = root.join("dist/.alpha-store.unrelated");
        write(&root, "dist/alpha-store/sentinel.txt", b"last-good\n");
        write(&root, "dist/.alpha-store.unrelated", b"unrelated\n");
        let before_output = fs::read(&sentinel).expect("read existing output sentinel");
        let before_sibling = fs::read(&sibling).expect("read existing transaction sibling");

        let error = materialize(&plan, &output).expect_err("review-only dist must be rejected");

        assert_eq!(error.stage(), Some(MaterializationStage::Validate));
        assert!(!error.committed());
        assert!(error.recovery_paths().is_empty());
        assert!(
            error
                .to_string()
                .contains("review-only output must stay in the project .runtime tree")
        );
        assert_eq!(
            error.guidance(),
            "choose a canonical project-local .runtime/.../alpha-store target for review-only output"
        );
        assert!(!error.guidance().contains("dist"));
        assert_eq!(fs::read(sentinel).unwrap(), before_output);
        assert_eq!(fs::read(sibling).unwrap(), before_sibling);
        assert_eq!(
            sibling_paths(&root.join("dist")),
            vec![root.join("dist/.alpha-store.unrelated"), output]
        );

        let wrong_store = root.join(".runtime/review/beta-store");
        let error = materialize(&plan, &wrong_store)
            .expect_err("review-only output must retain the wrong-store validation contract");
        assert_eq!(error.stage(), Some(MaterializationStage::Validate));
        assert!(
            error
                .to_string()
                .contains("output must end with the evaluated store")
        );
        assert!(!wrong_store.exists());
        drop(fixture);
    }

    #[test]
    fn review_only_committed_cleanup_outcome_retains_false_deliverability() {
        let (fixture, plan) = review_only_plan_fixture();
        let output = plan
            .repository()
            .project_root
            .join(".runtime/review/alpha-store");

        let error = materialize_with_hook(
            &plan,
            &output,
            injected(TransactionHookPoint::BeforeLockCleanupMutationSync),
        )
        .expect_err("committed cleanup failure must retain successful review-only outcome");

        assert!(error.committed());
        let outcome = error.committed_outcome().expect("committed review outcome");
        assert!(outcome.committed());
        assert!(!outcome.deliverable());
        assert_eq!(outcome.root_sha256(), plan.root_sha256());
        assert_eq!(outcome.requested_output(), output);
        assert!(output.exists());
        assert!(
            error
                .to_string()
                .contains("materialize cleanup after commit")
        );
        drop(fixture);
    }

    #[test]
    fn stage_file_write_failure_leaves_first_build_without_output() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), |point, paths| {
            if point == TransactionHookPoint::BeforeStageFileWrite {
                let stage = paths.stage.as_ref().expect("stage path");
                assert_eq!(
                    fs::metadata(stage)
                        .expect("inspect sibling stage")
                        .permissions()
                        .mode()
                        & 0o777,
                    0o700
                );
                return Err("injected stage write failure".to_owned());
            }
            Ok(())
        })
        .expect_err("stage write injection must fail");

        assert_eq!(error.stage(), Some(MaterializationStage::StageWrite));
        assert!(!error.committed());
        assert!(!fixture.output().exists());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn lock_setup_failure_removes_the_created_lock_before_returning() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), |point, paths| {
            if point == TransactionHookPoint::AfterLockCreate {
                assert_eq!(
                    fs::metadata(&paths.lock)
                        .expect("inspect exclusive lock")
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
                assert_eq!(
                    fs::read_to_string(&paths.lock).expect("read lock owner"),
                    format!("{}\n", std::process::id())
                );
                return Err("injected lock setup failure".to_owned());
            }
            Ok(())
        })
        .expect_err("lock setup injection must fail");

        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert!(!error.committed());
        assert!(!fixture.output().exists());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn lock_post_create_metadata_failure_cleans_proven_object() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::AfterLockPathCreate),
        )
        .expect_err("lock metadata setup failure must abort");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert!(error.recovery_paths().is_empty());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn lock_metadata_failure_before_identity_reports_unverified_residue_and_blocks_retry() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::BeforeLockCreatedMetadata),
        )
        .expect_err("lock metadata failure before identity must retain the path");

        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert!(error.recovery_paths().is_empty());
        assert_eq!(
            error.to_string(),
            format!(
                "materialize lock: rollback failed: {}: injected BeforeLockCreatedMetadata; observed unverified setup path (non-removable): {}; retry is blocked until the observed path is verified and removed manually",
                fixture.output().display(),
                lock.display()
            )
        );
        assert!(lock.exists());
        assert!(fs::read(&lock).unwrap().is_empty());
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        assert_eq!(sibling_paths(&fixture.root.join("dist")), vec![lock]);

        let retry = materialize(&fixture.plan, fixture.output())
            .expect_err("unverified lock residue must block retry");
        assert!(matches!(retry, MaterializationError::Failed { .. }));
        assert_eq!(retry.stage(), Some(MaterializationStage::Lock));
        assert!(retry.to_string().contains("exclusive materialization lock"));
    }

    #[test]
    fn lock_post_create_identity_failure_retains_exact_replacement_path() {
        let fixture = Fixture::new();
        let replacement = b"setup-replacement-lock\n";
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterLockPathCreate {
                fs::rename(
                    &paths.lock,
                    paths.lock.with_extension("setup-original-lock"),
                )
                .expect("move setup lock");
                fs::write(&paths.lock, replacement).expect("create setup replacement lock");
            }
            Ok(())
        })
        .expect_err("lock identity setup failure must abort");

        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let original = lock.with_extension("setup-original-lock");
        let expected_recovery = vec![original.clone()];
        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = vec![lock.clone(), original.clone()];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(fs::read(lock).unwrap(), replacement);
        assert!(fs::read(original).unwrap().is_empty());
    }

    #[test]
    fn lock_post_create_sync_failure_cleans_proven_object() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::BeforeLockSetupSync),
        )
        .expect_err("lock sync setup failure must abort");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert!(error.recovery_paths().is_empty());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn stage_post_create_metadata_failure_cleans_stage_and_lock() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::AfterStagePathCreate),
        )
        .expect_err("stage metadata setup failure must abort");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::StageWrite));
        assert!(error.recovery_paths().is_empty());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn stage_metadata_failure_before_identity_reports_unverified_residue_and_blocks_retry() {
        let fixture = Fixture::new();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeStageCreatedMetadata {
                *captured_hook.lock().unwrap() = paths.stage.clone();
                return Err("injected stage metadata failure before identity".to_owned());
            }
            Ok(())
        })
        .expect_err("stage metadata failure before identity must retain the path");

        let stage = captured.lock().unwrap().clone().expect("captured stage");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::StageWrite));
        assert_eq!(error.recovery_paths(), std::slice::from_ref(&lock));
        assert_eq!(
            error.to_string(),
            format!(
                "materialize stage-write: rollback failed: {}: injected stage metadata failure before identity; observed unverified setup path (non-removable): {}; retry is blocked until the observed path is verified and removed manually",
                fixture.output().display(),
                stage.display()
            )
        );
        assert!(stage.exists());
        assert!(fs::read_dir(&stage).unwrap().next().is_none());
        assert_eq!(
            fs::metadata(&stage).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::read_to_string(&lock).unwrap(),
            format!("{}\n", std::process::id())
        );
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        let mut expected_inventory = vec![stage, lock];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );

        let retry = materialize(&fixture.plan, fixture.output())
            .expect_err("unverified stage residue and proven lock must block retry");
        assert!(matches!(retry, MaterializationError::Failed { .. }));
        assert_eq!(retry.stage(), Some(MaterializationStage::Lock));
        assert!(retry.to_string().contains("exclusive materialization lock"));
    }

    #[test]
    fn stage_post_create_identity_failure_retains_exact_stage_and_lock_paths() {
        let fixture = Fixture::new();
        let replacement = b"setup-replacement-stage\n";
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterStagePathCreate {
                let stage = paths.stage.as_ref().expect("stage path");
                *captured_hook.lock().unwrap() = Some(stage.clone());
                fs::rename(stage, stage.with_extension("setup-original-stage"))
                    .expect("move setup stage");
                fs::create_dir(stage).expect("create setup replacement stage");
                fs::write(stage.join("replacement"), replacement)
                    .expect("write setup replacement stage");
            }
            Ok(())
        })
        .expect_err("stage identity setup failure must abort");

        let stage = captured.lock().unwrap().clone().expect("captured stage");
        let original = stage.with_extension("setup-original-stage");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected_recovery = vec![original.clone(), lock.clone()];
        expected_recovery.sort();
        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::StageWrite));
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = vec![stage.clone(), original.clone(), lock];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(fs::read(stage.join("replacement")).unwrap(), replacement);
        assert!(fs::read_dir(original).unwrap().next().is_none());
    }

    #[test]
    fn stage_post_create_sync_failure_cleans_stage_and_lock() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::BeforeStageSetupSync),
        )
        .expect_err("stage sync setup failure must abort");

        assert!(matches!(error, MaterializationError::Failed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::StageWrite));
        assert!(error.recovery_paths().is_empty());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn lock_replacement_after_creation_aborts_before_stage_or_publish() {
        let fixture = Fixture::new();
        let replacement = b"replacement-lock\n";
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterLockCreate {
                fs::rename(&paths.lock, paths.lock.with_extension("original-lock"))
                    .expect("move opened lock");
                fs::write(&paths.lock, replacement).expect("write replacement lock");
            }
            Ok(())
        })
        .expect_err("replaced lock must abort the transaction");

        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert!(!error.committed());
        assert!(!fixture.output().exists());
        assert_eq!(
            fs::read(fixture.root.join("dist/.alpha-store.materialize.lock")).unwrap(),
            replacement
        );
    }

    #[test]
    fn removed_lock_after_creation_aborts_before_stage_or_publish() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), |point, paths| {
            if point == TransactionHookPoint::AfterLockCreate {
                fs::remove_file(&paths.lock).expect("remove opened lock path");
            }
            Ok(())
        })
        .expect_err("removed lock must abort the transaction");

        assert_eq!(error.stage(), Some(MaterializationStage::Lock));
        assert!(!error.committed());
        assert!(!fixture.output().exists());
    }

    #[test]
    fn moved_stage_is_reverified_before_any_plan_bytes_are_written() {
        let fixture = Fixture::new();
        let outside = tempfile::tempdir().expect("create outside directory");
        let moved_stage = outside.path().join("moved-stage");
        let moved_for_hook = moved_stage.clone();
        let mut moved = false;
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeStageFileWrite && !moved {
                fs::rename(paths.stage.as_ref().expect("stage path"), &moved_for_hook)
                    .expect("move opened stage outside output parent");
                moved = true;
            }
            Ok(())
        })
        .expect_err("moved stage must fail closed");

        assert_eq!(error.stage(), Some(MaterializationStage::StageWrite));
        assert!(!error.committed());
        assert!(!fixture.output().exists());
        assert!(!moved_stage.join("layout/theme.liquid").exists());
        assert!(!moved_stage.join("assets/tool.js").exists());
    }

    #[test]
    fn lock_is_reverified_at_every_forward_transaction_boundary() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        for boundary in [
            TransactionHookPoint::BeforeStageSeal,
            TransactionHookPoint::BeforeBackup,
            TransactionHookPoint::AfterBackupRenameBeforeVerify,
            TransactionHookPoint::AfterBackup,
            TransactionHookPoint::BeforePublish,
            TransactionHookPoint::AfterPublishRenameBeforeVerify,
            TransactionHookPoint::AfterPublish,
            TransactionHookPoint::BeforePublishedValidation,
        ] {
            let fixture = Fixture::new();
            fixture.create_old();
            let mut replaced = false;
            let calls = std::sync::Arc::new(AtomicUsize::new(0));
            let calls_hook = calls.clone();
            let error =
                materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
                    if point == boundary && !replaced {
                        calls_hook.fetch_add(1, AtomicOrdering::SeqCst);
                        fs::rename(
                            &paths.lock,
                            paths.lock.with_extension("boundary-original-lock"),
                        )
                        .expect("move lock at transaction boundary");
                        fs::write(&paths.lock, b"replacement-boundary-lock\n")
                            .expect("replace lock at transaction boundary");
                        replaced = true;
                    }
                    Ok(())
                })
                .expect_err("lost lock must abort before commit");

            assert_eq!(
                calls.load(AtomicOrdering::SeqCst),
                1,
                "boundary {boundary:?}"
            );
            assert!(!error.committed(), "boundary {boundary:?}");
            assert_eq!(
                fs::read(fixture.root.join("dist/.alpha-store.materialize.lock")).unwrap(),
                b"replacement-boundary-lock\n",
                "boundary {boundary:?}"
            );
        }
    }

    #[test]
    fn stage_seal_failure_preserves_last_good_artifact() {
        let fixture = Fixture::new();
        fixture.create_old();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), |point, paths| {
            if point == TransactionHookPoint::BeforeStageSeal {
                let stage = paths.stage.as_ref().expect("stage path");
                fs::write(stage.join("layout/theme.liquid"), b"tampered-stage\n")
                    .expect("tamper staged bytes");
            }
            Ok(())
        })
        .expect_err("stage seal injection must fail");

        assert_eq!(error.stage(), Some(MaterializationStage::StageSeal));
        assert!(error.to_string().contains("frozen plan"));
        fixture.assert_old();
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn stage_seal_rejects_directory_mode_drift() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), |point, paths| {
            if point == TransactionHookPoint::BeforeStageSeal {
                let stage = paths.stage.as_ref().expect("stage path");
                fs::set_permissions(stage.join("assets"), fs::Permissions::from_mode(0o777))
                    .expect("change stage directory mode");
            }
            Ok(())
        })
        .expect_err("stage directory mode drift must fail sealing");

        assert_eq!(error.stage(), Some(MaterializationStage::StageSeal));
        assert!(!fixture.output().exists());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn stage_seal_rejects_file_special_permission_bits() {
        for mode in [0o4755, 0o2755, 0o1755] {
            let fixture = Fixture::new();
            let error =
                materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
                    if point == TransactionHookPoint::BeforeStageSeal {
                        let path = paths
                            .stage
                            .as_ref()
                            .expect("stage path")
                            .join("assets/tool.js");
                        fs::set_permissions(&path, fs::Permissions::from_mode(mode))
                            .expect("set special file mode");
                        assert_eq!(
                            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
                            mode
                        );
                    }
                    Ok(())
                })
                .expect_err("special artifact file mode must fail sealing");

            assert_eq!(error.stage(), Some(MaterializationStage::StageSeal));
            assert!(!fixture.output().exists());
        }
    }

    #[test]
    fn stage_seal_rejects_directory_special_permission_bits() {
        for mode in [0o4755, 0o2755, 0o1755] {
            let fixture = Fixture::new();
            let error =
                materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
                    if point == TransactionHookPoint::BeforeStageSeal {
                        let path = paths.stage.as_ref().expect("stage path").join("assets");
                        fs::set_permissions(&path, fs::Permissions::from_mode(mode))
                            .expect("set special directory bit");
                        assert_eq!(
                            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
                            mode
                        );
                    }
                    Ok(())
                })
                .expect_err("special artifact directory mode must fail sealing");

            assert_eq!(error.stage(), Some(MaterializationStage::StageSeal));
            assert!(!fixture.output().exists());
        }
    }

    #[test]
    fn stage_seal_rejects_an_extra_empty_directory() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), |point, paths| {
            if point == TransactionHookPoint::BeforeStageSeal {
                let stage = paths.stage.as_ref().expect("stage path");
                fs::create_dir(stage.join("sections")).expect("create extra empty directory");
                fs::set_permissions(stage.join("sections"), fs::Permissions::from_mode(0o755))
                    .expect("set extra directory mode");
            }
            Ok(())
        })
        .expect_err("extra empty stage directory must fail sealing");

        assert_eq!(error.stage(), Some(MaterializationStage::StageSeal));
        assert!(!fixture.output().exists());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn failures_before_and_after_backup_keep_the_complete_last_good_artifact() {
        for point in [
            TransactionHookPoint::BeforeBackup,
            TransactionHookPoint::AfterBackup,
        ] {
            let fixture = Fixture::new();
            fixture.create_old();
            let error = materialize_with_hook(&fixture.plan, &fixture.output(), injected(point))
                .expect_err("backup injection must fail");

            assert_eq!(error.stage(), Some(MaterializationStage::Backup));
            fixture.assert_old();
            assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
        }
    }

    #[test]
    fn backup_rename_success_is_remembered_when_first_postcheck_fails() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let fixture = Fixture::new();
        fixture.create_old();
        let stage = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stage_hook = stage.clone();
        let after_backup_calls = std::sync::Arc::new(AtomicUsize::new(0));
        let after_backup_calls_hook = after_backup_calls.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterBackupRenameBeforeVerify {
                let stage = paths.stage.as_ref().expect("stage path").clone();
                let backup = transaction_sibling(&stage, "backup");
                assert!(
                    !paths.output.exists(),
                    "output moved before post-rename hook"
                );
                assert!(stage.exists(), "stage remains before publish");
                assert_eq!(
                    fs::read(backup.join("layout/theme.liquid")).unwrap(),
                    b"last-good\n"
                );
                fs::rename(
                    &paths.lock,
                    paths.lock.with_extension("post-backup-original-lock"),
                )
                .expect("move lock after backup rename");
                fs::write(&paths.lock, b"post-backup-replacement-lock\n")
                    .expect("replace lock after backup rename");
                *stage_hook.lock().expect("capture stage") = Some(stage);
            }
            if point == TransactionHookPoint::AfterBackup {
                after_backup_calls_hook.fetch_add(1, AtomicOrdering::SeqCst);
            }
            Ok(())
        })
        .expect_err("post-backup verification failure must roll back");

        let stage = stage.lock().unwrap().clone().expect("captured stage");
        let backup = transaction_sibling(&stage, "backup");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let moved_lock = lock.with_extension("post-backup-original-lock");
        let mut expected_recovery = vec![stage.clone(), backup.clone(), moved_lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.stage(), Some(MaterializationStage::Backup));
        assert!(!error.committed());
        assert_eq!(error.recovery_paths(), expected_recovery);
        assert_eq!(after_backup_calls.load(AtomicOrdering::SeqCst), 0);
        assert!(!fixture.output().exists());
        assert_eq!(
            fs::read(backup.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
        assert_eq!(
            fs::read(stage.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::read_to_string(&moved_lock).unwrap(),
            format!("{}\n", std::process::id())
        );
        assert_eq!(fs::read(&lock).unwrap(), b"post-backup-replacement-lock\n");
        let mut expected_inventory = expected_recovery;
        expected_inventory.push(lock);
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn failure_before_publish_restores_backup_before_returning() {
        let fixture = Fixture::new();
        fixture.create_old();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::BeforePublish),
        )
        .expect_err("publish injection must fail");

        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        fixture.assert_old();
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn occupied_forward_rename_backup_destination_is_never_overwritten() {
        let fixture = Fixture::new();
        fixture.create_old();
        let occupied = std::sync::Arc::new(std::sync::Mutex::new(None));
        let occupied_hook = occupied.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeBackupRename {
                let backup =
                    transaction_sibling(paths.stage.as_ref().expect("stage path"), "backup");
                assert!(!backup.exists(), "backup destination was validated absent");
                fs::create_dir(&backup).expect("occupy backup destination");
                fs::set_permissions(&backup, fs::Permissions::from_mode(0o711))
                    .expect("set backup occupant mode");
                let inode = fs::metadata(&backup)
                    .expect("inspect backup occupant")
                    .ino();
                *occupied_hook.lock().expect("capture backup occupant") = Some((backup, inode));
            }
            Ok(())
        })
        .expect_err("occupied backup destination must abort without overwrite");

        let (backup, inode) = occupied.lock().unwrap().clone().expect("occupied backup");
        assert_eq!(error.stage(), Some(MaterializationStage::Backup));
        assert!(!error.committed());
        assert!(error.recovery_paths().is_empty());
        fixture.assert_old();
        assert_eq!(fs::metadata(&backup).unwrap().ino(), inode);
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o7777,
            0o711
        );
        let mut expected_inventory = vec![fixture.output(), backup];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn occupied_forward_rename_publish_destination_is_never_overwritten() {
        let fixture = Fixture::new();
        fixture.create_old();
        let stage = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stage_hook = stage.clone();
        let occupied_inode = std::sync::Arc::new(std::sync::Mutex::new(None));
        let occupied_inode_hook = occupied_inode.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforePublishRename {
                let stage = paths.stage.as_ref().expect("stage path").clone();
                assert!(stage.exists(), "stage source exists before publish rename");
                assert!(
                    !paths.output.exists(),
                    "output destination was validated absent"
                );
                fs::create_dir(&paths.output).expect("occupy publish destination");
                fs::set_permissions(&paths.output, fs::Permissions::from_mode(0o711))
                    .expect("set publish occupant mode");
                *occupied_inode_hook.lock().expect("capture output inode") =
                    Some(fs::metadata(&paths.output).unwrap().ino());
                *stage_hook.lock().expect("capture stage") = Some(stage);
            }
            Ok(())
        })
        .expect_err("occupied publish destination must abort without overwrite");

        let stage = stage.lock().unwrap().clone().expect("captured stage");
        let backup = transaction_sibling(&stage, "backup");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let inode = occupied_inode
            .lock()
            .unwrap()
            .expect("occupied output inode");
        let mut expected_recovery = vec![stage.clone(), backup.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(error.recovery_paths(), expected_recovery);
        assert_eq!(fs::metadata(fixture.output()).unwrap().ino(), inode);
        assert_eq!(
            fs::metadata(fixture.output()).unwrap().permissions().mode() & 0o7777,
            0o711
        );
        assert_eq!(
            fs::read(stage.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::read(backup.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
        let mut expected_inventory = expected_recovery;
        expected_inventory.push(fixture.output());
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn occupied_forward_rename_restore_destination_is_never_overwritten() {
        let fixture = Fixture::new();
        fixture.create_old();
        let stage = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stage_hook = stage.clone();
        let occupied_inode = std::sync::Arc::new(std::sync::Mutex::new(None));
        let occupied_inode_hook = occupied_inode.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforePublish {
                *stage_hook.lock().expect("capture stage") = paths.stage.clone();
                return Err("force restore rollback".to_owned());
            }
            if point == TransactionHookPoint::BeforeRestoreRename {
                assert!(
                    !paths.output.exists(),
                    "restore destination was validated absent"
                );
                fs::create_dir(&paths.output).expect("occupy restore destination");
                fs::set_permissions(&paths.output, fs::Permissions::from_mode(0o711))
                    .expect("set restore occupant mode");
                *occupied_inode_hook.lock().expect("capture output inode") =
                    Some(fs::metadata(&paths.output).unwrap().ino());
            }
            Ok(())
        })
        .expect_err("occupied restore destination must retain rollback state");

        let stage = stage.lock().unwrap().clone().expect("captured stage");
        let backup = transaction_sibling(&stage, "backup");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let inode = occupied_inode
            .lock()
            .unwrap()
            .expect("occupied output inode");
        let mut expected_recovery = vec![stage.clone(), backup.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert_eq!(error.recovery_paths(), expected_recovery);
        assert_eq!(fs::metadata(fixture.output()).unwrap().ino(), inode);
        assert_eq!(
            fs::metadata(fixture.output()).unwrap().permissions().mode() & 0o7777,
            0o711
        );
        assert_eq!(
            fs::read(stage.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::read(backup.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
        let mut expected_inventory = expected_recovery;
        expected_inventory.push(fixture.output());
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn occupied_forward_rename_quarantine_destination_is_never_overwritten() {
        let fixture = Fixture::new();
        fixture.create_old();
        let stage = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stage_hook = stage.clone();
        let occupied = std::sync::Arc::new(std::sync::Mutex::new(None));
        let occupied_hook = occupied.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterPublish {
                *stage_hook.lock().expect("capture stage") = paths.stage.clone();
                return Err("force published rollback".to_owned());
            }
            if point == TransactionHookPoint::BeforeQuarantineRename {
                let quarantine =
                    transaction_sibling(paths.stage.as_ref().expect("stage path"), "quarantine");
                assert!(
                    !quarantine.exists(),
                    "quarantine destination was validated absent"
                );
                fs::create_dir(&quarantine).expect("occupy quarantine destination");
                fs::set_permissions(&quarantine, fs::Permissions::from_mode(0o711))
                    .expect("set quarantine occupant mode");
                let inode = fs::metadata(&quarantine).unwrap().ino();
                *occupied_hook.lock().expect("capture quarantine occupant") =
                    Some((quarantine, inode));
            }
            Ok(())
        })
        .expect_err("occupied quarantine destination must retain published rollback state");

        let stage = stage.lock().unwrap().clone().expect("captured stage");
        let backup = transaction_sibling(&stage, "backup");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let (quarantine, inode) = occupied
            .lock()
            .unwrap()
            .clone()
            .expect("occupied quarantine");
        let mut expected_recovery = vec![fixture.output(), backup.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(
            error.stage(),
            Some(MaterializationStage::PublishedValidation)
        );
        assert_eq!(error.recovery_paths(), expected_recovery);
        assert_eq!(fs::metadata(&quarantine).unwrap().ino(), inode);
        assert_eq!(
            fs::metadata(&quarantine).unwrap().permissions().mode() & 0o7777,
            0o711
        );
        assert_eq!(
            fs::read(fixture.output().join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::read(backup.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
        let mut expected_inventory = expected_recovery;
        expected_inventory.push(quarantine);
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn publish_rename_success_enters_published_rollback_before_first_postcheck() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let fixture = Fixture::new();
        fixture.create_old();
        let stage = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stage_hook = stage.clone();
        let after_publish_calls = std::sync::Arc::new(AtomicUsize::new(0));
        let after_publish_calls_hook = after_publish_calls.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterPublishRenameBeforeVerify {
                let stage = paths.stage.as_ref().expect("stage path").clone();
                let backup = transaction_sibling(&stage, "backup");
                assert!(!stage.exists(), "stage name is absent after publish rename");
                assert_eq!(
                    fs::read(paths.output.join("layout/theme.liquid")).unwrap(),
                    b"new-theme\n"
                );
                assert_eq!(
                    fs::read(backup.join("layout/theme.liquid")).unwrap(),
                    b"last-good\n"
                );
                fs::rename(
                    &paths.lock,
                    paths.lock.with_extension("post-publish-original-lock"),
                )
                .expect("move lock after publish rename");
                fs::write(&paths.lock, b"post-publish-replacement-lock\n")
                    .expect("replace lock after publish rename");
                *stage_hook.lock().expect("capture stage") = Some(stage);
            }
            if point == TransactionHookPoint::AfterPublish {
                after_publish_calls_hook.fetch_add(1, AtomicOrdering::SeqCst);
            }
            Ok(())
        })
        .expect_err("post-publish verification failure must use published rollback");

        let stage = stage.lock().unwrap().clone().expect("captured stage");
        let backup = transaction_sibling(&stage, "backup");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let moved_lock = lock.with_extension("post-publish-original-lock");
        let mut expected_recovery = vec![fixture.output(), backup.clone(), moved_lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.committed());
        assert_eq!(error.recovery_paths(), expected_recovery);
        assert_eq!(after_publish_calls.load(AtomicOrdering::SeqCst), 0);
        assert_eq!(
            fs::read(fixture.output().join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::read(backup.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
        assert_eq!(
            fs::read_to_string(&moved_lock).unwrap(),
            format!("{}\n", std::process::id())
        );
        assert_eq!(fs::read(&lock).unwrap(), b"post-publish-replacement-lock\n");
        let mut expected_inventory = expected_recovery;
        expected_inventory.push(lock);
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn failure_after_publish_quarantines_new_output_and_restores_old() {
        for point in [
            TransactionHookPoint::AfterPublish,
            TransactionHookPoint::BeforePublishedValidation,
        ] {
            let fixture = Fixture::new();
            fixture.create_old();
            let error = materialize_with_hook(&fixture.plan, &fixture.output(), injected(point))
                .expect_err("published validation injection must fail");

            assert_eq!(
                error.stage(),
                Some(MaterializationStage::PublishedValidation)
            );
            fixture.assert_old();
            assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
        }
    }

    #[test]
    fn pre_publish_restore_failure_retains_exact_transaction_objects_without_cleanup() {
        let fixture = Fixture::new();
        fixture.create_old();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforePublish {
                *captured_hook.lock().expect("capture transaction paths") = paths.stage.clone();
            }
            if matches!(
                point,
                TransactionHookPoint::BeforePublish | TransactionHookPoint::BeforeRestore
            ) {
                Err(format!("injected {point:?}"))
            } else {
                Ok(())
            }
        })
        .expect_err("restore injection must fail");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(error.stage(), Some(MaterializationStage::Publish));
        assert!(!error.committed());
        let stage = captured
            .lock()
            .unwrap()
            .clone()
            .expect("captured stage path");
        let backup = transaction_sibling(&stage, "backup");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected = vec![stage.clone(), backup.clone(), lock.clone()];
        expected.sort();
        assert_eq!(error.recovery_paths(), expected);
        assert!(!fixture.output().exists());
        assert_eq!(
            fs::read(backup.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
        assert_eq!(
            fs::read(stage.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::metadata(&stage).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }

    #[test]
    fn post_publish_restore_failure_retains_exact_transaction_objects_without_cleanup() {
        let fixture = Fixture::new();
        fixture.create_old();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterPublish {
                *captured_hook.lock().expect("capture transaction paths") = paths.stage.clone();
                return Err("injected published failure".to_owned());
            }
            if point == TransactionHookPoint::BeforeRestore {
                return Err("injected restore failure".to_owned());
            }
            Ok(())
        })
        .expect_err("post-publish restore injection must fail");

        assert_eq!(
            error.stage(),
            Some(MaterializationStage::PublishedValidation)
        );
        assert!(!error.committed());
        let stage = captured
            .lock()
            .unwrap()
            .clone()
            .expect("captured stage path");
        let backup = transaction_sibling(&stage, "backup");
        let quarantine = transaction_sibling(&stage, "quarantine");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected = vec![backup.clone(), quarantine.clone(), lock.clone()];
        expected.sort();
        assert_eq!(error.recovery_paths(), expected);
        assert!(!fixture.output().exists());
        assert_eq!(
            fs::read(backup.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
        assert_eq!(
            fs::read(quarantine.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::metadata(&quarantine).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }

    #[test]
    fn backup_cleanup_failure_keeps_committed_outcome_and_recovery_path() {
        let fixture = Fixture::new();
        fixture.create_old();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::BeforeBackupCleanup),
        )
        .expect_err("cleanup injection must report committed warning");

        assert!(matches!(
            error,
            MaterializationError::PublishedCleanup { .. }
        ));
        assert!(error.committed());
        let outcome = error.committed_outcome().expect("committed outcome");
        assert!(outcome.committed());
        assert_eq!(outcome.root_sha256(), fixture.plan.root_sha256());
        assert_eq!(
            fs::read(fixture.output().join("layout/theme.liquid"))
                .expect("read committed artifact"),
            b"new-theme\n"
        );
        assert_eq!(error.recovery_paths().len(), 1);
        assert!(error.recovery_paths()[0].exists());
    }

    #[test]
    fn cleanup_sync_failure_before_backup_deletion_reports_only_existing_backup() {
        let fixture = Fixture::new();
        fixture.create_old();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::BeforeBackupCleanupMutationSync),
        )
        .expect_err("pre-deletion backup sync failure must report cleanup warning");

        assert!(error.committed());
        assert_eq!(
            error.to_string(),
            "materialize cleanup after commit: backup: injected BeforeBackupCleanupMutationSync"
        );
        assert_eq!(error.recovery_paths().len(), 1);
        assert!(error.recovery_paths()[0].exists());
        assert!(
            error.recovery_paths()[0]
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.contains(".backup-"))
        );
        assert_eq!(
            fs::read(fixture.output().join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
    }

    #[test]
    fn cleanup_sync_failure_after_backup_deletion_has_no_recovery_path() {
        let fixture = Fixture::new();
        fixture.create_old();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::AfterBackupCleanupDeletionSync),
        )
        .expect_err("post-deletion backup sync failure must report cleanup warning");

        assert!(error.committed());
        assert!(error.recovery_paths().is_empty());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
        assert_eq!(
            fs::read(fixture.output().join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
    }

    #[test]
    fn cleanup_sync_failure_before_lock_deletion_reports_only_existing_lock() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::BeforeLockCleanupMutationSync),
        )
        .expect_err("pre-deletion lock sync failure must report cleanup warning");

        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        assert!(error.committed());
        assert_eq!(error.recovery_paths(), std::slice::from_ref(&lock));
        assert!(lock.exists());
    }

    #[test]
    fn cleanup_sync_failure_after_lock_deletion_has_no_recovery_path() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::AfterLockCleanupDeletionSync),
        )
        .expect_err("post-deletion lock sync failure must report cleanup warning");

        assert!(error.committed());
        assert!(error.recovery_paths().is_empty());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn final_parent_sync_uncertainty_never_names_committed_output_as_recovery() {
        let fixture = Fixture::new();
        let error = materialize_with_hook(
            &fixture.plan,
            &fixture.output(),
            injected(TransactionHookPoint::FinalCleanupSync),
        )
        .expect_err("final parent sync uncertainty must report cleanup warning");

        assert!(error.committed());
        assert!(error.recovery_paths().is_empty());
        assert!(fixture.output().exists());
        assert!(transaction_paths(&fixture.root.join("dist")).is_empty());
    }

    #[test]
    fn replaced_stage_is_retained_instead_of_deleted_by_failure_cleanup() {
        let fixture = Fixture::new();
        let replacement_bytes = b"do-not-delete\n";
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeStageSeal {
                let stage = paths.stage.as_ref().expect("stage path");
                let moved = stage.with_extension("original-stage");
                *captured_hook.lock().expect("capture stage paths") =
                    Some((stage.clone(), moved.clone()));
                fs::rename(stage, &moved).expect("move original stage");
                fs::create_dir(stage).expect("create replacement stage");
                fs::write(stage.join("replacement"), replacement_bytes)
                    .expect("write replacement stage marker");
            }
            Ok(())
        })
        .expect_err("stage identity swap must fail");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        let (stage, moved) = captured
            .lock()
            .unwrap()
            .clone()
            .expect("captured stage paths");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected_recovery = vec![moved.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = vec![stage.clone(), moved.clone(), lock];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(
            fs::read(stage.join("replacement")).expect("read replacement marker"),
            replacement_bytes
        );
        assert!(moved.join("layout/theme.liquid").exists());
    }

    #[test]
    fn stage_replacement_between_cleanup_verification_and_mutation_survives() {
        let fixture = Fixture::new();
        let replacement = b"replacement-stage\n";
        let moved = std::sync::Arc::new(std::sync::Mutex::new(None));
        let moved_hook = moved.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeStageSeal {
                return Err("force stage cleanup".to_owned());
            }
            if point == TransactionHookPoint::AfterStageCleanupVerify {
                let stage = paths.stage.as_ref().expect("stage path");
                let original = stage.with_extension("verified-original-stage");
                *moved_hook.lock().expect("capture original stage") = Some(original.clone());
                fs::rename(stage, &original).expect("move verified stage");
                fs::create_dir(stage).expect("create replacement stage");
                fs::write(stage.join("replacement"), replacement).expect("write replacement stage");
            }
            Ok(())
        })
        .expect_err("cleanup identity replacement must be reported");

        assert!(!error.committed());
        let moved = moved.lock().unwrap().clone().expect("moved original stage");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected_recovery = vec![moved.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.recovery_paths(), expected_recovery);
        let replacement_stage = sibling_paths(&fixture.root.join("dist"))
            .iter()
            .find(|path| path.join("replacement").exists())
            .cloned()
            .expect("replacement stage inventory path");
        assert!(!error.recovery_paths().contains(&replacement_stage));
        let mut expected_inventory = vec![moved, lock, replacement_stage.clone()];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(
            fs::read(replacement_stage.join("replacement")).unwrap(),
            replacement
        );
    }

    #[test]
    fn backup_replacement_between_cleanup_verification_and_mutation_survives() {
        let fixture = Fixture::new();
        fixture.create_old();
        let replacement = b"replacement-backup\n";
        let moved = std::sync::Arc::new(std::sync::Mutex::new(None));
        let moved_hook = moved.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterBackupCleanupVerify {
                let backup =
                    transaction_sibling(paths.stage.as_ref().expect("stage path"), "backup");
                let original = backup.with_extension("verified-original-backup");
                *moved_hook.lock().expect("capture original backup") = Some(original.clone());
                fs::rename(&backup, &original).expect("move verified backup");
                fs::create_dir(&backup).expect("create replacement backup");
                fs::write(backup.join("replacement"), replacement)
                    .expect("write replacement backup");
            }
            Ok(())
        })
        .expect_err("cleanup identity replacement must be reported after commit");

        assert!(error.committed());
        let moved = moved
            .lock()
            .unwrap()
            .clone()
            .expect("moved original backup");
        assert_eq!(error.recovery_paths(), std::slice::from_ref(&moved));
        let replacement_backup = sibling_paths(&fixture.root.join("dist"))
            .iter()
            .find(|path| path.join("replacement").exists())
            .cloned()
            .expect("replacement backup inventory path");
        assert!(!error.recovery_paths().contains(&replacement_backup));
        let mut expected_inventory = vec![fixture.output(), moved, replacement_backup.clone()];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(
            fs::read(replacement_backup.join("replacement")).unwrap(),
            replacement
        );
    }

    #[test]
    fn lock_replacement_between_cleanup_verification_and_mutation_survives() {
        let fixture = Fixture::new();
        let replacement = b"replacement-lock-after-verify\n";
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterLockCleanupVerify {
                fs::rename(
                    &paths.lock,
                    paths.lock.with_extension("verified-original-lock"),
                )
                .expect("move verified lock");
                fs::write(&paths.lock, replacement).expect("write replacement lock");
            }
            Ok(())
        })
        .expect_err("cleanup identity replacement must be reported after commit");

        assert!(error.committed());
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let moved = lock.with_extension("verified-original-lock");
        assert_eq!(error.recovery_paths(), std::slice::from_ref(&moved));
        let replacement_lock = sibling_paths(&fixture.root.join("dist"))
            .into_iter()
            .find(|path| fs::read(path).is_ok_and(|bytes| bytes == replacement))
            .expect("replacement lock inventory path");
        assert!(!error.recovery_paths().contains(&replacement_lock));
        let mut expected_inventory = vec![fixture.output(), moved.clone(), replacement_lock];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(
            fs::read_to_string(moved).unwrap(),
            format!("{}\n", std::process::id())
        );
    }

    #[test]
    fn stage_replacement_after_tombstone_verification_survives() {
        let fixture = Fixture::new();
        let replacement = b"replacement-stage-tombstone\n";
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeStageSeal {
                return Err("force stage cleanup".to_owned());
            }
            if point == TransactionHookPoint::AfterStageCleanupTombstoneVerify {
                let tombstone = paths
                    .cleanup_tombstone
                    .as_ref()
                    .expect("cleanup tombstone path");
                let original_inode = fs::metadata(tombstone)
                    .expect("inspect verified stage tombstone")
                    .ino();
                let moved = tombstone.with_extension("opened-original");
                fs::rename(tombstone, &moved).expect("move verified stage tombstone");
                fs::create_dir(tombstone).expect("create replacement stage tombstone");
                fs::write(tombstone.join("replacement"), replacement)
                    .expect("write replacement stage tombstone");
                *captured_hook.lock().expect("capture stage paths") =
                    Some((tombstone.clone(), moved, original_inode));
            }
            Ok(())
        })
        .expect_err("stage tombstone replacement must be reported");

        let (tombstone, moved, original_inode) =
            captured.lock().unwrap().clone().expect("captured paths");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected_recovery = vec![moved.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = expected_recovery.clone();
        expected_inventory.push(tombstone.clone());
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(
            fs::read(tombstone.join("replacement")).unwrap(),
            replacement
        );
        assert_eq!(fs::metadata(&moved).unwrap().ino(), original_inode);
        assert_eq!(
            fs::read(moved.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::metadata(&moved).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::read_to_string(&lock).unwrap(),
            format!("{}\n", std::process::id())
        );
        assert_eq!(
            fs::metadata(lock).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }

    #[test]
    fn backup_replacement_after_tombstone_verification_survives() {
        let fixture = Fixture::new();
        fixture.create_old();
        let replacement = b"replacement-backup-tombstone\n";
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterBackupCleanupTombstoneVerify {
                let tombstone = paths
                    .cleanup_tombstone
                    .as_ref()
                    .expect("cleanup tombstone path");
                let original_inode = fs::metadata(tombstone)
                    .expect("inspect verified backup tombstone")
                    .ino();
                let moved = tombstone.with_extension("opened-original");
                fs::rename(tombstone, &moved).expect("move verified backup tombstone");
                fs::create_dir(tombstone).expect("create replacement backup tombstone");
                fs::write(tombstone.join("replacement"), replacement)
                    .expect("write replacement backup tombstone");
                *captured_hook.lock().expect("capture backup paths") =
                    Some((tombstone.clone(), moved, original_inode));
            }
            Ok(())
        })
        .expect_err("backup tombstone replacement must be reported");

        assert!(error.committed());
        let (tombstone, moved, original_inode) =
            captured.lock().unwrap().clone().expect("captured paths");
        let expected_recovery = vec![moved.clone()];
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = expected_recovery.clone();
        expected_inventory.push(fixture.output());
        expected_inventory.push(tombstone.clone());
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(
            fs::read(tombstone.join("replacement")).unwrap(),
            replacement
        );
        assert_eq!(fs::metadata(&moved).unwrap().ino(), original_inode);
        assert_eq!(
            fs::read(moved.join("layout/theme.liquid")).unwrap(),
            b"last-good\n"
        );
    }

    #[test]
    fn lock_replacement_after_tombstone_verification_survives() {
        let fixture = Fixture::new();
        let replacement = b"replacement-lock-tombstone\n";
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::AfterLockCleanupTombstoneVerify {
                let tombstone = paths
                    .cleanup_tombstone
                    .as_ref()
                    .expect("cleanup tombstone path");
                let original_inode = fs::metadata(tombstone)
                    .expect("inspect verified lock tombstone")
                    .ino();
                let moved = tombstone.with_extension("opened-original");
                fs::rename(tombstone, &moved).expect("move verified lock tombstone");
                fs::write(tombstone, replacement).expect("write replacement lock tombstone");
                *captured_hook.lock().expect("capture lock paths") =
                    Some((tombstone.clone(), moved, original_inode));
            }
            Ok(())
        })
        .expect_err("lock tombstone replacement must be reported");

        assert!(error.committed());
        let (tombstone, moved, original_inode) =
            captured.lock().unwrap().clone().expect("captured paths");
        let expected_recovery = vec![moved.clone()];
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = expected_recovery.clone();
        expected_inventory.push(fixture.output());
        expected_inventory.push(tombstone.clone());
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(fs::read(tombstone).unwrap(), replacement);
        assert_eq!(fs::metadata(&moved).unwrap().ino(), original_inode);
        assert_eq!(
            fs::read_to_string(&moved).unwrap(),
            format!("{}\n", std::process::id())
        );
        assert_eq!(
            fs::metadata(moved).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }

    #[test]
    fn occupied_lock_cleanup_tombstone_is_never_overwritten() {
        let fixture = Fixture::new();
        let occupied = std::sync::Arc::new(std::sync::Mutex::new(None));
        let occupied_hook = occupied.clone();
        let outcome =
            materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
                if point == TransactionHookPoint::BeforeLockCleanupTombstoneRename {
                    let mut captured = occupied_hook.lock().expect("capture occupied tombstone");
                    if captured.is_none() {
                        let tombstone = paths
                            .cleanup_tombstone
                            .as_ref()
                            .expect("cleanup tombstone path")
                            .clone();
                        fs::write(&tombstone, b"unrelated-occupant\n")
                            .expect("occupy cleanup tombstone");
                        *captured = Some(tombstone);
                    }
                }
                Ok(())
            })
            .expect("an occupied candidate must be skipped atomically");

        assert!(outcome.committed());
        let occupied = occupied.lock().unwrap().clone().expect("occupied path");
        assert_eq!(fs::read(&occupied).unwrap(), b"unrelated-occupant\n");
        let mut expected_inventory = vec![fixture.output(), occupied];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn pre_publish_stage_cleanup_failure_stops_before_lock_cleanup() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let fixture = Fixture::new();
        let stage = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stage_hook = stage.clone();
        let lock_cleanup_calls = std::sync::Arc::new(AtomicUsize::new(0));
        let lock_cleanup_calls_hook = lock_cleanup_calls.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if let Some(path) = paths.stage.as_ref() {
                *stage_hook.lock().expect("capture stage") = Some(path.clone());
            }
            if point == TransactionHookPoint::BeforeStageSeal {
                return Err("force pre-publish rollback".to_owned());
            }
            if point == TransactionHookPoint::AfterStageCleanupVerify {
                return Err("retain verified stage".to_owned());
            }
            if point == TransactionHookPoint::BeforeLockCleanup {
                lock_cleanup_calls_hook.fetch_add(1, AtomicOrdering::SeqCst);
            }
            Ok(())
        })
        .expect_err("stage cleanup failure must retain the recovery transaction");

        let stage = stage.lock().unwrap().clone().expect("captured stage");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected = vec![stage.clone(), lock.clone()];
        expected.sort();
        assert_eq!(error.recovery_paths(), expected);
        assert_eq!(sibling_paths(&fixture.root.join("dist")), expected);
        assert_eq!(lock_cleanup_calls.load(AtomicOrdering::SeqCst), 0);
        assert_eq!(
            fs::read(stage.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::metadata(stage).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::read_to_string(&lock).unwrap(),
            format!("{}\n", std::process::id())
        );
        assert_eq!(
            fs::metadata(lock).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }

    #[test]
    fn post_publish_quarantine_cleanup_failure_stops_before_lock_cleanup() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let fixture = Fixture::new();
        fixture.create_old();
        let stage = std::sync::Arc::new(std::sync::Mutex::new(None));
        let stage_hook = stage.clone();
        let lock_cleanup_calls = std::sync::Arc::new(AtomicUsize::new(0));
        let lock_cleanup_calls_hook = lock_cleanup_calls.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if let Some(path) = paths.stage.as_ref() {
                *stage_hook.lock().expect("capture stage") = Some(path.clone());
            }
            if point == TransactionHookPoint::AfterPublish {
                return Err("force post-publish rollback".to_owned());
            }
            if point == TransactionHookPoint::AfterStageCleanupVerify {
                return Err("retain verified quarantine".to_owned());
            }
            if point == TransactionHookPoint::BeforeLockCleanup {
                lock_cleanup_calls_hook.fetch_add(1, AtomicOrdering::SeqCst);
            }
            Ok(())
        })
        .expect_err("quarantine cleanup failure must retain the recovery transaction");

        let stage = stage.lock().unwrap().clone().expect("captured stage");
        let quarantine = transaction_sibling(&stage, "quarantine");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected_recovery = vec![quarantine.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = expected_recovery.clone();
        expected_inventory.push(fixture.output());
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
        assert_eq!(lock_cleanup_calls.load(AtomicOrdering::SeqCst), 0);
        fixture.assert_old();
        assert_eq!(
            fs::read(quarantine.join("layout/theme.liquid")).unwrap(),
            b"new-theme\n"
        );
        assert_eq!(
            fs::metadata(quarantine).unwrap().permissions().mode() & 0o7777,
            0o700
        );
        assert_eq!(
            fs::read_to_string(&lock).unwrap(),
            format!("{}\n", std::process::id())
        );
        assert_eq!(
            fs::metadata(lock).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }

    #[test]
    fn replaced_lock_after_commit_is_retained_and_reported_as_cleanup_failure() {
        let fixture = Fixture::new();
        let replacement_bytes = b"replacement-lock\n";
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeLockCleanup {
                let moved = paths.lock.with_extension("original-lock");
                fs::rename(&paths.lock, moved).expect("move original lock");
                fs::write(&paths.lock, replacement_bytes).expect("write replacement lock");
            }
            Ok(())
        })
        .expect_err("replaced lock must yield committed cleanup failure");

        assert!(error.committed());
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let moved = lock.with_extension("original-lock");
        assert_eq!(error.recovery_paths(), std::slice::from_ref(&moved));
        assert_eq!(
            error.to_string(),
            "materialize cleanup after commit: lock: filesystem identity or mode changed; observed 1 unproven conflicting path(s) outside recovery targets"
        );
        assert_eq!(
            fs::read(&lock).expect("read replacement lock"),
            replacement_bytes
        );
        let mut expected_inventory = vec![fixture.output(), lock, moved];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }

    #[test]
    fn output_ancestor_replacement_is_rejected_before_external_write() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.root.join("dist")).expect("create validated ancestor");
        let outside = tempfile::tempdir().expect("create outside directory");
        let moved = outside.path().join("moved-dist");
        let moved_for_hook = moved.clone();
        let root = fixture.root.clone();
        let outside_path = outside.path().to_path_buf();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, _| {
            if point == TransactionHookPoint::BeforeParentCreate {
                fs::rename(root.join("dist"), &moved_for_hook).expect("move output ancestor");
                symlink(&outside_path, root.join("dist")).expect("replace ancestor with symlink");
            }
            Ok(())
        })
        .expect_err("ancestor identity swap must fail");

        assert_eq!(error.stage(), Some(MaterializationStage::Validate));
        assert!(!outside.path().join("alpha-store").exists());
        assert!(!moved.join("alpha-store").exists());
    }

    #[test]
    fn published_output_identity_swap_fails_closed_with_recovery_paths() {
        let fixture = Fixture::new();
        fixture.create_old();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured_hook = captured.clone();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforePublishedValidation {
                let moved = paths.output.with_extension("published-original");
                let backup =
                    transaction_sibling(paths.stage.as_ref().expect("stage path"), "backup");
                *captured_hook.lock().expect("capture published paths") =
                    Some((moved.clone(), backup));
                fs::rename(&paths.output, &moved).expect("move published output");
                fs::create_dir(&paths.output).expect("create replacement output");
                fs::write(paths.output.join("replacement"), b"replacement\n")
                    .expect("write replacement output marker");
            }
            Ok(())
        })
        .expect_err("published output swap must fail closed");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        assert_eq!(
            error.stage(),
            Some(MaterializationStage::PublishedValidation)
        );
        assert!(!error.committed());
        assert_eq!(
            fs::read(fixture.output().join("replacement")).expect("read replacement output"),
            b"replacement\n"
        );
        let (moved, backup) = captured
            .lock()
            .unwrap()
            .clone()
            .expect("captured published paths");
        let lock = fixture.root.join("dist/.alpha-store.materialize.lock");
        let mut expected_recovery = vec![moved.clone(), backup.clone(), lock.clone()];
        expected_recovery.sort();
        assert_eq!(error.recovery_paths(), expected_recovery);
        let mut expected_inventory = vec![fixture.output(), moved, backup, lock];
        expected_inventory.sort();
        assert_eq!(
            sibling_paths(&fixture.root.join("dist")),
            expected_inventory
        );
    }
}
