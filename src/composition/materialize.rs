//! 不可变 composition plan 的 replacement materialization 边界。

use super::plan::CompositionPlan;
#[cfg(unix)]
use super::tree::{TreeKind, freeze_opened_tree};
#[cfg(unix)]
use cap_std::ambient_authority;
#[cfg(unix)]
use cap_std::fs::{
    Dir, Metadata, MetadataExt, OpenOptions, OpenOptionsExt, Permissions, PermissionsExt,
};
#[cfg(unix)]
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::collections::BTreeSet;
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
}

impl MaterializationOutcome {
    fn new_committed(
        plan: &CompositionPlan,
        requested_output: PathBuf,
        resolved_output: PathBuf,
    ) -> Self {
        Self {
            requested_output,
            resolved_output,
            store: plan.store().to_owned(),
            hash_algorithm: plan.root_hash_algorithm().to_owned(),
            root_sha256: plan.root_sha256().to_owned(),
            deliverable: true,
            committed: true,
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
        Self::Failed {
            stage,
            context: format!("{}: {}", target.display(), context.into()),
            guidance: guidance(stage).to_owned(),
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
            "equivalent filesystem identity is unsupported on this platform",
        ));
    }

    #[cfg(unix)]
    materialize_unix(plan, requested_output.as_ref())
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
    AfterLockCreate,
    BeforeStageFileWrite,
    BeforeStageSeal,
    BeforeBackup,
    AfterBackup,
    BeforePublish,
    AfterPublish,
    BeforePublishedValidation,
    BeforeRestore,
    BeforeStageCleanup,
    BeforeBackupCleanup,
    BeforeLockCleanup,
}

#[cfg(unix)]
struct HookPaths {
    #[cfg(test)]
    output: PathBuf,
    #[cfg(test)]
    lock: PathBuf,
    #[cfg(test)]
    stage: Option<PathBuf>,
}

#[cfg(unix)]
impl HookPaths {
    fn new(target: &OutputTarget, stage: Option<&StageObject>) -> Self {
        #[cfg(test)]
        {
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
            }
        }
        #[cfg(not(test))]
        {
            let _ = (target, stage);
            Self {}
        }
    }
}

#[cfg(all(test, unix))]
type TransactionTestHook = Box<dyn FnMut(TransactionHookPoint, &HookPaths) -> Result<(), String>>;

#[cfg(all(test, unix))]
thread_local! {
    static TRANSACTION_TEST_HOOK: std::cell::RefCell<Option<TransactionTestHook>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(all(test, unix))]
struct TransactionHookGuard;

#[cfg(all(test, unix))]
impl Drop for TransactionHookGuard {
    fn drop(&mut self) {
        TRANSACTION_TEST_HOOK.with(|slot| {
            let _ = slot.borrow_mut().take();
        });
    }
}

#[cfg(all(test, unix))]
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

#[cfg(all(test, unix))]
fn call_transaction_hook(point: TransactionHookPoint, paths: &HookPaths) -> Result<(), String> {
    TRANSACTION_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_deref_mut() {
            hook(point, paths)
        } else {
            Ok(())
        }
    })
}

#[cfg(all(not(test), unix))]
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
enum IdentityKind {
    Directory,
    File,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    mode: u32,
    kind: IdentityKind,
}

#[cfg(unix)]
impl Identity {
    fn capture(metadata: &Metadata, expected: IdentityKind) -> Result<Self, String> {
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

    fn verify(self, metadata: &Metadata, expected: IdentityKind) -> Result<(), String> {
        let current = Self::capture(metadata, expected)?;
        if current != self {
            return Err("filesystem identity or mode changed".to_owned());
        }
        Ok(())
    }

    fn verify_object(self, metadata: &Metadata, expected: IdentityKind) -> Result<(), String> {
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
    _file: cap_std::fs::File,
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
            .verify(&handle_metadata, IdentityKind::Directory)
    }
}

#[cfg(unix)]
struct OldArtifact {
    identity: Identity,
    directory: Dir,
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

