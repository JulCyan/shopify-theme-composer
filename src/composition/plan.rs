//! 不可变 composition plan 与失败顺序。

use super::manifest::{IncludeMode, OverlaySelection, select_overlay};
use super::tree::{
    ALLOWED_ROOTS, FrozenFile, HASH_ALGORITHM, TreeKind, freeze_tree, is_store_data_path, root_hash,
};
use crate::evidence::{
    CheckEvidence, EvaluationEvidence, Finding, OverlayGovernance, ThemeIdentity,
};
use crate::external::git::{GitError, RepositoryIdentity};
use crate::project::{ProjectStore, resolve_project_store};
#[cfg(unix)]
use cap_std::ambient_authority;
#[cfg(unix)]
use cap_std::fs::{Dir, Metadata};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
#[cfg(unix)]
use std::io::Read;
use std::path::Path;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OwnerLayer {
    Src,
    Overlays,
    Stores,
}

impl OwnerLayer {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Src => "src",
            Self::Overlays => "overlays",
            Self::Stores => "stores",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaterializedOwner {
    pub runtime_path: String,
    pub layer: OwnerLayer,
    pub source_path: String,
    pub source_sha256: String,
    pub source_mode: u32,
    pub runtime_sync_writable: bool,
    pub blocked_reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CompositionPlan {
    files: Vec<FrozenFile>,
    owners: Vec<MaterializedOwner>,
    root_hash_algorithm: String,
    root_sha256: String,
    store: String,
    repository: RepositoryIdentity,
    evidence: CheckEvidence,
}

impl CompositionPlan {
    pub fn files(&self) -> &[FrozenFile] {
        &self.files
    }

    pub fn owners(&self) -> &[MaterializedOwner] {
        &self.owners
    }

    pub fn root_hash_algorithm(&self) -> &str {
        &self.root_hash_algorithm
    }

    pub fn root_sha256(&self) -> &str {
        &self.root_sha256
    }

    pub fn store(&self) -> &str {
        &self.store
    }

    pub fn shopify_store(&self) -> &str {
        self.evidence
            .shopify_store
            .as_deref()
            .expect("a resolved composition plan has Shopify store identity")
    }

    pub fn repository(&self) -> &RepositoryIdentity {
        &self.repository
    }

    pub fn evidence(&self) -> &CheckEvidence {
        &self.evidence
    }
}

#[derive(Debug)]
pub struct PlanError {
    category: String,
    context: String,
    evidence: Option<Box<CheckEvidence>>,
}

impl PlanError {
    fn new(category: impl Into<String>, context: impl Into<String>) -> Self {
        Self {
            category: category.into(),
            context: context.into(),
            evidence: None,
        }
    }

    fn with_evidence(
        category: impl Into<String>,
        context: impl Into<String>,
        evidence: CheckEvidence,
    ) -> Self {
        Self {
            category: category.into(),
            context: context.into(),
            evidence: Some(Box::new(evidence)),
        }
    }

    pub fn category(&self) -> &str {
        &self.category
    }

    pub fn evidence(&self) -> Option<&CheckEvidence> {
        self.evidence.as_deref()
    }

    pub fn exit_code(&self) -> i32 {
        1
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category, self.context)
    }
}

impl std::error::Error for PlanError {}

pub fn inspect_composition(root: &Path, store: &str) -> Result<CompositionPlan, PlanError> {
    inspect_composition_with(root, store, crate::external::git::resolve_repository)
}

pub(crate) fn inspect_composition_with<F>(
    root: &Path,
    store: &str,
    resolver: F,
) -> Result<CompositionPlan, PlanError>
where
    F: FnOnce(&Path) -> Result<RepositoryIdentity, GitError>,
{
    let project = resolve_project_store(root, store)
        .map_err(|error| PlanError::new("store-registry-invalid", error.to_string()))?;
    let canonical_root = root
        .canonicalize()
        .map_err(|error| PlanError::new("project-root-invalid", error.to_string()))?;
    let source_root = canonical_root.join("src");
    let store_root = canonical_root.join("stores").join(store);
    let overlay_root = canonical_root.join("overlays");

    let theme_identity = preliminary_theme_identity(&source_root)?;
    validate_preliminary_root(&source_root, "source-layer-invalid")?;
    validate_preliminary_root(&store_root, "store-layer-invalid")?;
    let preliminary_store_json = preliminary_store_json(&store_root)?;
    let partial = |error_code: &str| {
        common_evidence(
            &project,
            &source_root,
            &store_root,
            preliminary_store_json.len(),
            &theme_identity,
            OverlayGovernance {
                schema_version: 1,
                status: "blocked".to_owned(),
                materialization_allowed: false,
                evaluation: None,
                error_code: Some(error_code.to_owned()),
            },
        )
    };
    let overlay_selection = select_overlay(&overlay_root, store, &[]).map_err(|error| {
        let category = error.category();
        PlanError::with_evidence(category, error.to_string(), partial(category))
    })?;
    let repository = resolver(&canonical_root).map_err(|error| {
        PlanError::with_evidence(
            error.category(),
            error.to_string(),
            partial(error.category()),
        )
    })?;
    if repository.project_root != canonical_root {
        let category = "patch-evaluator-unavailable";
        return Err(PlanError::with_evidence(
            category,
            "repository identity does not match canonical project root",
            partial(category),
        ));
    }
    if !overlay_selection.patch_registry.patches.is_empty() {
        let category = "patch-registry-entry-not-supported";
        return Err(PlanError::with_evidence(
            category,
            "non-empty version-2 patch registry is not supported",
            partial(category),
        ));
    }

    let source = freeze_tree(&source_root, TreeKind::Source)
        .map_err(|error| post_git_tree_error(error.category(), error.to_string(), &partial))?;
    verify_theme_identity(&source.files, &theme_identity).map_err(|error| {
        let category = error.category().to_owned();
        error.with_fallback_evidence(|| partial(&category))
    })?;
    let store_tree = freeze_tree(&store_root, TreeKind::Store)
        .map_err(|error| post_git_tree_error(error.category(), error.to_string(), &partial))?;
    let overlay = freeze_tree(&overlay_root, TreeKind::Overlay)
        .map_err(|error| post_git_tree_error(error.category(), error.to_string(), &partial))?;

    let mut findings = Vec::new();
    validate_frozen_store_json(&store_tree.files, &preliminary_store_json, &mut findings).map_err(
        |error| {
            let category = error.category().to_owned();
            error.with_fallback_evidence(|| partial(&category))
        },
    )?;
    let source_paths = source
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect::<BTreeSet<_>>();
    let overlay_files = overlay
        .files
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect::<BTreeMap<_, _>>();

    for path in &overlay_selection.inventory {
        if source_paths.contains(path) {
            findings.push(finding(
                "unregistered_overlay_replacement",
                path,
                "overlay payload intersects vendor source but has no overlay-replacement owner",
            ));
        }
    }
    for path in &overlay_selection.selected {
        let Some(file) = overlay_files.get(path.as_str()) else {
            findings.push(finding(
                "managed_additive_missing",
                path,
                "manifest-selected managed additive payload is missing from frozen overlay input",
            ));
            continue;
        };
        if !source_paths.contains(path)
            && path.ends_with(".json")
            && serde_json::from_slice::<Value>(&file.bytes).is_err()
        {
            findings.push(finding(
                "overlay_json_invalid",
                path,
                "managed additive JSON payload is not strict JSON",
            ));
        }
    }
    for file in &store_tree.files {
        if !is_store_data_path(&file.path) {
            findings.push(finding(
                "store_runtime_code",
                &file.path,
                "store layer contains runtime code or unsupported data path",
            ));
        } else if serde_json::from_slice::<Value>(&file.bytes).is_err() {
            findings.push(finding(
                "store_json_invalid",
                &file.path,
                "store data is not strict JSON",
            ));
        }
    }
    sort_deduplicate_findings(&mut findings);

    let evaluation = evaluation(&overlay_selection, store, &theme_identity, findings.clone());
    if !findings.is_empty() {
        let evidence = common_evidence(
            &project,
            &source_root,
            &store_root,
            preliminary_store_json.len(),
            &theme_identity,
            OverlayGovernance {
                schema_version: 1,
                status: "blocked".to_owned(),
                materialization_allowed: false,
                evaluation: Some(evaluation),
                error_code: Some("overlay-governance-blocked".to_owned()),
            },
        );
        return Err(PlanError::with_evidence(
            "overlay-governance-blocked",
            "composition contains blocking governance findings",
            evidence,
        ));
    }

    let mut artifact = BTreeMap::<String, FrozenFile>::new();
    let mut owners = BTreeMap::<String, MaterializedOwner>::new();
    for file in source.files {
        insert_owned_file(
            &mut artifact,
            &mut owners,
            file,
            OwnerLayer::Src,
            "src",
            false,
            Some("source_owner_requires_review"),
        );
    }
    for path in &overlay_selection.selected {
        if source_paths.contains(path) {
            continue;
        }
        if let Some(file) = overlay_files.get(path.as_str()) {
            let writable = path.ends_with(".json");
            insert_owned_file(
                &mut artifact,
                &mut owners,
                (*file).clone(),
                OwnerLayer::Overlays,
                "overlays",
                writable,
                (!writable).then_some("non_json_runtime_sync_unsupported"),
            );
        }
    }
    for file in store_tree.files {
        insert_owned_file(
            &mut artifact,
            &mut owners,
            file,
            OwnerLayer::Stores,
            &format!("stores/{store}"),
            true,
            None,
        );
    }
    let files = artifact.into_values().collect::<Vec<_>>();
    let root_sha256 = root_hash(&files).map_err(|error| {
        let category = error.category();
        PlanError::with_evidence(category, error.to_string(), partial(category))
    })?;
    let evidence = common_evidence(
        &project,
        &source_root,
        &store_root,
        preliminary_store_json.len(),
        &theme_identity,
        OverlayGovernance {
            schema_version: 1,
            status: "ready".to_owned(),
            materialization_allowed: true,
            evaluation: Some(evaluation),
            error_code: None,
        },
    );
    Ok(CompositionPlan {
        files,
        owners: owners.into_values().collect(),
        root_hash_algorithm: HASH_ALGORITHM.to_owned(),
        root_sha256,
        store: store.to_owned(),
        repository,
        evidence,
    })
}

impl PlanError {
    fn with_fallback_evidence<F>(mut self, evidence: F) -> Self
    where
        F: FnOnce() -> CheckEvidence,
    {
        if self.evidence.is_none() {
            self.evidence = Some(Box::new(evidence()));
        }
        self
    }
}

fn post_git_tree_error<F>(category: &str, context: String, partial: &F) -> PlanError
where
    F: Fn(&str) -> CheckEvidence,
{
    PlanError::with_evidence(category, context, partial(category))
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PreliminaryHookPoint {
    ThemeConfigOpen,
    ThemeFileOpen,
    StoreDirectoryRecursion,
    StoreJsonRead,
    DirectoryOpened,
    FileOpened,
    DirectoryAction,
    FileRead,
}

#[cfg(test)]
type PreliminaryTestHook = Box<dyn FnMut(PreliminaryHookPoint, &str)>;

#[cfg(test)]
thread_local! {
    static PRELIMINARY_TEST_HOOK: std::cell::RefCell<Option<PreliminaryTestHook>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn with_preliminary_hook<T, F, R>(hook: F, run: R) -> T
where
    F: FnMut(PreliminaryHookPoint, &str) + 'static,
    R: FnOnce() -> T,
{
    PRELIMINARY_TEST_HOOK.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "preliminary test hook already installed"
        );
        *slot.borrow_mut() = Some(Box::new(hook));
    });
    let result = run();
    PRELIMINARY_TEST_HOOK.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
    result
}

#[cfg(test)]
fn call_preliminary_hook(point: PreliminaryHookPoint, relative: &str) {
    PRELIMINARY_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_deref_mut() {
            hook(point, relative);
        }
    });
}

fn preliminary_theme_identity(source_root: &Path) -> Result<ThemeIdentity, PlanError> {
    #[cfg(not(unix))]
    {
        let _ = source_root;
        return Err(PlanError::new(
            "theme-identity-invalid",
            "equivalent filesystem identity is unsupported",
        ));
    }

    #[cfg(unix)]
    with_preliminary_root(source_root, "theme-identity-invalid", |source| {
        with_preliminary_directory(
            source,
            "config",
            "config",
            "theme-identity-invalid",
            || {
                #[cfg(test)]
                call_preliminary_hook(PreliminaryHookPoint::ThemeConfigOpen, "config");
            },
            |config| {
                let bytes = read_preliminary_file(
                    config,
                    "settings_schema.json",
                    "config/settings_schema.json",
                    "theme-identity-invalid",
                    || {
                        #[cfg(test)]
                        call_preliminary_hook(
                            PreliminaryHookPoint::ThemeFileOpen,
                            "config/settings_schema.json",
                        );
                    },
                )?;
                parse_theme_identity(&bytes)
            },
        )
    })
}

fn parse_theme_identity(bytes: &[u8]) -> Result<ThemeIdentity, PlanError> {
    let entries = serde_json::from_slice::<Vec<Value>>(bytes)
        .map_err(|error| PlanError::new("theme-identity-invalid", error.to_string()))?;
    let mut matches = entries
        .iter()
        .filter(|entry| entry.get("name").and_then(Value::as_str) == Some("theme_info"));
    let entry = matches.next().ok_or_else(|| {
        PlanError::new(
            "theme-identity-invalid",
            "exactly one theme_info entry is required",
        )
    })?;
    if matches.next().is_some() {
        return Err(PlanError::new(
            "theme-identity-invalid",
            "exactly one theme_info entry is required",
        ));
    }
    let field = |name: &str| -> Result<String, PlanError> {
        let value = entry.get(name).and_then(Value::as_str).ok_or_else(|| {
            PlanError::new(
                "theme-identity-invalid",
                format!("theme_info.{name} must be a string"),
            )
        })?;
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(PlanError::new(
                "theme-identity-invalid",
                format!("theme_info.{name} must not be empty"),
            ));
        }
        Ok(trimmed.to_owned())
    };
    Ok(ThemeIdentity {
        name: field("theme_name")?,
        author: field("theme_author")?,
        version: field("theme_version")?,
        source_path: "src/config/settings_schema.json".to_owned(),
        source_sha256: hex_digest(bytes),
    })
}

fn verify_theme_identity(
    files: &[FrozenFile],
    preliminary: &ThemeIdentity,
) -> Result<(), PlanError> {
    let file = files
        .iter()
        .find(|file| file.path == "config/settings_schema.json")
        .ok_or_else(|| {
            PlanError::new(
                "theme-identity-invalid",
                "frozen source is missing config/settings_schema.json",
            )
        })?;
    let frozen = parse_theme_identity(&file.bytes)?;
    if &frozen != preliminary {
        return Err(PlanError::new(
            "theme-identity-invalid",
            "theme identity changed after Git resolver startup",
        ));
    }
    Ok(())
}