    let lock = acquire_lock(&parent, plan.store()).map_err(|context| {
        MaterializationError::failed(MaterializationStage::Lock, &target.resolved, context)
    })?;
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::AfterLockCreate,
        &HookPaths::new(&target, None),
    ) {
        if let Err(cleanup) = remove_verified_lock(&parent, &lock) {
            return Err(MaterializationError::RollbackFailed {
                stage: MaterializationStage::Lock,
                context: format!(
                    "{}: {context}; rollback: remove lock: {cleanup}",
                    target.resolved.display()
                ),
                guidance:
                    "preserve and inspect the listed recovery paths; do not retry or overwrite them"
                        .to_owned(),
                recovery_paths: vec![parent.absolute(&lock.name)],
            });
        }
        return Err(MaterializationError::failed(
            MaterializationStage::Lock,
            &target.resolved,
            context,
        ));
    }
    let stage = match allocate_stage(&parent, plan.store()) {
        Ok(stage) => stage,
        Err(context) => {
            return finish_before_publish_failure(
                MaterializationStage::StageWrite,
                context,
                &target,
                &parent,
                &lock,
                None,
                None,
            );
        }
    };

    if let Err(context) = write_frozen_plan(&target, &parent, &stage, plan) {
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
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::BeforeStageSeal,
        &HookPaths::new(&target, Some(&stage)),
    )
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

    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::BeforeBackup,
        &HookPaths::new(&target, Some(&stage)),
    ) {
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
    let old = match backup_existing_output(&parent, &target.output_name, &stage.backup_name) {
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

    if let Err(context) = old
        .as_ref()
        .map_or(Ok(()), |old| verify_backup(&parent, &stage, old))
        .and_then(|()| {
            call_transaction_hook(
                TransactionHookPoint::AfterBackup,
                &HookPaths::new(&target, Some(&stage)),
            )
        })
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

    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::BeforePublish,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| publish_stage(&parent, &stage, &target.output_name))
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

    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::AfterPublish,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| {
        call_transaction_hook(
            TransactionHookPoint::BeforePublishedValidation,
            &HookPaths::new(&target, Some(&stage)),
        )
    })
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
    if let Err(context) = parent.verify().and_then(|()| parent.sync()) {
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
    if let Some(old) = old.as_ref()
        && let Err(context) = call_transaction_hook(
            TransactionHookPoint::BeforeBackupCleanup,
            &HookPaths::new(&target, Some(&stage)),
        )
        .and_then(|()| {
            remove_verified_directory(
                &parent,
                &stage.backup_name,
                old.identity,
                Some(&old.directory),
            )
        })
    {
        cleanup_errors.push(format!("backup: {context}"));
        recovery_paths.push(parent.absolute(&stage.backup_name));
    }
    if let Err(context) = call_transaction_hook(
        TransactionHookPoint::BeforeLockCleanup,
        &HookPaths::new(&target, Some(&stage)),
    )
    .and_then(|()| remove_verified_lock(&parent, &lock))
    {
        cleanup_errors.push(format!("lock: {context}"));
        recovery_paths.push(parent.absolute(&lock.name));
    }
    if let Err(context) = parent.sync() {
        cleanup_errors.push(context);
        recovery_paths.push(parent.absolute(&target.output_name));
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
        if created && metadata.mode() & 0o777 != 0o755 {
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
fn acquire_lock(parent: &ParentContext, store: &str) -> Result<LockObject, String> {
    parent.verify()?;
    let name = OsString::from(format!(".{store}.materialize.lock"));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true).mode(0o600);
    let mut file = parent
        .directory
        .open_with(&name, &options)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                "exclusive materialization lock already exists".to_owned()
            } else {
                format!("create exclusive materialization lock: {error}")
            }
        })?;
    let setup = (|| {
        file.set_permissions(Permissions::from_mode(0o600))
            .map_err(|error| format!("set materialization lock mode: {error}"))?;
        writeln!(file, "{}", std::process::id())
            .map_err(|error| format!("write materialization lock owner: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("sync materialization lock: {error}"))?;
        let opened = file
            .metadata()
            .map_err(|error| format!("inspect materialization lock handle: {error}"))?;
        let identity = Identity::capture(&opened, IdentityKind::File)?;
        if opened.mode() & 0o777 != 0o600 {
            return Err("materialization lock mode is not 0600".to_owned());
        }
        let path_metadata = parent
            .directory
            .symlink_metadata(&name)
            .map_err(|error| format!("inspect materialization lock path: {error}"))?;
        identity.verify(&path_metadata, IdentityKind::File)?;
        parent.sync()?;
        parent.verify()?;
        Ok(identity)
    })();
    let identity = match setup {
        Ok(identity) => identity,
        Err(context) => {
            return match cleanup_created_lock(parent, &name, &file) {
                Ok(()) => Err(context),
                Err(cleanup) => Err(format!("{context}; cleanup created lock: {cleanup}")),
            };
        }
    };
    Ok(LockObject {
        name,
        identity,
        _file: file,
    })
}

#[cfg(unix)]
fn allocate_stage(parent: &ParentContext, store: &str) -> Result<StageObject, String> {
    for attempt in 0..32_u64 {
        parent.verify()?;
        let suffix = transaction_suffix(attempt);
        let name = OsString::from(format!(".{store}.stage-{suffix}"));
        let backup_name = OsString::from(format!(".{store}.backup-{suffix}"));
        let quarantine_name = OsString::from(format!(".{store}.quarantine-{suffix}"));
        if object_exists(&parent.directory, &backup_name)?
            || object_exists(&parent.directory, &quarantine_name)?
        {
            continue;
        }
        match parent.directory.create_dir(&name) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("create sibling stage: {error}")),
        }
        let created_metadata = parent
            .directory
            .symlink_metadata(&name)
            .map_err(|error| format!("inspect created sibling stage: {error}"))?;
        let created_identity = Identity::capture(&created_metadata, IdentityKind::Directory)?;
        let setup = (|| {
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
            if path_metadata.mode() & 0o777 != 0o700 {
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
            Err(context) => match cleanup_created_directory(parent, &name, created_identity) {
                Ok(()) => Err(context),
                Err(cleanup) => Err(format!("{context}; cleanup created stage: {cleanup}")),
            },
        };
    }
    Err("could not allocate an unoccupied sibling stage and recovery path".to_owned())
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
    stage: &StageObject,
    plan: &CompositionPlan,
) -> Result<(), String> {
    stage.verify_at(parent, &stage.name)?;
    for file in plan.files() {
        call_transaction_hook(
            TransactionHookPoint::BeforeStageFileWrite,
            &HookPaths::new(target, Some(stage)),
        )?;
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
        let directory = ensure_stage_directory(&stage.directory, parent_path)?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .create_new(true)
            .mode(filesystem_mode);
        let mut output = directory
            .open_with(file_name, &options)
            .map_err(|error| format!("{}: exclusive create: {error}", file.path))?;
        output
            .set_permissions(Permissions::from_mode(filesystem_mode))
            .map_err(|error| format!("{}: set mode: {error}", file.path))?;
        output
            .write_all(&file.bytes)
            .map_err(|error| format!("{}: write frozen bytes: {error}", file.path))?;
        output
            .sync_all()
            .map_err(|error| format!("{}: sync file: {error}", file.path))?;
        let opened = output
            .metadata()
            .map_err(|error| format!("{}: inspect file handle: {error}", file.path))?;
        let identity = Identity::capture(&opened, IdentityKind::File)?;
        if opened.mode() & 0o777 != filesystem_mode {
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
    stage.verify_at(parent, &stage.name)
}

#[cfg(unix)]
fn ensure_stage_directory(stage: &Dir, relative: &Path) -> Result<Dir, String> {
    let mut directory = stage
        .try_clone()
        .map_err(|error| format!("clone stage capability: {error}"))?;
    let mut traversed = PathBuf::new();
    for component in relative.components() {
        let name = component.as_os_str();
        traversed.push(name);
        let metadata = match directory.symlink_metadata(name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                directory.create_dir(name).map_err(|error| {
                    format!("create stage directory {}: {error}", traversed.display())
                })?;
                directory
                    .set_permissions(name, Permissions::from_mode(0o755))
                    .map_err(|error| {
                        format!("set stage directory mode {}: {error}", traversed.display())
                    })?;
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
        if metadata.mode() & 0o777 != 0o755 {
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
    if scanned.files != plan.files() {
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
    if scanned.root_sha256.as_deref() != Some(plan.root_sha256()) {
        return Err(format!(
            "rescanned root hash does not match frozen plan {}",
            plan.root_sha256()
        ));
    }
    verify_exact_artifact_modes(&stage.directory, plan, &scanned.directories)?;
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
    plan: &CompositionPlan,
    directories: &[String],
) -> Result<(), String> {
    for directory in directories {
        let metadata = stage
            .symlink_metadata(directory)
            .map_err(|error| format!("{directory}: inspect artifact directory mode: {error}"))?;
        Identity::capture(&metadata, IdentityKind::Directory)?;
        if metadata.mode() & 0o777 != 0o755 {
            return Err(format!("{directory}: artifact directory mode is not 0755"));
        }
    }
    for file in plan.files() {
        let metadata = stage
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
        if metadata.mode() & 0o777 != expected {
            return Err(format!("{}: filesystem mode differs from plan", file.path));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn backup_existing_output(
    parent: &ParentContext,
    output_name: &OsStr,
    backup_name: &OsStr,
) -> Result<Option<OldArtifact>, String> {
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
    parent
        .directory
        .rename(output_name, &parent.directory, backup_name)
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
fn publish_stage(
    parent: &ParentContext,
    stage: &StageObject,
    output_name: &OsStr,
) -> Result<(), String> {
    stage.verify_at(parent, &stage.name)?;
    if object_exists(&parent.directory, output_name)? {
        return Err("output path became occupied before publish".to_owned());
    }
    parent
        .directory
        .rename(&stage.name, &parent.directory, output_name)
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
    let mut rollback_errors = Vec::new();
    let mut recovery_paths = Vec::new();
    if let Some(old) = old
        && let Err(error) = restore_backup(
            parent,
            &target.output_name,
            target,
            stage.expect("backup requires allocated stage"),
            old,
        )
    {
        rollback_errors.push(format!("restore prior output: {error}"));
        recovery_paths.push(parent.absolute(&stage.expect("stage exists").backup_name));
        recovery_paths.push(target.resolved.clone());
    }
    if let Some(stage) = stage
        && let Err(error) = call_transaction_hook(
            TransactionHookPoint::BeforeStageCleanup,
            &HookPaths::new(target, Some(stage)),
        )
        .and_then(|()| {
            remove_verified_directory(parent, &stage.name, stage.identity, Some(&stage.directory))
        })
    {
        rollback_errors.push(format!("remove stage: {error}"));
        recovery_paths.push(parent.absolute(&stage.name));
    }
    if let Err(error) = call_transaction_hook(
        TransactionHookPoint::BeforeLockCleanup,
        &HookPaths::new(target, stage),
    )
    .and_then(|()| remove_verified_lock(parent, lock))
    {
        rollback_errors.push(format!("remove lock: {error}"));
        recovery_paths.push(parent.absolute(&lock.name));
    }
    if rollback_errors.is_empty() {
        return Err(MaterializationError::failed(
            stage_name,
            &target.resolved,
            context,
        ));
    }

    sort_paths(&mut recovery_paths);
    Err(MaterializationError::RollbackFailed {
        stage: stage_name,
        context: format!(
            "{}: {}; rollback: {}",
            target.resolved.display(),
            context,
            rollback_errors.join("; ")
        ),
        guidance: "preserve and inspect the listed recovery paths; do not retry or overwrite them"
            .to_owned(),
        recovery_paths,
    })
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
    let mut rollback_errors = Vec::new();
    let mut recovery_paths = Vec::new();
    let mut quarantined = false;
    if let Err(error) = quarantine_published(parent, &target.output_name, stage) {
        rollback_errors.push(format!("quarantine new output: {error}"));
        recovery_paths.push(target.resolved.clone());
        if object_exists(&parent.directory, &stage.quarantine_name).unwrap_or(true) {
            recovery_paths.push(parent.absolute(&stage.quarantine_name));
        }
        if old.is_some() {
            recovery_paths.push(parent.absolute(&stage.backup_name));
        }
    } else {
        quarantined = true;
    }
    if quarantined {
        if let Some(old) = old
            && let Err(error) = restore_backup(parent, &target.output_name, target, stage, old)
        {
            rollback_errors.push(format!("restore prior output: {error}"));
            recovery_paths.push(parent.absolute(&stage.backup_name));
            recovery_paths.push(target.resolved.clone());
        }
        if let Err(error) = call_transaction_hook(
            TransactionHookPoint::BeforeStageCleanup,
            &HookPaths::new(target, Some(stage)),
        )
        .and_then(|()| {
            remove_verified_directory(
                parent,
                &stage.quarantine_name,
                stage.identity,
                Some(&stage.directory),
            )
        }) {
            rollback_errors.push(format!("remove quarantined output: {error}"));
            recovery_paths.push(parent.absolute(&stage.quarantine_name));
        }
    }
    if let Err(error) = call_transaction_hook(
        TransactionHookPoint::BeforeLockCleanup,
        &HookPaths::new(target, Some(stage)),
    )
    .and_then(|()| remove_verified_lock(parent, lock))
    {
        rollback_errors.push(format!("remove lock: {error}"));
        recovery_paths.push(parent.absolute(&lock.name));
    }
    if rollback_errors.is_empty() {
        return Err(MaterializationError::failed(
            stage_name,
            &target.resolved,
            context,
        ));
    }

    sort_paths(&mut recovery_paths);
    Err(MaterializationError::RollbackFailed {
        stage: stage_name,
        context: format!(
            "{}: {}; rollback: {}",
            target.resolved.display(),
            context,
            rollback_errors.join("; ")
        ),
        guidance: "preserve and inspect the listed recovery paths; do not retry or overwrite them"
            .to_owned(),
        recovery_paths,
    })
}

#[cfg(unix)]
fn restore_backup(
    parent: &ParentContext,
    output_name: &OsStr,
    target: &OutputTarget,
    stage: &StageObject,
    old: &OldArtifact,
) -> Result<(), String> {
    call_transaction_hook(
        TransactionHookPoint::BeforeRestore,
        &HookPaths::new(target, Some(stage)),
    )?;
    parent.verify()?;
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
    parent
        .directory
        .rename(&stage.backup_name, &parent.directory, output_name)
        .map_err(|error| format!("rename backup to output: {error}"))?;
    let restored = parent
        .directory
        .symlink_metadata(output_name)
        .map_err(|error| format!("inspect restored output: {error}"))?;
    old.identity.verify(&restored, IdentityKind::Directory)?;
    parent.sync()?;
    parent.verify()
}

#[cfg(unix)]
fn quarantine_published(
    parent: &ParentContext,
    output_name: &OsStr,
    stage: &StageObject,
) -> Result<(), String> {
    stage.verify_at(parent, output_name)?;
    if object_exists(&parent.directory, &stage.quarantine_name)? {
        return Err("reserved quarantine recovery path is occupied".to_owned());
    }
    parent
        .directory
        .rename(output_name, &parent.directory, &stage.quarantine_name)
        .map_err(|error| format!("rename new output to quarantine: {error}"))?;
    stage.verify_at(parent, &stage.quarantine_name)?;
    parent.sync()?;
    parent.verify()
}

#[cfg(unix)]
fn remove_verified_directory(
    parent: &ParentContext,
    name: &OsStr,
    identity: Identity,
    opened: Option<&Dir>,
) -> Result<(), String> {
    parent.verify()?;
    let metadata = parent
        .directory
        .symlink_metadata(name)
        .map_err(|error| format!("inspect directory before cleanup: {error}"))?;
    identity.verify(&metadata, IdentityKind::Directory)?;
    if let Some(opened) = opened {
        let handle = opened
            .dir_metadata()
            .map_err(|error| format!("inspect directory handle before cleanup: {error}"))?;
        identity.verify(&handle, IdentityKind::Directory)?;
    }
    parent
        .directory
        .remove_dir_all(name)
        .map_err(|error| format!("remove verified directory: {error}"))?;
    if object_exists(&parent.directory, name)? {
        return Err("verified directory still exists after cleanup".to_owned());
    }
    parent.sync()?;
    parent.verify()
}

#[cfg(unix)]
fn remove_verified_lock(parent: &ParentContext, lock: &LockObject) -> Result<(), String> {
    parent.verify()?;
    let metadata = parent
        .directory
        .symlink_metadata(&lock.name)
        .map_err(|error| format!("inspect lock before cleanup: {error}"))?;
    lock.identity.verify(&metadata, IdentityKind::File)?;
    parent
        .directory
        .remove_file(&lock.name)
        .map_err(|error| format!("remove verified lock: {error}"))?;
    if object_exists(&parent.directory, &lock.name)? {
        return Err("verified lock still exists after cleanup".to_owned());
    }
    parent.sync()?;
    parent.verify()
}

#[cfg(unix)]
fn cleanup_created_lock(
    parent: &ParentContext,
    name: &OsStr,
    file: &cap_std::fs::File,
) -> Result<(), String> {
    let opened = file
        .metadata()
        .map_err(|error| format!("inspect created lock handle: {error}"))?;
    let identity = Identity::capture(&opened, IdentityKind::File)?;
    let current = parent
        .directory
        .symlink_metadata(name)
        .map_err(|error| format!("inspect created lock path: {error}"))?;
    identity.verify_object(&current, IdentityKind::File)?;
    parent
        .directory
        .remove_file(name)
        .map_err(|error| format!("remove created lock: {error}"))?;
    parent.sync()?;
    parent.verify()
}

#[cfg(unix)]
fn cleanup_created_directory(
    parent: &ParentContext,
    name: &OsStr,
    identity: Identity,
) -> Result<(), String> {
    let current = parent
        .directory
        .symlink_metadata(name)
        .map_err(|error| format!("inspect created directory path: {error}"))?;
    identity.verify_object(&current, IdentityKind::Directory)?;
    parent
        .directory
        .remove_dir_all(name)
        .map_err(|error| format!("remove created directory: {error}"))?;
    parent.sync()?;
    parent.verify()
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::composition::plan::inspect_composition;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::process::Command;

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
    fn restore_failure_returns_typed_recovery_paths_without_retrying() {
        let fixture = Fixture::new();
        fixture.create_old();
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), |point, _| {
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
        assert!(!error.recovery_paths().is_empty());
        assert!(
            error
                .recovery_paths()
                .windows(2)
                .all(|pair| pair[0] < pair[1])
        );
        assert!(!fixture.output().exists());
        assert!(error.recovery_paths().iter().any(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.contains(".backup-"))
        }));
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
    fn replaced_stage_is_retained_instead_of_deleted_by_failure_cleanup() {
        let fixture = Fixture::new();
        let replacement_bytes = b"do-not-delete\n";
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforeStageSeal {
                let stage = paths.stage.as_ref().expect("stage path");
                let moved = stage.with_extension("original-stage");
                fs::rename(stage, moved).expect("move original stage");
                fs::create_dir(stage).expect("create replacement stage");
                fs::write(stage.join("replacement"), replacement_bytes)
                    .expect("write replacement stage marker");
            }
            Ok(())
        })
        .expect_err("stage identity swap must fail");

        assert!(matches!(error, MaterializationError::RollbackFailed { .. }));
        let stage_path = error
            .recovery_paths()
            .iter()
            .find(|path| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| name.contains(".stage-"))
            })
            .expect("replacement stage recovery path");
        assert_eq!(
            fs::read(stage_path.join("replacement")).expect("read replacement marker"),
            replacement_bytes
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
        assert_eq!(
            fs::read(fixture.root.join("dist/.alpha-store.materialize.lock"))
                .expect("read replacement lock"),
            replacement_bytes
        );
        assert!(
            error
                .recovery_paths()
                .contains(&fixture.root.join("dist/.alpha-store.materialize.lock"))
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
        let error = materialize_with_hook(&fixture.plan, &fixture.output(), move |point, paths| {
            if point == TransactionHookPoint::BeforePublishedValidation {
                let moved = paths.output.with_extension("published-original");
                fs::rename(&paths.output, moved).expect("move published output");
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
        assert!(error.recovery_paths().contains(&fixture.output()));
        assert!(error.recovery_paths().iter().any(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.contains(".backup-"))
        }));
    }
}