fn validate_preliminary_root(root: &Path, category: &str) -> Result<(), PlanError> {
    #[cfg(not(unix))]
    {
        let _ = root;
        return Err(PlanError::new(
            category,
            "equivalent filesystem identity is unsupported",
        ));
    }

    #[cfg(unix)]
    with_preliminary_root(root, category, |directory| {
        let entries = directory
            .entries()
            .map_err(|error| preliminary_io_error(category, "root", "list", error))?;
        let names = entries
            .map(|entry| {
                entry
                    .map(|entry| entry.file_name())
                    .map_err(|error| preliminary_io_error(category, "root", "read entry", error))
            })
            .collect::<Result<Vec<_>, _>>()?;
        for name in names {
            let segment = name
                .to_str()
                .ok_or_else(|| PlanError::new(category, "non-UTF-8 top-level entry"))?;
            if !ALLOWED_ROOTS.contains(&segment) {
                return Err(PlanError::new(
                    category,
                    format!("{segment}: invalid top-level Shopify root"),
                ));
            }
            with_preliminary_directory(directory, &name, segment, category, || {}, |_| Ok(()))?;
        }
        Ok(())
    })
}

fn preliminary_store_json(root: &Path) -> Result<BTreeMap<String, String>, PlanError> {
    #[cfg(not(unix))]
    {
        let _ = root;
        return Err(PlanError::new(
            "store-layer-invalid",
            "equivalent filesystem identity is unsupported",
        ));
    }

    #[cfg(unix)]
    with_preliminary_root(root, "store-layer-invalid", |directory| {
        let mut files = BTreeMap::new();
        scan_preliminary_store_json(directory, "", &mut files)?;
        Ok(files)
    })
}

#[cfg(unix)]
fn scan_preliminary_store_json(
    directory: &Dir,
    parent: &str,
    files: &mut BTreeMap<String, String>,
) -> Result<(), PlanError> {
    let entries = directory
        .entries()
        .map_err(|error| preliminary_io_error("store-layer-invalid", parent, "list", error))?;
    let names = entries
        .map(|entry| {
            entry.map(|entry| entry.file_name()).map_err(|error| {
                preliminary_io_error("store-layer-invalid", parent, "read entry", error)
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    for name in names {
        let Some(segment) = name.to_str() else {
            // Nested static path defects are diagnosed by the post-Git freeze.
            continue;
        };
        let relative = preliminary_join_path(parent, segment);
        let metadata = directory.symlink_metadata(&name).map_err(|error| {
            preliminary_io_error("store-layer-invalid", &relative, "inspect", error)
        })?;
        if metadata.is_symlink() {
            // Do not follow static nested symlinks before Git availability is known.
            continue;
        }
        if metadata.is_dir() {
            with_preliminary_directory(
                directory,
                &name,
                &relative,
                "store-layer-invalid",
                || {
                    #[cfg(test)]
                    call_preliminary_hook(PreliminaryHookPoint::StoreDirectoryRecursion, &relative);
                },
                |child| scan_preliminary_store_json(child, &relative, files),
            )?;
        } else if metadata.is_file() && segment.ends_with(".json") {
            let bytes =
                read_preliminary_file(directory, &name, &relative, "store-layer-invalid", || {
                    #[cfg(test)]
                    call_preliminary_hook(PreliminaryHookPoint::StoreJsonRead, &relative);
                })?;
            serde_json::from_slice::<Value>(&bytes).map_err(|error| {
                PlanError::new("store-json-invalid", format!("{relative}: {error}"))
            })?;
            files.insert(relative, hex_digest(&bytes));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn with_preliminary_root<T, F>(root: &Path, category: &str, action: F) -> Result<T, PlanError>
where
    F: FnOnce(&Dir) -> Result<T, PlanError>,
{
    let before = std::fs::symlink_metadata(root)
        .map(Metadata::from_just_metadata)
        .map_err(|error| preliminary_io_error(category, "root", "inspect", error))?;
    if before.is_symlink() || !before.is_dir() {
        return Err(PlanError::new(
            category,
            "root must be a non-symlink directory",
        ));
    }
    let opened = Dir::open_ambient_dir(root, ambient_authority())
        .map_err(|error| preliminary_io_error(category, "root", "open", error))?;
    let opened_metadata = opened
        .dir_metadata()
        .map_err(|error| preliminary_io_error(category, "root", "inspect opened handle", error))?;
    preliminary_same_metadata(&before, &opened_metadata).map_err(|reason| {
        PlanError::new(category, format!("root: changed during open: {reason}"))
    })?;
    let current = std::fs::symlink_metadata(root)
        .map(Metadata::from_just_metadata)
        .map_err(|error| preliminary_io_error(category, "root", "verify path", error))?;
    preliminary_same_metadata(&before, &current).map_err(|reason| {
        PlanError::new(
            category,
            format!("root: path changed during open: {reason}"),
        )
    })?;

    let result = action(&opened);
    let final_verification = (|| {
        let final_handle = opened.dir_metadata().map_err(|error| {
            preliminary_io_error(category, "root", "verify final handle", error)
        })?;
        let final_path = std::fs::symlink_metadata(root)
            .map(Metadata::from_just_metadata)
            .map_err(|error| preliminary_io_error(category, "root", "verify final path", error))?;
        preliminary_same_metadata(&before, &final_handle).map_err(|reason| {
            PlanError::new(category, format!("root: handle changed: {reason}"))
        })?;
        preliminary_same_metadata(&before, &final_path)
            .map_err(|reason| PlanError::new(category, format!("root: path changed: {reason}")))?;
        Ok(())
    })();
    match result {
        Err(error) => Err(error),
        Ok(value) => {
            final_verification?;
            Ok(value)
        }
    }
}

#[cfg(unix)]
fn with_preliminary_directory<T, N, B, F>(
    parent: &Dir,
    name: N,
    relative: &str,
    category: &str,
    before_open: B,
    action: F,
) -> Result<T, PlanError>
where
    N: AsRef<Path>,
    B: FnOnce(),
    F: FnOnce(&Dir) -> Result<T, PlanError>,
{
    let name = name.as_ref();
    let before = parent
        .symlink_metadata(name)
        .map_err(|error| preliminary_io_error(category, relative, "inspect directory", error))?;
    if before.is_symlink() || !before.is_dir() {
        return Err(PlanError::new(
            category,
            format!("{relative}: directory must be regular and non-symlink"),
        ));
    }
    before_open();
    let opened = match parent.open_dir(name) {
        Ok(opened) => opened,
        Err(open_error) => {
            verify_preliminary_path(parent, name, &before, relative, category, "after open")?;
            return Err(preliminary_io_error(
                category,
                relative,
                "open directory",
                open_error,
            ));
        }
    };
    let opened_metadata = opened.dir_metadata().map_err(|error| {
        preliminary_io_error(category, relative, "inspect directory handle", error)
    })?;
    preliminary_same_metadata(&before, &opened_metadata).map_err(|reason| {
        PlanError::new(
            category,
            format!("{relative}: directory changed during open: {reason}"),
        )
    })?;
    #[cfg(test)]
    call_preliminary_hook(PreliminaryHookPoint::DirectoryOpened, relative);
    verify_preliminary_path(parent, name, &before, relative, category, "after open")?;

    #[cfg(test)]
    call_preliminary_hook(PreliminaryHookPoint::DirectoryAction, relative);
    let result = action(&opened);
    let final_verification = (|| {
        let final_handle = opened.dir_metadata().map_err(|error| {
            preliminary_io_error(category, relative, "verify directory handle", error)
        })?;
        preliminary_same_metadata(&before, &final_handle).map_err(|reason| {
            PlanError::new(
                category,
                format!("{relative}: directory handle changed: {reason}"),
            )
        })?;
        verify_preliminary_path(parent, name, &before, relative, category, "after recursion")?;
        Ok(())
    })();
    match result {
        Err(error) => Err(error),
        Ok(value) => {
            final_verification?;
            Ok(value)
        }
    }
}

#[cfg(unix)]
fn read_preliminary_file<N, B>(
    parent: &Dir,
    name: N,
    relative: &str,
    category: &str,
    before_open: B,
) -> Result<Vec<u8>, PlanError>
where
    N: AsRef<Path>,
    B: FnOnce(),
{
    let name = name.as_ref();
    let before = parent
        .symlink_metadata(name)
        .map_err(|error| preliminary_io_error(category, relative, "inspect file", error))?;
    if before.is_symlink() || !before.is_file() {
        return Err(PlanError::new(
            category,
            format!("{relative}: file must be regular and non-symlink"),
        ));
    }
    before_open();
    let mut opened = match parent.open(name) {
        Ok(opened) => opened,
        Err(open_error) => {
            verify_preliminary_path(parent, name, &before, relative, category, "before read")?;
            return Err(preliminary_io_error(
                category,
                relative,
                "open file",
                open_error,
            ));
        }
    };
    let opened_metadata = opened
        .metadata()
        .map_err(|error| preliminary_io_error(category, relative, "inspect file handle", error))?;
    preliminary_same_metadata(&before, &opened_metadata).map_err(|reason| {
        PlanError::new(
            category,
            format!("{relative}: file changed during open: {reason}"),
        )
    })?;
    #[cfg(test)]
    call_preliminary_hook(PreliminaryHookPoint::FileOpened, relative);
    verify_preliminary_path(parent, name, &before, relative, category, "before read")?;

    #[cfg(test)]
    call_preliminary_hook(PreliminaryHookPoint::FileRead, relative);
    let mut bytes = Vec::new();
    let read_result = opened
        .read_to_end(&mut bytes)
        .map_err(|error| preliminary_io_error(category, relative, "read file", error));
    let final_handle = opened
        .metadata()
        .map_err(|error| preliminary_io_error(category, relative, "verify file handle", error))?;
    preliminary_same_metadata(&before, &final_handle).map_err(|reason| {
        PlanError::new(
            category,
            format!("{relative}: file handle changed during read: {reason}"),
        )
    })?;
    verify_preliminary_path(parent, name, &before, relative, category, "after read")?;
    read_result?;
    if bytes.len() as u64 != before.len() {
        return Err(PlanError::new(
            category,
            format!("{relative}: file size changed during read"),
        ));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn verify_preliminary_path<N>(
    parent: &Dir,
    name: N,
    before: &Metadata,
    relative: &str,
    category: &str,
    stage: &str,
) -> Result<(), PlanError>
where
    N: AsRef<Path>,
{
    let current = parent
        .symlink_metadata(name)
        .map_err(|error| preliminary_io_error(category, relative, "verify current path", error))?;
    preliminary_same_metadata(before, &current).map_err(|reason| {
        PlanError::new(
            category,
            format!("{relative}: path changed {stage}: {reason}"),
        )
    })
}

#[cfg(unix)]
fn preliminary_same_metadata(before: &Metadata, after: &Metadata) -> Result<(), &'static str> {
    use cap_std::fs::MetadataExt;

    if before.file_type() != after.file_type() {
        return Err("type changed");
    }
    if before.dev() != after.dev() || before.ino() != after.ino() {
        return Err("identity changed");
    }
    if before.mode() != after.mode() {
        return Err("mode changed");
    }
    if before.size() != after.size() {
        return Err("size changed");
    }
    if before.mtime() != after.mtime() || before.mtime_nsec() != after.mtime_nsec() {
        return Err("mtime changed");
    }
    Ok(())
}

#[cfg(unix)]
fn preliminary_io_error(
    category: &str,
    relative: &str,
    action: &str,
    error: std::io::Error,
) -> PlanError {
    PlanError::new(
        category,
        format!(
            "{}: {action}: {error}",
            if relative.is_empty() {
                "root"
            } else {
                relative
            }
        ),
    )
}

fn preliminary_join_path(parent: &str, segment: &str) -> String {
    if parent.is_empty() {
        segment.to_owned()
    } else {
        format!("{parent}/{segment}")
    }
}

fn validate_frozen_store_json(
    files: &[FrozenFile],
    preliminary: &BTreeMap<String, String>,
    findings: &mut Vec<Finding>,
) -> Result<(), PlanError> {
    let mut frozen_json = BTreeMap::new();
    for file in files.iter().filter(|file| file.path.ends_with(".json")) {
        if serde_json::from_slice::<Value>(&file.bytes).is_err() && is_store_data_path(&file.path) {
            findings.push(finding(
                "store_json_invalid",
                &file.path,
                "store data is not strict JSON",
            ));
        }
        frozen_json.insert(file.path.clone(), file.sha256());
    }
    if frozen_json.keys().collect::<Vec<_>>() != preliminary.keys().collect::<Vec<_>>() {
        return Err(PlanError::new(
            "store-layer-invalid",
            "store JSON inventory changed after Git resolver startup",
        ));
    }
    for (path, hash) in &frozen_json {
        if preliminary.get(path) != Some(hash) {
            if findings
                .iter()
                .any(|finding| finding.path == *path && finding.code == "store_json_invalid")
            {
                continue;
            }
            return Err(PlanError::new(
                "store-layer-invalid",
                format!("{path}: store JSON changed after Git resolver startup"),
            ));
        }
    }
    Ok(())
}

fn insert_owned_file(
    artifact: &mut BTreeMap<String, FrozenFile>,
    owners: &mut BTreeMap<String, MaterializedOwner>,
    file: FrozenFile,
    layer: OwnerLayer,
    source_prefix: &str,
    writable: bool,
    blocked_reason: Option<&str>,
) {
    let path = file.path.clone();
    let owner = MaterializedOwner {
        runtime_path: path.clone(),
        layer,
        source_path: format!("{source_prefix}/{path}"),
        source_sha256: file.sha256(),
        source_mode: file.mode,
        runtime_sync_writable: writable,
        blocked_reason: blocked_reason.map(str::to_owned),
    };
    artifact.insert(path.clone(), file);
    owners.insert(path, owner);
}

fn finding(code: &str, path: &str, message: &str) -> Finding {
    Finding {
        severity: "error".to_owned(),
        code: code.to_owned(),
        path: path.to_owned(),
        message: message.to_owned(),
    }
}

fn sort_deduplicate_findings(findings: &mut Vec<Finding>) {
    findings.sort_by(|left, right| {
        (&left.path, &left.code, &left.severity, &left.message).cmp(&(
            &right.path,
            &right.code,
            &right.severity,
            &right.message,
        ))
    });
    findings.dedup();
}

fn evaluation(
    selection: &OverlaySelection,
    store: &str,
    identity: &ThemeIdentity,
    findings: Vec<Finding>,
) -> EvaluationEvidence {
    EvaluationEvidence {
        schema_version: 2,
        store: store.to_owned(),
        purpose: "check".to_owned(),
        manifest_schema_version: selection.manifest.version,
        manifest_id: selection.manifest.id.clone(),
        include_mode: match selection.manifest.include_mode {
            IncludeMode::All => "all",
            IncludeMode::Selected => "selected",
        }
        .to_owned(),
        registry_schema_version: 2,
        theme_identity: identity.clone(),
        review_intent: None,
        selected_files: selection.selected.clone(),
        excluded_files: selection.excluded.clone(),
        scope_excluded_files: selection.scope_excluded.clone(),
        patches: Vec::new(),
        findings,
        deliverable: false,
        materialized_root_hash_algorithm: HASH_ALGORITHM.to_owned(),
        materialized_root_sha256: None,
    }
}

fn common_evidence(
    project: &ProjectStore,
    source_root: &Path,
    store_root: &Path,
    overlay_jsons: usize,
    identity: &ThemeIdentity,
    governance: OverlayGovernance,
) -> CheckEvidence {
    CheckEvidence {
        store: project.store.id.clone(),
        shopify_store: Some(project.store.shopify_store.clone()),
        overlay_jsons,
        source_root: source_root.to_string_lossy().into_owned(),
        store_root: store_root.to_string_lossy().into_owned(),
        registry_stores: project.registry_store_count,
        store_status: project.store.rollout_status.clone(),
        theme_identity: identity.clone(),
        allowed_root_dirs: ALLOWED_ROOTS
            .iter()
            .map(|root| (*root).to_owned())
            .collect(),
        overlay_governance: governance,
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external::git::GitError;
    use std::cell::Cell;
    use std::ffi::OsString;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    fn write(root: &Path, path: &str, bytes: &[u8]) {
        let destination = root.join(path);
        fs::create_dir_all(destination.parent().expect("fixture file parent"))
            .expect("create fixture parent");
        fs::write(destination, bytes).expect("write fixture");
    }

    fn registry() -> &'static str {
        "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/theme\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n  - id: beta-store\n    label: Beta Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    overlayPath: stores/beta-store\n    rolloutStatus: planned\n"
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("create plan fixture");
        write(root.path(), "stores-config.yaml", registry().as_bytes());
        write(
            root.path(),
            "src/config/settings_schema.json",
            br#"[{"name":"theme_info","theme_name":"Neutral Theme","theme_author":"Example Author","theme_version":"1.2.3"}]"#,
        );
        write(root.path(), "src/assets/base.js", b"source");
        write(
            root.path(),
            "src/templates/product.json",
            br#"{"layer":"source"}"#,
        );
        write(
            root.path(),
            "stores/alpha-store/templates/product.json",
            br#"{"layer":"store"}"#,
        );
        write(
            root.path(),
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
        );
        write(
            root.path(),
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        write(root.path(), "overlays/assets/additive.js", b"overlay");
        root
    }

    fn valid_patch_registry() -> &'static [u8] {
        br#"{
            "version": 2,
            "patches": [{
                "id": "foundation-review",
                "declaredState": "active",
                "placement": "overlay-replacement",
                "scope": {"stores": [], "allStores": true},
                "reason": "preserve reviewed behavior",
                "risk": "low",
                "changes": [{
                    "path": "sections/foundation.liquid",
                    "oldVendor": {
                        "locator": {
                            "kind": "git-object",
                            "revision": "1111111111111111111111111111111111111111",
                            "treePath": "src/sections/foundation.liquid"
                        },
                        "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    },
                    "currentPatched": {
                        "locator": {
                            "kind": "git-blob",
                            "objectId": "2222222222222222222222222222222222222222"
                        },
                        "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                    }
                }],
                "validationEvidence": [{
                    "path": "ops/reviews/foundation-review.json",
                    "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                }],
                "exitCondition": "remove after parity"
            }]
        }"#
    }

    fn identity(root: &Path) -> RepositoryIdentity {
        RepositoryIdentity {
            project_root: root.to_path_buf(),
            git_dir: root.join("git-dir"),
            common_dir: root.join("common-dir"),
            object_format: "sha1".to_owned(),
        }
    }

    #[cfg(unix)]
    fn fake_git(project_root: &Path) -> (tempfile::TempDir, Vec<(OsString, OsString)>, PathBuf) {
        let fixture = tempfile::tempdir().expect("create plan fake Git");
        let bin = fixture.path().join("bin");
        let git_dir = fixture.path().join("git-dir");
        let common_dir = fixture.path().join("common-dir");
        fs::create_dir(&bin).expect("create plan fake bin");
        fs::create_dir(&git_dir).expect("create plan fake git dir");
        fs::create_dir(&common_dir).expect("create plan fake common dir");
        let executable = bin.join("git");
        fs::write(
            &executable,
            r#"#!/bin/sh
printf 'CALL\n' >> "$FAKE_GIT_RECORD"
case "$*" in
  *--show-toplevel) printf '%s\n' "$FAKE_PROJECT_ROOT" ;;
  *--absolute-git-dir) printf '%s\n' "$FAKE_GIT_DIR" ;;
  *--git-common-dir) printf '%s\n' "$FAKE_COMMON_DIR" ;;
  *--show-object-format=storage) printf 'sha1\n' ;;
  *) exit 91 ;;
esac
"#,
        )
        .expect("write plan fake Git");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make plan fake Git executable");
        let record = fixture.path().join("calls");
        let environment = vec![
            ("PATH".into(), bin.into_os_string()),
            ("FAKE_GIT_RECORD".into(), record.clone().into_os_string()),
            (
                "FAKE_PROJECT_ROOT".into(),
                project_root.as_os_str().to_owned(),
            ),
            (
                "FAKE_GIT_DIR".into(),
                git_dir
                    .canonicalize()
                    .expect("canonical plan fake git dir")
                    .into_os_string(),
            ),
            (
                "FAKE_COMMON_DIR".into(),
                common_dir
                    .canonicalize()
                    .expect("canonical plan fake common dir")
                    .into_os_string(),
            ),
        ];
        (fixture, environment, record)
    }

    fn inspect_with<F>(root: &Path, store: &str, resolver: F) -> Result<CompositionPlan, PlanError>
    where
        F: FnOnce(&Path) -> Result<RepositoryIdentity, GitError>,
    {
        inspect_composition_with(root, store, resolver)
    }

    #[test]
    fn registry_theme_store_json_and_manifest_failures_prevent_git_startup() {
        for stage in ["registry", "theme", "store-json", "manifest"] {
            let fixture = fixture();
            match stage {
                "registry" => write(fixture.path(), "stores-config.yaml", b"invalid"),
                "theme" => write(fixture.path(), "src/config/settings_schema.json", b"[]"),
                "store-json" => write(
                    fixture.path(),
                    "stores/alpha-store/templates/product.json",
                    b"invalid",
                ),
                "manifest" => write(fixture.path(), "overlays/manifest.json", b"{}"),
                _ => unreachable!(),
            }
            let calls = Rc::new(Cell::new(0));
            let observed = Rc::clone(&calls);
            let result = inspect_with(fixture.path(), "alpha-store", move |_| {
                observed.set(observed.get() + 1);
                unreachable!("Git must not run for preliminary {stage} failure")
            });
            assert!(result.is_err(), "{stage} must fail");
            assert_eq!(calls.get(), 0, "{stage} must prevent Git startup");
        }
    }

    #[test]
    fn malformed_patch_registry_fails_before_git_startup() {
        let fixture = fixture();
        write(
            fixture.path(),
            "overlays/patches.json",
            br#"{"version":2,"patches":[{"id":"incomplete"}]}"#,
        );
        let calls = Rc::new(Cell::new(0));
        let observed = Rc::clone(&calls);

        let error = inspect_with(fixture.path(), "alpha-store", move |_| {
            observed.set(observed.get() + 1);
            unreachable!("Git must not run for malformed patch registry")
        })
        .expect_err("malformed patch registry");

        assert_eq!(error.category(), "patch-registry-invalid");
        assert_eq!(calls.get(), 0);
        assert!(error.evidence().is_some());
    }

    #[test]
    fn preliminary_failures_win_over_manifest_and_patch_double_faults() {
        for (preliminary, expected_category) in [
            ("theme", "theme-identity-invalid"),
            ("store-json", "store-json-invalid"),
        ] {
            for control in ["manifest", "patch"] {
                let fixture = fixture();
                match preliminary {
                    "theme" => write(fixture.path(), "src/config/settings_schema.json", b"[]"),
                    "store-json" => write(
                        fixture.path(),
                        "stores/alpha-store/templates/product.json",
                        b"invalid",
                    ),
                    _ => unreachable!(),
                }
                match control {
                    "manifest" => write(fixture.path(), "overlays/manifest.json", b"{}"),
                    "patch" => write(fixture.path(), "overlays/patches.json", b"{}"),
                    _ => unreachable!(),
                }
                let calls = Rc::new(Cell::new(0));
                let observed = Rc::clone(&calls);

                let error = inspect_with(fixture.path(), "alpha-store", move |_| {
                    observed.set(observed.get() + 1);
                    unreachable!("Git must not run for {preliminary}+{control} double fault")
                })
                .expect_err("preliminary double fault must fail");

                assert_eq!(
                    error.category(),
                    expected_category,
                    "{preliminary} must precede {control}"
                );
                assert!(
                    error.evidence().is_none(),
                    "{preliminary} failure must remain before common evidence"
                );
                assert_eq!(calls.get(), 0, "double fault must prevent Git startup");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn preliminary_theme_rejects_same_inode_file_symlink_swap_before_read() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let source_root = fixture.path().join("src");
        let public = source_root.join("config/settings_schema.json");
        let outside = tempfile::tempdir().expect("create outside theme target");
        let moved = outside.path().join("settings_schema.json");
        let hook_public = public.clone();
        let hook_moved = moved.clone();
        let crossed_read_gate = Rc::new(Cell::new(false));
        let observed_crossed_read_gate = Rc::clone(&crossed_read_gate);

        let result = with_preliminary_hook(
            move |point, relative| {
                if point == PreliminaryHookPoint::FileOpened
                    && relative == "config/settings_schema.json"
                {
                    fs::rename(&hook_public, &hook_moved).expect("move theme file outside");
                    symlink(&hook_moved, &hook_public)
                        .expect("replace theme file with same-inode symlink");
                }
                if point == PreliminaryHookPoint::FileRead
                    && relative == "config/settings_schema.json"
                {
                    observed_crossed_read_gate.set(true);
                }
            },
            || preliminary_theme_identity(&source_root),
        );

        let error = result.expect_err("preliminary theme file swap must fail before read");
        assert_eq!(
            error.to_string(),
            "theme-identity-invalid: config/settings_schema.json: path changed before read: type changed"
        );
        assert!(
            !crossed_read_gate.get(),
            "theme file bytes must not be read"
        );
    }

    #[cfg(unix)]
    #[test]
    fn preliminary_theme_rejects_same_inode_config_ancestor_symlink_swap() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let source_root = fixture.path().join("src");
        let public = source_root.join("config");
        let outside = tempfile::tempdir().expect("create outside config target");
        let moved = outside.path().join("config");
        let hook_public = public.clone();
        let hook_moved = moved.clone();
        let crossed_directory_gate = Rc::new(Cell::new(false));
        let observed_crossed_directory_gate = Rc::clone(&crossed_directory_gate);

        let result = with_preliminary_hook(
            move |point, relative| {
                if point == PreliminaryHookPoint::DirectoryOpened && relative == "config" {
                    fs::rename(&hook_public, &hook_moved).expect("move config directory outside");
                    symlink(&hook_moved, &hook_public)
                        .expect("replace config directory with same-inode symlink");
                }
                if point == PreliminaryHookPoint::DirectoryAction && relative == "config" {
                    observed_crossed_directory_gate.set(true);
                }
            },
            || preliminary_theme_identity(&source_root),
        );

        let error = result.expect_err("preliminary config swap must fail before directory action");
        assert_eq!(
            error.to_string(),
            "theme-identity-invalid: config: path changed after open: type changed"
        );
        assert!(
            !crossed_directory_gate.get(),
            "theme config action must not run"
        );
    }

    #[cfg(unix)]
    #[test]
    fn preliminary_store_rejects_same_inode_json_symlink_swap_before_read() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let store_root = fixture.path().join("stores/alpha-store");
        let public = store_root.join("templates/product.json");
        let outside = tempfile::tempdir().expect("create outside store target");
        let moved = outside.path().join("product.json");
        let hook_public = public.clone();
        let hook_moved = moved.clone();
        let crossed_read_gate = Rc::new(Cell::new(false));
        let observed_crossed_read_gate = Rc::clone(&crossed_read_gate);

        let result = with_preliminary_hook(
            move |point, relative| {
                if point == PreliminaryHookPoint::FileOpened && relative == "templates/product.json"
                {
                    fs::rename(&hook_public, &hook_moved).expect("move store JSON outside");
                    symlink(&hook_moved, &hook_public)
                        .expect("replace store JSON with same-inode symlink");
                }
                if point == PreliminaryHookPoint::FileRead && relative == "templates/product.json" {
                    observed_crossed_read_gate.set(true);
                }
            },
            || preliminary_store_json(&store_root),
        );

        let error = result.expect_err("preliminary store JSON swap must fail before read");
        assert_eq!(
            error.to_string(),
            "store-layer-invalid: templates/product.json: path changed before read: type changed"
        );
        assert!(
            !crossed_read_gate.get(),
            "store JSON bytes must not be read"
        );
    }

    #[cfg(unix)]
    #[test]
    fn preliminary_store_rejects_same_inode_directory_symlink_swap_before_recursion() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let store_root = fixture.path().join("stores/alpha-store");
        let public = store_root.join("templates");
        let outside = tempfile::tempdir().expect("create outside store directory target");
        let moved = outside.path().join("templates");
        let hook_public = public.clone();
        let hook_moved = moved.clone();
        let crossed_directory_gate = Rc::new(Cell::new(false));
        let observed_crossed_directory_gate = Rc::clone(&crossed_directory_gate);

        let result = with_preliminary_hook(
            move |point, relative| {
                if point == PreliminaryHookPoint::DirectoryOpened && relative == "templates" {
                    fs::rename(&hook_public, &hook_moved).expect("move store directory outside");
                    symlink(&hook_moved, &hook_public)
                        .expect("replace store directory with same-inode symlink");
                }
                if point == PreliminaryHookPoint::DirectoryAction && relative == "templates" {
                    observed_crossed_directory_gate.set(true);
                }
            },
            || preliminary_store_json(&store_root),
        );

        let error =
            result.expect_err("preliminary store directory swap must fail before recursion");
        assert_eq!(
            error.to_string(),
            "store-layer-invalid: templates: path changed after open: type changed"
        );
        assert!(
            !crossed_directory_gate.get(),
            "store directory recursion must not run"
        );
    }

    #[cfg(unix)]
    #[test]
    fn missing_git_precedes_nested_source_and_store_symlink_failures() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let outside = tempfile::tempdir().expect("create symlink target");
        write(outside.path(), "runtime.liquid", b"outside");
        fs::create_dir_all(fixture.path().join("src/sections"))
            .expect("create source symlink parent");
        fs::create_dir_all(fixture.path().join("stores/alpha-store/assets"))
            .expect("create store symlink parent");
        symlink(
            outside.path().join("runtime.liquid"),
            fixture.path().join("src/sections/nested.liquid"),
        )
        .expect("create nested source symlink");
        symlink(
            outside.path().join("runtime.liquid"),
            fixture.path().join("stores/alpha-store/assets/runtime.js"),
        )
        .expect("create nested store symlink");

        let error = inspect_with(fixture.path(), "alpha-store", |_| {
            Err(GitError::new("git executable not found"))
        })
        .expect_err("missing Git must win");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(error.exit_code(), 1);
        assert!(
            error
                .to_string()
                .starts_with("patch-evaluator-unavailable:")
        );
        let evidence = error
            .evidence()
            .expect("Git failure keeps partial evidence");
        assert_eq!(
            evidence.overlay_governance.error_code.as_deref(),
            Some("patch-evaluator-unavailable")
        );
    }

    #[test]
    fn successful_plan_applies_source_overlay_store_precedence_and_owns_frozen_inputs() {
        let fixture = fixture();
        write(
            fixture.path(),
            "overlays/templates/additive.json",
            br#"{"managed":true}"#,
        );
        write(
            fixture.path(),
            "overlays/templates/collection.json",
            br#"{"layer":"overlay"}"#,
        );
        write(
            fixture.path(),
            "stores/alpha-store/templates/collection.json",
            br#"{"layer":"store"}"#,
        );
        let canonical = fixture.path().canonicalize().expect("canonical fixture");

        let plan = inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect("construct plan");

        assert_eq!(plan.root_hash_algorithm(), "theme-tree-sha256-v2");
        assert_eq!(plan.store(), "alpha-store");
        assert_eq!(plan.repository().project_root, canonical);
        let product = plan
            .files()
            .iter()
            .find(|file| file.path == "templates/product.json")
            .expect("product in artifact");
        assert_eq!(product.bytes, br#"{"layer":"store"}"#);
        let owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == "templates/product.json")
            .expect("product owner");
        assert_eq!(owner.layer, OwnerLayer::Stores);
        assert_eq!(owner.layer.as_str(), "stores");
        assert_eq!(
            owner.source_path,
            "stores/alpha-store/templates/product.json"
        );
        assert!(owner.runtime_sync_writable);
        assert_eq!(owner.blocked_reason, None);
        assert_eq!(
            owner.source_sha256,
            "15f80dbcb8e2209606fcefd42d9655274f40cc1abb081d088b934cf98dfff32f"
        );
        assert_eq!(owner.source_mode, 0o100644);
        let collection = plan
            .files()
            .iter()
            .find(|file| file.path == "templates/collection.json")
            .expect("collection in artifact");
        assert_eq!(collection.bytes, br#"{"layer":"store"}"#);
        let collection_owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == "templates/collection.json")
            .expect("collection owner");
        assert_eq!(collection_owner.layer, OwnerLayer::Stores);
        assert_eq!(
            collection_owner.source_path,
            "stores/alpha-store/templates/collection.json"
        );
        assert_eq!(
            collection_owner.source_sha256,
            "15f80dbcb8e2209606fcefd42d9655274f40cc1abb081d088b934cf98dfff32f"
        );
        assert_eq!(collection_owner.source_mode, 0o100644);
        assert!(collection_owner.runtime_sync_writable);
        assert_eq!(collection_owner.blocked_reason, None);
        assert_eq!(plan.shopify_store(), "example.myshopify.com");
        let source_owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == "assets/base.js")
            .expect("source owner");
        assert_eq!(source_owner.layer.as_str(), "src");
        assert_eq!(source_owner.source_path, "src/assets/base.js");
        assert_eq!(
            source_owner.source_sha256,
            "41cf6794ba4200b839c53531555f0f3998df4cbb01a4d5cb0b94e3ca5e23947d"
        );
        assert_eq!(source_owner.source_mode, 0o100644);
        assert!(!source_owner.runtime_sync_writable);
        assert_eq!(
            source_owner.blocked_reason.as_deref(),
            Some("source_owner_requires_review")
        );
        let overlay_owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == "assets/additive.js")
            .expect("overlay owner");
        assert_eq!(overlay_owner.layer.as_str(), "overlays");
        assert_eq!(overlay_owner.source_path, "overlays/assets/additive.js");
        assert_eq!(
            overlay_owner.source_sha256,
            "b4b33d2441645d4dd0a0694b5989a0a14a5cc22fe9865e6b7b7eae966e0de36c"
        );
        assert_eq!(overlay_owner.source_mode, 0o100644);
        assert!(!overlay_owner.runtime_sync_writable);
        assert_eq!(
            overlay_owner.blocked_reason.as_deref(),
            Some("non_json_runtime_sync_unsupported")
        );
        let managed_json_owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == "templates/additive.json")
            .expect("managed additive JSON owner");
        assert_eq!(managed_json_owner.layer, OwnerLayer::Overlays);
        assert_eq!(
            managed_json_owner.source_path,
            "overlays/templates/additive.json"
        );
        assert_eq!(
            managed_json_owner.source_sha256,
            "38a9ceb975cbbf998295dc7388ba1e773d90435d3c37114ddd645b8d6fcdf3fe"
        );
        assert_eq!(managed_json_owner.source_mode, 0o100644);
        assert!(managed_json_owner.runtime_sync_writable);
        assert_eq!(managed_json_owner.blocked_reason, None);
        assert_eq!(
            plan.owners()
                .iter()
                .map(|owner| owner.runtime_path.as_str())
                .collect::<Vec<_>>(),
            plan.files()
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>()
        );
        let json =
            crate::evidence::to_pretty_json(plan.evidence()).expect("serialize plan evidence");
        assert!(!json.contains("owners"));
        assert!(!json.contains("repository_hygiene"));
        assert!(json.contains("\"deliverable\": false"));
        assert!(json.contains("\"materializedRootSha256\": null"));
    }

    #[cfg(all(
        unix,
        any(target_vendor = "apple", target_os = "linux", target_os = "android")
    ))]
    #[test]
    fn selected_mode_plan_and_artifact_exclude_unselected_payloads() {
        let fixture = fixture();
        write(
            fixture.path(),
            "overlays/assets/excluded.js",
            b"excluded-sentinel",
        );
        write(
            fixture.path(),
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"selected","includes":["assets/additive.js"],"excludes":["assets/excluded.js"],"stores":[],"allStores":true}"#,
        );

        let plan = inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect("construct selected-mode plan");
        let evaluation = plan
            .evidence()
            .overlay_governance
            .evaluation
            .as_ref()
            .expect("ready plan evaluation");
        assert_eq!(evaluation.selected_files, vec!["assets/additive.js"]);
        assert_eq!(evaluation.excluded_files, vec!["assets/excluded.js"]);
        assert!(evaluation.scope_excluded_files.is_empty());

        let selected = plan
            .files()
            .iter()
            .find(|file| file.path == "assets/additive.js")
            .expect("selected payload in plan");
        assert_eq!(selected.bytes, b"overlay");
        assert!(
            plan.owners()
                .iter()
                .any(|owner| owner.runtime_path == "assets/additive.js")
        );
        assert!(
            plan.files()
                .iter()
                .all(|file| file.path != "assets/excluded.js" && file.bytes != b"excluded-sentinel")
        );
        assert!(
            plan.owners()
                .iter()
                .all(|owner| owner.runtime_path != "assets/excluded.js")
        );

        let output = plan.repository().project_root.join("dist/alpha-store");
        let outcome = crate::composition::materialize::materialize(&plan, &output)
            .expect("materialize selected-mode plan");
        assert!(outcome.deliverable());
        assert_eq!(
            fs::read(output.join("assets/additive.js")).expect("read selected artifact"),
            b"overlay"
        );
        assert!(!output.join("assets/excluded.js").exists());
    }

    #[test]
    fn plan_bytes_modes_owners_and_hash_do_not_change_after_inputs_mutate() {
        let fixture = fixture();
        write(
            fixture.path(),
            "overlays/assets/additive.json",
            br#"{"before":true}"#,
        );
        write(
            fixture.path(),
            "stores/alpha-store/locales/en.json",
            br#"{"before":true}"#,
        );
        let plan = inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect("construct immutable plan");
        let files = plan.files().to_vec();
        let owners = plan.owners().to_vec();
        let hash = plan.root_sha256().to_owned();

        write(fixture.path(), "src/assets/base.js", b"changed source");
        write(
            fixture.path(),
            "overlays/assets/additive.json",
            b"changed overlay",
        );
        write(
            fixture.path(),
            "stores/alpha-store/locales/en.json",
            b"changed store",
        );

        assert_eq!(plan.files(), files);
        assert_eq!(plan.owners(), owners);
        assert_eq!(plan.root_sha256(), hash);
    }

    #[test]
    fn unsupported_store_files_become_sorted_blocking_findings_after_git() {
        let fixture = fixture();
        write(
            fixture.path(),
            "stores/alpha-store/assets/runtime.js",
            b"runtime",
        );
        write(
            fixture.path(),
            "stores/alpha-store/config/other.json",
            br#"{"ok":true}"#,
        );

        let error = inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect_err("store findings block plan");

        assert_eq!(error.category(), "overlay-governance-blocked");
        let evaluation = error
            .evidence()
            .and_then(|evidence| evidence.overlay_governance.evaluation.as_ref())
            .expect("blocked evidence keeps evaluation");
        assert_eq!(
            evaluation
                .findings
                .iter()
                .map(|finding| (
                    finding.path.as_str(),
                    finding.code.as_str(),
                    finding.message.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "assets/runtime.js",
                    "store_runtime_code",
                    "store layer contains runtime code or unsupported data path",
                ),
                (
                    "config/other.json",
                    "store_runtime_code",
                    "store layer contains runtime code or unsupported data path",
                ),
            ]
        );
        assert!(
            !error
                .evidence()
                .unwrap()
                .overlay_governance
                .materialization_allowed
        );
    }

    #[test]
    fn excluded_overlay_intersection_still_blocks_and_excluded_bytes_never_materialize() {
        let fixture = fixture();
        write(fixture.path(), "src/assets/excluded.js", b"source");
        write(fixture.path(), "overlays/assets/excluded.js", b"overlay");
        write(
            fixture.path(),
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":["assets/excluded.js"],"stores":[],"allStores":true}"#,
        );

        let error = inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect_err("excluded source intersection blocks");
        let findings = &error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap()
            .findings;
        assert!(findings.iter().any(|finding| {
            finding.path == "assets/excluded.js"
                && finding.code == "unregistered_overlay_replacement"
                && finding.message
                    == "overlay payload intersects vendor source but has no overlay-replacement owner"
        }));
    }

    #[test]
    fn scope_excluded_overlay_intersection_still_blocks() {
        let fixture = fixture();
        write(fixture.path(), "src/assets/scoped.js", b"source");
        write(fixture.path(), "overlays/assets/scoped.js", b"overlay");
        write(
            fixture.path(),
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":["beta-store"],"allStores":false}"#,
        );

        let error = inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect_err("scope-excluded source intersection blocks");
        let evaluation = error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap();
        assert_eq!(
            evaluation.scope_excluded_files,
            vec!["assets/additive.js", "assets/scoped.js"]
        );
        assert!(evaluation.findings.iter().any(|finding| {
            finding.path == "assets/scoped.js" && finding.code == "unregistered_overlay_replacement"
        }));
    }

    #[test]
    fn invalid_selected_overlay_and_post_git_store_json_are_structured_findings() {
        let overlay_fixture = fixture();
        write(
            overlay_fixture.path(),
            "overlays/templates/additive.json",
            b"invalid",
        );
        let overlay_error = inspect_with(overlay_fixture.path(), "alpha-store", |root| {
            Ok(identity(root))
        })
        .expect_err("invalid overlay JSON blocks");
        assert!(
            overlay_error
                .evidence()
                .unwrap()
                .overlay_governance
                .evaluation
                .as_ref()
                .unwrap()
                .findings
                .iter()
                .any(|finding| {
                    finding.code == "overlay_json_invalid"
                        && finding.path == "templates/additive.json"
                        && finding.message == "managed additive JSON payload is not strict JSON"
                })
        );

        let store_fixture = fixture();
        let root = store_fixture.path().to_path_buf();
        let store_error = inspect_with(store_fixture.path(), "alpha-store", move |canonical| {
            write(
                &root,
                "stores/alpha-store/templates/product.json",
                b"invalid",
            );
            Ok(identity(canonical))
        })
        .expect_err("invalid frozen store JSON blocks");
        assert_eq!(
            store_error
                .evidence()
                .unwrap()
                .overlay_governance
                .evaluation
                .as_ref()
                .unwrap()
                .findings
                .iter()
                .filter(|finding| {
                    finding.code == "store_json_invalid"
                        && finding.path == "templates/product.json"
                        && finding.message == "store data is not strict JSON"
                })
                .count(),
            1,
            "duplicate frozen validation findings must be deduplicated"
        );
    }

    #[cfg(unix)]
    #[test]
    fn nonempty_patch_registry_is_rejected_only_after_git_startup() {
        let fixture = fixture();
        let canonical = fixture.path().canonicalize().expect("canonical fixture");
        write(
            fixture.path(),
            "overlays/patches.json",
            valid_patch_registry(),
        );
        let (_fake, environment, record) = fake_git(&canonical);

        let error = inspect_with(fixture.path(), "alpha-store", move |root| {
            crate::external::git::resolve_repository_with_environment(root, environment)
        })
        .expect_err("unsupported registry blocks");

        assert_eq!(
            fs::read_to_string(record)
                .expect("read unsupported registry Git calls")
                .lines()
                .count(),
            4
        );
        assert_eq!(error.category(), "patch-registry-entry-not-supported");
        assert!(error.evidence().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn empty_patch_registry_still_runs_all_four_git_startup_calls() {
        let fixture = fixture();
        let canonical = fixture.path().canonicalize().expect("canonical fixture");
        let (_fake, environment, record) = fake_git(&canonical);

        inspect_with(fixture.path(), "alpha-store", move |root| {
            crate::external::git::resolve_repository_with_environment(root, environment)
        })
        .expect("empty registry still constructs plan after Git startup");

        assert_eq!(
            fs::read_to_string(record)
                .expect("read empty registry Git calls")
                .lines()
                .count(),
            4
        );
    }

    #[test]
    fn post_git_theme_store_and_selected_overlay_drift_fail_closed() {
        for layer in ["theme", "store", "overlay"] {
            let fixture = fixture();
            let root = fixture.path().to_path_buf();
            let error = inspect_with(fixture.path(), "alpha-store", move |canonical| {
                match layer {
                    "theme" => write(&root, "src/config/settings_schema.json", br#"[{"name":"theme_info","theme_name":"Drifted Theme","theme_author":"Example Author","theme_version":"1.2.3"}]"#),
                    "store" => write(&root, "stores/alpha-store/templates/product.json", br#"{"drifted":true}"#),
                    "overlay" => fs::remove_file(root.join("overlays/assets/additive.js")).expect("remove selected payload"),
                    _ => unreachable!(),
                }
                Ok(identity(canonical))
            });
            if layer == "overlay" {
                let blocked = error.expect_err("missing selected overlay blocks");
                let findings = &blocked
                    .evidence()
                    .unwrap()
                    .overlay_governance
                    .evaluation
                    .as_ref()
                    .unwrap()
                    .findings;
                assert!(
                    findings
                        .iter()
                        .any(|finding| {
                            finding.code == "managed_additive_missing"
                                && finding.message
                                    == "manifest-selected managed additive payload is missing from frozen overlay input"
                        })
                );
            } else {
                let blocked = error.expect_err("post-Git drift must fail closed");
                assert_eq!(
                    blocked.category(),
                    if layer == "theme" {
                        "theme-identity-invalid"
                    } else {
                        "store-layer-invalid"
                    }
                );
                assert!(
                    blocked.evidence().is_some(),
                    "{layer} drift must preserve available partial evidence"
                );
            }
        }
    }

    #[test]
    fn payload_appearing_after_selection_is_not_promoted() {
        let fixture = fixture();
        let root = fixture.path().to_path_buf();
        let plan = inspect_with(fixture.path(), "alpha-store", move |canonical| {
            write(&root, "overlays/assets/late.js", b"late");
            Ok(identity(canonical))
        })
        .expect("late payload is ignored");

        assert!(
            !plan
                .files()
                .iter()
                .any(|file| file.path == "assets/late.js")
        );
        assert!(
            !plan
                .owners()
                .iter()
                .any(|owner| owner.runtime_path == "assets/late.js")
        );
    }

    #[test]
    fn plan_inspection_does_not_create_runtime_or_dist() {
        let fixture = fixture();
        inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect("inspect plan");
        assert!(!fixture.path().join(".runtime").exists());
        assert!(!fixture.path().join("dist").exists());
    }

    #[allow(dead_code)]
    fn _assert_paths_are_owned(_: PathBuf) {}
}
