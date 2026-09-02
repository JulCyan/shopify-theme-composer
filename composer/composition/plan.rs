//! 不可变 composition plan 与失败顺序。

use super::manifest::{IncludeMode, OverlaySelection, select_overlay};
use super::patch_evaluator::{
    FrozenPatchCurrentState, FrozenPathObservation, PatchAssessment, PatchEffectiveState,
    PatchObjectResolver, evaluate_patch_current_state, resolve_patch_authority,
};
use super::patch_registry::{DeclaredState, Patch, Placement};
use super::review_evidence::freeze_patch_review_evidence;
use super::tree::{
    ALLOWED_ROOTS, FrozenFile, HASH_ALGORITHM, TreeKind, freeze_tree, is_store_data_path, root_hash,
};
use crate::evidence::{
    CheckEvidence, EvaluationEvidence, Finding, OverlayGovernance, PatchEvidence, ThemeIdentity,
    canonicalize_findings,
};
use crate::external::git::{
    GitError, GitObjectError, GitObjectResolver, RepositoryIdentity, ResolvedPayloadBlob,
    ResolvedVendorBlob,
};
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompositionPurpose {
    Check,
    Build,
    Dev,
    Deploy,
    RawUpgrade,
    Backfill,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreflightStatus {
    Ready,
    ReviewOnly,
    Blocked,
}

impl PreflightStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::ReviewOnly => "review-only",
            Self::Blocked => "blocked",
        }
    }
}

impl CompositionPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Build => "build",
            Self::Dev => "dev",
            Self::Deploy => "deploy",
            Self::RawUpgrade => "raw-upgrade",
            Self::Backfill => "backfill",
        }
    }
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
    expected_evaluation: EvaluationEvidence,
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

    pub fn expected_evaluation(&self) -> &EvaluationEvidence {
        &self.expected_evaluation
    }

    pub fn preflight_status(&self) -> PreflightStatus {
        if self.expected_evaluation.deliverable {
            PreflightStatus::Ready
        } else {
            PreflightStatus::ReviewOnly
        }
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

struct IdentityOnlyPatchResolver;

impl PatchObjectResolver for IdentityOnlyPatchResolver {
    fn resolve_vendor(
        &mut self,
        _change: &super::patch_registry::PatchChange,
    ) -> Result<ResolvedVendorBlob, GitObjectError> {
        Err(GitObjectError::Unavailable(GitError::new(
            "identity-only plan resolver cannot resolve Git objects",
        )))
    }

    fn resolve_payload(
        &mut self,
        _change: &super::patch_registry::PatchChange,
    ) -> Result<ResolvedPayloadBlob, GitObjectError> {
        Err(GitObjectError::Unavailable(GitError::new(
            "identity-only plan resolver cannot resolve Git objects",
        )))
    }
}

pub fn inspect_composition(root: &Path, store: &str) -> Result<CompositionPlan, PlanError> {
    inspect_composition_for_purpose(root, store, CompositionPurpose::Check)
}

pub fn inspect_composition_for_purpose(
    root: &Path,
    store: &str,
    purpose: CompositionPurpose,
) -> Result<CompositionPlan, PlanError> {
    inspect_composition_with_review_intent(root, store, purpose, None)
}

pub fn inspect_composition_with_review_intent(
    root: &Path,
    store: &str,
    purpose: CompositionPurpose,
    review_intent: Option<&str>,
) -> Result<CompositionPlan, PlanError> {
    inspect_composition_with_patch_resolver_and_intent(
        root,
        store,
        purpose,
        review_intent,
        |canonical_root| {
            let resolver = GitObjectResolver::open(canonical_root, Box::new(|| false))?;
            let identity = resolver.identity().clone();
            Ok((identity, resolver))
        },
    )
}

#[allow(dead_code, reason = "retained identity-only empty-registry test seam")]
pub(crate) fn inspect_composition_with<F>(
    root: &Path,
    store: &str,
    resolver: F,
) -> Result<CompositionPlan, PlanError>
where
    F: FnOnce(&Path) -> Result<RepositoryIdentity, GitError>,
{
    inspect_composition_with_patch_resolver(
        root,
        store,
        CompositionPurpose::Check,
        move |canonical_root| {
            resolver(canonical_root).map(|identity| (identity, IdentityOnlyPatchResolver))
        },
    )
}

pub(crate) fn inspect_composition_with_patch_resolver<R, F>(
    root: &Path,
    store: &str,
    purpose: CompositionPurpose,
    resolver: F,
) -> Result<CompositionPlan, PlanError>
where
    R: PatchObjectResolver,
    F: FnOnce(&Path) -> Result<(RepositoryIdentity, R), GitError>,
{
    inspect_composition_with_patch_resolver_and_intent(root, store, purpose, None, resolver)
}

pub(crate) fn inspect_composition_with_patch_resolver_and_intent<R, F>(
    root: &Path,
    store: &str,
    purpose: CompositionPurpose,
    review_intent: Option<&str>,
    resolver: F,
) -> Result<CompositionPlan, PlanError>
where
    R: PatchObjectResolver,
    F: FnOnce(&Path) -> Result<(RepositoryIdentity, R), GitError>,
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
    let review_intent = normalize_review_intent(purpose, review_intent)?;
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
    let (repository, mut object_resolver) = resolver(&canonical_root).map_err(|error| {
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
    let mut patches = overlay_selection.patch_registry.patches.clone();
    patches.sort_by(|left, right| left.id.cmp(&right.id));
    let review_evidence =
        freeze_patch_review_evidence(&canonical_root, &patches).map_err(|error| {
            let category = "patch-evaluator-unavailable";
            PlanError::with_evidence(category, error.to_string(), partial(category))
        })?;
    let patch_authority = resolve_patch_authority(
        &overlay_selection,
        &review_evidence,
        store,
        &mut object_resolver,
    )
    .map_err(|error| {
        let category = error.category();
        PlanError::with_evidence(category, error.to_string(), partial(category))
    })?;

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
    let source_files = frozen_file_map(&source.files);
    let overlay_files = frozen_file_map(&overlay.files);
    let current = FrozenPatchCurrentState {
        source: frozen_observations(&source.files),
        overlay: frozen_observations(&overlay.files),
        store: frozen_observations(&store_tree.files),
    };
    let patch_evaluation = evaluate_patch_current_state(&patch_authority, &current);
    validate_patch_evaluation_consistency(
        &patches,
        &patch_evaluation.rows,
        &patch_evaluation.payload_snapshots,
        &source_files,
        &overlay_files,
    )
    .map_err(|context| {
        let category = "frozen-input-inconsistent";
        PlanError::with_evidence(category, context, partial(category))
    })?;

    findings.extend(
        patch_evaluation
            .rows
            .iter()
            .flat_map(|row| row.findings.iter().cloned()),
    );
    let source_paths = source_files.keys().cloned().collect::<BTreeSet<_>>();
    let registered_overlay_paths = patches
        .iter()
        .filter(|patch| patch.placement == Placement::OverlayReplacement)
        .flat_map(|patch| patch.changes.iter().map(|change| change.path.clone()))
        .collect::<BTreeSet<_>>();

    for path in &overlay_selection.inventory {
        if !registered_overlay_paths.contains(path) && source_paths.contains(path) {
            findings.push(finding(
                "unregistered_overlay_replacement",
                path,
                "overlay payload intersects vendor source but has no overlay-replacement owner",
            ));
        }
    }
    for path in &overlay_selection.selected {
        if registered_overlay_paths.contains(path) {
            continue;
        }
        let Some(file) = overlay_files.get(path) else {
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
    for file in &patch_evaluation.payload_snapshots {
        if file.path.ends_with(".json") && serde_json::from_slice::<Value>(&file.bytes).is_err() {
            findings.push(finding(
                "overlay_json_invalid",
                &file.path,
                "registered overlay payload is not strict JSON",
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
    canonicalize_findings(&mut findings);

    let inspection_evaluation = evaluation(
        &overlay_selection,
        store,
        purpose,
        &theme_identity,
        &patch_evaluation.rows,
        findings.clone(),
        review_intent.as_deref(),
    );
    let blocked = governance_blocked(&patch_evaluation.rows, &findings, review_intent.is_some());
    if blocked {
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
                evaluation: Some(inspection_evaluation),
                error_code: Some("overlay-governance-blocked".to_owned()),
            },
        );
        return Err(PlanError::with_evidence(
            "overlay-governance-blocked",
            "composition contains blocking governance findings",
            evidence,
        ));
    }
    if review_intent.is_some() && !has_applicable_review_target(&patch_evaluation.rows) {
        return Err(PlanError::new(
            "overlay-review-intent-no-target",
            "overlay review intent requires an applicable review-required patch",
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
        if registered_overlay_paths.contains(path) || source_paths.contains(path) {
            continue;
        }
        if let Some(file) = overlay_files.get(path) {
            let writable = path.ends_with(".json");
            insert_owned_file(
                &mut artifact,
                &mut owners,
                file.clone(),
                OwnerLayer::Overlays,
                "overlays",
                writable,
                (!writable).then_some("non_json_runtime_sync_unsupported"),
            );
        }
    }
    let payload_snapshots = patch_evaluation
        .payload_snapshots
        .iter()
        .map(|file| (file.path.clone(), file.clone()))
        .collect::<BTreeMap<_, _>>();
    let patch_by_id = patches
        .iter()
        .map(|patch| (patch.id.as_str(), patch))
        .collect::<BTreeMap<_, _>>();
    let mut materialized_patch_ids = BTreeSet::new();
    for row in &patch_evaluation.rows {
        if !eligible_registered_patch(row, review_intent.is_some()) {
            continue;
        }
        let patch = patch_by_id.get(row.patch_id.as_str()).ok_or_else(|| {
            let category = "frozen-input-inconsistent";
            PlanError::with_evidence(
                category,
                format!("missing registered patch {}", row.patch_id),
                partial(category),
            )
        })?;
        for change in &patch.changes {
            let file = payload_snapshots.get(&change.path).ok_or_else(|| {
                let category = "frozen-input-inconsistent";
                PlanError::with_evidence(
                    category,
                    format!("missing frozen payload snapshot for {}", change.path),
                    partial(category),
                )
            })?;
            insert_owned_file(
                &mut artifact,
                &mut owners,
                file.clone(),
                OwnerLayer::Overlays,
                "overlays",
                false,
                Some("registered_overlay_requires_review"),
            );
        }
        materialized_patch_ids.insert(row.patch_id.clone());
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
    let mut expected_evaluation = inspection_evaluation.clone();
    expected_evaluation.deliverable = review_intent.is_none();
    expected_evaluation.materialized_root_sha256 = Some(root_sha256.clone());
    for patch in &mut expected_evaluation.patches {
        patch.materialized = materialized_patch_ids.contains(&patch.patch_id);
    }
    let evidence = common_evidence(
        &project,
        &source_root,
        &store_root,
        preliminary_store_json.len(),
        &theme_identity,
        OverlayGovernance {
            schema_version: 1,
            status: if review_intent.is_some() {
                "review-only"
            } else {
                "ready"
            }
            .to_owned(),
            materialization_allowed: true,
            evaluation: Some(inspection_evaluation),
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
        expected_evaluation,
    })
}

fn normalize_review_intent(
    purpose: CompositionPurpose,
    review_intent: Option<&str>,
) -> Result<Option<String>, PlanError> {
    let Some(review_intent) = review_intent.filter(|intent| !intent.is_empty()) else {
        return Ok(None);
    };
    if review_intent.trim().is_empty() {
        return Err(PlanError::new(
            "overlay-review-intent-invalid",
            "overlay review intent must contain non-whitespace text",
        ));
    }
    if !matches!(
        purpose,
        CompositionPurpose::Check | CompositionPurpose::Build | CompositionPurpose::Dev
    ) {
        return Err(PlanError::new(
            "overlay-review-intent-invalid",
            format!(
                "overlay review intent is forbidden for purpose {}",
                purpose.as_str()
            ),
        ));
    }
    Ok(Some(review_intent.to_owned()))
}

fn governance_blocked(
    rows: &[PatchAssessment],
    findings: &[Finding],
    has_review_intent: bool,
) -> bool {
    rows.iter().any(|row| {
        row.effective_state == Some(PatchEffectiveState::Invalid)
            || (!has_review_intent
                && row.declared_state == DeclaredState::Active
                && row.applicable
                && row.effective_state == Some(PatchEffectiveState::ReviewRequired))
    }) || findings.iter().any(|finding| finding.severity == "error")
}

fn eligible_registered_patch(row: &PatchAssessment, has_review_intent: bool) -> bool {
    row.declared_state == DeclaredState::Active
        && row.placement == Placement::OverlayReplacement
        && row.applicable
        && row.selected
        && (row.effective_state == Some(PatchEffectiveState::Ready)
            || (has_review_intent
                && row.effective_state == Some(PatchEffectiveState::ReviewRequired)))
}

fn has_applicable_review_target(rows: &[PatchAssessment]) -> bool {
    rows.iter().any(|row| {
        row.declared_state == DeclaredState::Active
            && row.applicable
            && row.effective_state == Some(PatchEffectiveState::ReviewRequired)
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

fn frozen_file_map(files: &[FrozenFile]) -> BTreeMap<String, FrozenFile> {
    files
        .iter()
        .map(|file| (file.path.clone(), file.clone()))
        .collect()
}

fn frozen_observations(files: &[FrozenFile]) -> BTreeMap<String, FrozenPathObservation> {
    files
        .iter()
        .map(|file| (file.path.clone(), FrozenPathObservation::Safe(file.clone())))
        .collect()
}

fn validate_patch_evaluation_consistency(
    patches: &[Patch],
    rows: &[PatchAssessment],
    snapshots: &[FrozenFile],
    source: &BTreeMap<String, FrozenFile>,
    overlay: &BTreeMap<String, FrozenFile>,
) -> Result<(), String> {
    if rows.len() != patches.len() {
        return Err("patch assessment count differs from frozen registry".to_owned());
    }
    let row_by_id = rows
        .iter()
        .map(|row| (row.patch_id.as_str(), row))
        .collect::<BTreeMap<_, _>>();
    if row_by_id.len() != rows.len() {
        return Err("patch assessment ids are not unique".to_owned());
    }
    let snapshot_by_path = snapshots
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect::<BTreeMap<_, _>>();
    if snapshot_by_path.len() != snapshots.len() {
        return Err("frozen payload snapshot paths are not unique".to_owned());
    }
    let mut expected_snapshot_paths = BTreeSet::new();

    for patch in patches {
        let row = row_by_id
            .get(patch.id.as_str())
            .ok_or_else(|| format!("missing assessment for patch {}", patch.id))?;
        if row.declared_state != patch.declared_state || row.placement != patch.placement {
            return Err(format!(
                "assessment declaration differs for patch {}",
                patch.id
            ));
        }
        let reviewed_vendor = patch
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.old_vendor.sha256.clone()))
            .collect::<BTreeMap<_, _>>();
        let reviewed_payload = patch
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.current_patched.sha256.clone()))
            .collect::<BTreeMap<_, _>>();
        if row.reviewed_vendor_hashes != reviewed_vendor
            || row.reviewed_payload_hashes != reviewed_payload
        {
            return Err(format!(
                "assessment reviewed hashes differ for patch {}",
                patch.id
            ));
        }

        let mut current_vendor = BTreeMap::new();
        let mut current_payload = BTreeMap::new();
        for change in &patch.changes {
            match (patch.declared_state, patch.placement) {
                (DeclaredState::Active, Placement::OverlayReplacement) => {
                    if let Some(file) = source.get(&change.path) {
                        current_vendor.insert(change.path.clone(), file.sha256());
                    }
                    if let Some(file) = overlay.get(&change.path) {
                        current_payload.insert(change.path.clone(), file.sha256());
                        expected_snapshot_paths.insert(change.path.clone());
                        if snapshot_by_path.get(change.path.as_str()).copied() != Some(file) {
                            return Err(format!(
                                "frozen payload snapshot differs from overlay for {}",
                                change.path
                            ));
                        }
                    }
                }
                (DeclaredState::Retired, Placement::OverlayReplacement) => {
                    if let Some(file) = overlay.get(&change.path) {
                        current_payload.insert(change.path.clone(), file.sha256());
                        expected_snapshot_paths.insert(change.path.clone());
                        if snapshot_by_path.get(change.path.as_str()).copied() != Some(file) {
                            return Err(format!(
                                "retired payload snapshot differs from overlay for {}",
                                change.path
                            ));
                        }
                    }
                }
                (DeclaredState::Active, Placement::DirectSrc) => {
                    if let Some(file) = source.get(&change.path) {
                        current_payload.insert(change.path.clone(), file.sha256());
                    }
                }
                (DeclaredState::Retired, Placement::DirectSrc) => {}
            }
        }
        if row.current_vendor_hashes != current_vendor
            || row.current_payload_hashes != current_payload
        {
            return Err(format!(
                "assessment current hashes differ for patch {}",
                patch.id
            ));
        }
    }

    if snapshot_by_path.keys().copied().collect::<BTreeSet<_>>()
        != expected_snapshot_paths
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>()
    {
        return Err("frozen payload snapshot inventory differs from assessments".to_owned());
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

fn evaluation(
    selection: &OverlaySelection,
    store: &str,
    purpose: CompositionPurpose,
    identity: &ThemeIdentity,
    rows: &[PatchAssessment],
    findings: Vec<Finding>,
    review_intent: Option<&str>,
) -> EvaluationEvidence {
    EvaluationEvidence {
        schema_version: 2,
        store: store.to_owned(),
        purpose: purpose.as_str().to_owned(),
        manifest_schema_version: selection.manifest.version,
        manifest_id: selection.manifest.id.clone(),
        include_mode: match selection.manifest.include_mode {
            IncludeMode::All => "all",
            IncludeMode::Selected => "selected",
        }
        .to_owned(),
        registry_schema_version: selection.patch_registry.version,
        theme_identity: identity.clone(),
        review_intent: review_intent.map(str::to_owned),
        selected_files: selection.selected.clone(),
        excluded_files: selection.excluded.clone(),
        scope_excluded_files: selection.scope_excluded.clone(),
        patches: rows.iter().map(patch_evidence).collect(),
        findings,
        deliverable: false,
        materialized_root_hash_algorithm: HASH_ALGORITHM.to_owned(),
        materialized_root_sha256: None,
    }
}

fn patch_evidence(row: &PatchAssessment) -> PatchEvidence {
    PatchEvidence {
        patch_id: row.patch_id.clone(),
        declared_state: match row.declared_state {
            DeclaredState::Active => "active",
            DeclaredState::Retired => "retired",
        }
        .to_owned(),
        placement: Some(
            match row.placement {
                Placement::OverlayReplacement => "overlay-replacement",
                Placement::DirectSrc => "direct-src",
            }
            .to_owned(),
        ),
        effective_state: row.effective_state.map(|state| {
            match state {
                PatchEffectiveState::Invalid => "invalid",
                PatchEffectiveState::ReviewRequired => "review-required",
                PatchEffectiveState::Ready => "ready",
            }
            .to_owned()
        }),
        applicable: row.applicable,
        selected: row.selected,
        materialized: false,
        reviewed_vendor_hashes: row.reviewed_vendor_hashes.clone(),
        current_vendor_hashes: row.current_vendor_hashes.clone(),
        reviewed_payload_hashes: row.reviewed_payload_hashes.clone(),
        current_payload_hashes: row.current_payload_hashes.clone(),
        findings: row.findings.clone(),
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
pub(crate) mod tests {
    use super::*;
    use crate::external::git::GitError;
    use std::cell::{Cell, RefCell};
    use std::ffi::OsString;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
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

    pub(crate) fn preliminary_valid_fixture() -> tempfile::TempDir {
        fixture()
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

    #[derive(Clone)]
    struct ReplacementSpec {
        id: String,
        path: String,
        declared_state: &'static str,
        placement: &'static str,
        stores: Vec<String>,
        all_stores: bool,
        vendor_bytes: Vec<u8>,
        reviewed_payload_bytes: Vec<u8>,
        source_bytes: Option<Vec<u8>>,
        overlay_bytes: Option<Vec<u8>>,
        overlay_mode: u32,
        evidence_present: bool,
    }

    impl ReplacementSpec {
        fn ready(path: &str) -> Self {
            let vendor_bytes = br#"{"layer":"vendor"}"#.to_vec();
            let reviewed_payload_bytes = br#"{"layer":"patch"}"#.to_vec();
            Self {
                id: "foundation-review".to_owned(),
                path: path.to_owned(),
                declared_state: "active",
                placement: "overlay-replacement",
                stores: Vec::new(),
                all_stores: true,
                source_bytes: Some(vendor_bytes.clone()),
                overlay_bytes: Some(reviewed_payload_bytes.clone()),
                vendor_bytes,
                reviewed_payload_bytes,
                overlay_mode: 0o644,
                evidence_present: true,
            }
        }
    }

    #[derive(Clone, Copy)]
    enum ObjectFailure {
        Locator,
        Unavailable,
    }

    struct RecordingObjectResolver {
        calls: Rc<RefCell<Vec<String>>>,
        vendor_bytes: BTreeMap<String, Vec<u8>>,
        payload_bytes: BTreeMap<String, Vec<u8>>,
        failures: BTreeMap<String, ObjectFailure>,
    }

    impl RecordingObjectResolver {
        fn from_spec(spec: &ReplacementSpec) -> (Self, Rc<RefCell<Vec<String>>>) {
            Self::from_specs(std::slice::from_ref(spec))
        }

        fn from_specs(specs: &[ReplacementSpec]) -> (Self, Rc<RefCell<Vec<String>>>) {
            let calls = Rc::new(RefCell::new(Vec::new()));
            (
                Self {
                    calls: Rc::clone(&calls),
                    vendor_bytes: specs
                        .iter()
                        .map(|spec| (spec.path.clone(), spec.vendor_bytes.clone()))
                        .collect(),
                    payload_bytes: specs
                        .iter()
                        .map(|spec| (spec.path.clone(), spec.reviewed_payload_bytes.clone()))
                        .collect(),
                    failures: BTreeMap::new(),
                },
                calls,
            )
        }

        fn fail(mut self, call: &str, failure: ObjectFailure) -> Self {
            self.failures.insert(call.to_owned(), failure);
            self
        }

        fn failure(&self, call: &str) -> Option<GitObjectError> {
            match self.failures.get(call) {
                Some(ObjectFailure::Locator) => Some(GitObjectError::LocatorInvalid {
                    context: "synthetic locator failure".to_owned(),
                }),
                Some(ObjectFailure::Unavailable) => Some(GitObjectError::Unavailable(
                    GitError::new("synthetic object resolver unavailable"),
                )),
                None => None,
            }
        }
    }

    impl PatchObjectResolver for RecordingObjectResolver {
        fn resolve_vendor(
            &mut self,
            change: &super::super::patch_registry::PatchChange,
        ) -> Result<ResolvedVendorBlob, GitObjectError> {
            let call = format!("vendor:{}", change.path);
            self.calls.borrow_mut().push(call.clone());
            if let Some(error) = self.failure(&call) {
                return Err(error);
            }
            let bytes = self
                .vendor_bytes
                .get(&change.path)
                .cloned()
                .expect("synthetic vendor bytes");
            Ok(ResolvedVendorBlob {
                object_id: "3333333333333333333333333333333333333333".to_owned(),
                mode: "100644".to_owned(),
                sha256: hex_digest(&bytes),
                bytes,
            })
        }

        fn resolve_payload(
            &mut self,
            change: &super::super::patch_registry::PatchChange,
        ) -> Result<ResolvedPayloadBlob, GitObjectError> {
            let call = format!("payload:{}", change.path);
            self.calls.borrow_mut().push(call.clone());
            if let Some(error) = self.failure(&call) {
                return Err(error);
            }
            let bytes = self
                .payload_bytes
                .get(&change.path)
                .cloned()
                .expect("synthetic payload bytes");
            Ok(ResolvedPayloadBlob {
                object_id: change.current_patched.locator.object_id.clone(),
                sha256: hex_digest(&bytes),
                bytes,
            })
        }
    }

    fn install_replacement(root: &Path, spec: &ReplacementSpec) {
        if let Some(bytes) = &spec.source_bytes {
            write(root, &format!("src/{}", spec.path), bytes);
        }
        if let Some(bytes) = &spec.overlay_bytes {
            let relative = format!("overlays/{}", spec.path);
            write(root, &relative, bytes);
            #[cfg(unix)]
            fs::set_permissions(
                root.join(relative),
                fs::Permissions::from_mode(spec.overlay_mode),
            )
            .expect("set overlay fixture mode");
        }

        let nested_path = format!("specs/reviews/{}-validation.txt", spec.id);
        let nested_bytes = b"neutral validation\n";
        write(root, &nested_path, nested_bytes);
        let vendor_hashes = BTreeMap::from([(spec.path.clone(), hex_digest(&spec.vendor_bytes))]);
        let payload_hashes =
            BTreeMap::from([(spec.path.clone(), hex_digest(&spec.reviewed_payload_bytes))]);
        let payload_locators = BTreeMap::from([(
            spec.path.clone(),
            serde_json::json!({
                "kind": "git-blob",
                "objectId": "2222222222222222222222222222222222222222"
            }),
        )]);
        let artifact = serde_json::json!({
            "schemaVersion": 2,
            "patchId": spec.id,
            "result": "approved",
            "reviewedVendorHashes": vendor_hashes,
            "reviewedPayloadLocators": payload_locators,
            "reviewedPayloadHashes": payload_hashes,
            "validations": [{
                "kind": "test",
                "evidence": {
                    "path": nested_path,
                    "sha256": hex_digest(nested_bytes)
                },
                "result": "pass"
            }],
            "reviewer": "neutral-reviewer",
            "reviewedAt": "2026-01-02T03:04:05Z"
        });
        let mut artifact_bytes = serde_json::to_vec(&artifact).expect("serialize review fixture");
        artifact_bytes.push(b'\n');
        let artifact_path = format!("ops/reviews/{}.json", spec.id);
        if spec.evidence_present {
            write(root, &artifact_path, &artifact_bytes);
        }

        let registry = serde_json::json!({
            "version": 2,
            "patches": [{
                "id": spec.id,
                "declaredState": spec.declared_state,
                "placement": spec.placement,
                "scope": {
                    "stores": spec.stores,
                    "allStores": spec.all_stores
                },
                "reason": "preserve neutral reviewed behavior",
                "risk": "low",
                "changes": [{
                    "path": spec.path,
                    "oldVendor": {
                        "locator": {
                            "kind": "git-object",
                            "revision": "1111111111111111111111111111111111111111",
                            "treePath": format!("src/{}", spec.path)
                        },
                        "sha256": hex_digest(&spec.vendor_bytes)
                    },
                    "currentPatched": {
                        "locator": {
                            "kind": "git-blob",
                            "objectId": "2222222222222222222222222222222222222222"
                        },
                        "sha256": hex_digest(&spec.reviewed_payload_bytes)
                    }
                }],
                "validationEvidence": [{
                    "path": artifact_path,
                    "sha256": hex_digest(&artifact_bytes)
                }],
                "exitCondition": "remove after neutral parity"
            }]
        });
        write(
            root,
            "overlays/patches.json",
            &serde_json::to_vec(&registry).expect("serialize registry fixture"),
        );
    }

    fn install_replacements(root: &Path, specs: &[ReplacementSpec]) {
        let mut patches = Vec::new();
        for spec in specs {
            install_replacement(root, spec);
            let registry = serde_json::from_slice::<Value>(
                &fs::read(root.join("overlays/patches.json")).expect("read patch fixture"),
            )
            .expect("parse patch fixture");
            patches.push(registry["patches"][0].clone());
        }
        write(
            root,
            "overlays/patches.json",
            &serde_json::to_vec(&serde_json::json!({
                "version": 2,
                "patches": patches
            }))
            .expect("serialize multi-patch fixture"),
        );
    }

    fn inspect_with_object_resolver(
        root: &Path,
        store: &str,
        purpose: CompositionPurpose,
        resolver: RecordingObjectResolver,
    ) -> Result<CompositionPlan, PlanError> {
        inspect_composition_with_patch_resolver(root, store, purpose, move |canonical_root| {
            Ok((identity(canonical_root), resolver))
        })
    }

    fn inspection_evaluation(plan: &CompositionPlan) -> &EvaluationEvidence {
        plan.evidence()
            .overlay_governance
            .evaluation
            .as_ref()
            .expect("plan inspection evaluation")
    }

    pub(crate) fn review_only_plan_fixture() -> (tempfile::TempDir, CompositionPlan) {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/reviewed.json");
        spec.source_bytes = Some(br#"{"layer":"current-vendor-drift"}"#.to_vec());
        spec.overlay_bytes = Some(br#"{"layer":"current-overlay-drift"}"#.to_vec());
        spec.overlay_mode = 0o755;
        install_replacement(fixture.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let plan = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some("review current drift locally"),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect("construct shared review-only plan fixture");
        (fixture, plan)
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

    #[cfg(unix)]
    fn fake_object_git(
        project_root: &Path,
        spec: &ReplacementSpec,
    ) -> (tempfile::TempDir, Vec<(OsString, OsString)>, PathBuf) {
        let fixture = tempfile::tempdir().expect("create object-capable fake Git");
        let bin = fixture.path().join("bin");
        let git_dir = fixture.path().join("git-dir");
        let common_dir = fixture.path().join("common-dir");
        fs::create_dir(&bin).expect("create object fake bin");
        fs::create_dir(&git_dir).expect("create object fake git dir");
        fs::create_dir(&common_dir).expect("create object fake common dir");
        let vendor = fixture.path().join("vendor-bytes");
        let payload = fixture.path().join("payload-bytes");
        fs::write(&vendor, &spec.vendor_bytes).expect("write fake vendor bytes");
        fs::write(&payload, &spec.reviewed_payload_bytes).expect("write fake payload bytes");
        let executable = bin.join("git");
        fs::write(
            &executable,
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_GIT_RECORD"
case "$*" in
  *--show-toplevel) printf '%s\n' "$FAKE_PROJECT_ROOT" ;;
  *--absolute-git-dir) printf '%s\n' "$FAKE_GIT_DIR" ;;
  *--git-common-dir) printf '%s\n' "$FAKE_COMMON_DIR" ;;
  *--show-object-format=storage) printf 'sha1\n' ;;
  *"cat-file -t 1111111111111111111111111111111111111111") printf 'commit\n' ;;
  *"ls-tree -z --full-tree 1111111111111111111111111111111111111111 -- "*) printf '100644 blob 3333333333333333333333333333333333333333\t%s\000' "$FAKE_TREE_PATH" ;;
  *"cat-file blob 3333333333333333333333333333333333333333") /bin/cat "$FAKE_VENDOR_FILE" ;;
  *"cat-file -t 2222222222222222222222222222222222222222") printf 'blob\n' ;;
  *"cat-file blob 2222222222222222222222222222222222222222") /bin/cat "$FAKE_PAYLOAD_FILE" ;;
  *) exit 91 ;;
esac
"#,
        )
        .expect("write object-capable fake Git");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make object fake Git executable");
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
                    .expect("canonical object fake git dir")
                    .into_os_string(),
            ),
            (
                "FAKE_COMMON_DIR".into(),
                common_dir
                    .canonicalize()
                    .expect("canonical object fake common dir")
                    .into_os_string(),
            ),
            ("FAKE_TREE_PATH".into(), format!("src/{}", spec.path).into()),
            ("FAKE_VENDOR_FILE".into(), vendor.into_os_string()),
            ("FAKE_PAYLOAD_FILE".into(), payload.into_os_string()),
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
    fn nonempty_patch_registry_reaches_object_resolution_instead_of_temporary_rejection() {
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
        .expect_err("identity-only seam must fail closed for object resolution");

        assert_eq!(
            fs::read_to_string(record)
                .expect("read unsupported registry Git calls")
                .lines()
                .count(),
            4
        );
        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert!(error.evidence().is_some());
    }

    #[test]
    fn ready_plan_keeps_distinct_inspection_and_expected_evaluation_views() {
        let fixture = fixture();
        let plan = inspect_with(fixture.path(), "alpha-store", |root| Ok(identity(root)))
            .expect("construct ready plan");
        let inspection = plan
            .evidence()
            .overlay_governance
            .evaluation
            .as_ref()
            .expect("inspection evaluation");
        let expected = plan.expected_evaluation();

        assert!(!inspection.deliverable);
        assert_eq!(inspection.materialized_root_sha256, None);
        assert!(expected.deliverable);
        assert_eq!(
            expected.materialized_root_sha256.as_deref(),
            Some(plan.root_sha256())
        );
        assert_ne!(inspection, expected);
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

    #[cfg(unix)]
    #[test]
    fn real_plan_git_adapter_keeps_four_startup_three_vendor_two_payload_order() {
        let fixture = fixture();
        let spec = ReplacementSpec::ready("templates/adapter.json");
        install_replacement(fixture.path(), &spec);
        let canonical = fixture.path().canonicalize().expect("canonical fixture");
        let (_fake, environment, record) = fake_object_git(&canonical, &spec);

        let plan = inspect_composition_with_patch_resolver(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Check,
            move |root| {
                let resolver =
                    GitObjectResolver::with_environment(root, environment, Box::new(|| false))?;
                Ok((resolver.identity().clone(), resolver))
            },
        )
        .expect("real Git adapter replacement plan");

        assert!(plan.expected_evaluation().patches[0].materialized);
        let calls = fs::read_to_string(record).expect("read object adapter calls");
        let calls = calls.lines().collect::<Vec<_>>();
        assert_eq!(calls.len(), 9);
        assert!(calls[0].ends_with("rev-parse --show-toplevel"));
        assert!(calls[1].ends_with("rev-parse --absolute-git-dir"));
        assert!(calls[2].ends_with("rev-parse --path-format=absolute --git-common-dir"));
        assert!(calls[3].ends_with("rev-parse --show-object-format=storage"));
        assert!(calls[4].ends_with("cat-file -t 1111111111111111111111111111111111111111"));
        assert!(calls[5].ends_with(&format!(
            "ls-tree -z --full-tree 1111111111111111111111111111111111111111 -- src/{}",
            spec.path
        )));
        assert!(calls[6].ends_with("cat-file blob 3333333333333333333333333333333333333333"));
        assert!(calls[7].ends_with("cat-file -t 2222222222222222222222222222222222222222"));
        assert!(calls[8].ends_with("cat-file blob 2222222222222222222222222222222222222222"));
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

    #[test]
    fn selected_ready_replacement_uses_current_snapshot_mode_owner_and_two_views() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/replacement.json");
        spec.overlay_mode = 0o755;
        install_replacement(fixture.path(), &spec);
        let (resolver, calls) = RecordingObjectResolver::from_spec(&spec);

        let plan = inspect_with_object_resolver(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect("ready registered replacement plan");

        assert_eq!(
            calls.borrow().as_slice(),
            [
                "vendor:templates/replacement.json",
                "payload:templates/replacement.json"
            ]
        );
        let file = plan
            .files()
            .iter()
            .find(|file| file.path == spec.path)
            .expect("registered payload in artifact");
        assert_eq!(file.bytes, spec.overlay_bytes.clone().unwrap());
        assert_eq!(file.mode, 0o100755);
        let owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == spec.path)
            .expect("registered overlay owner");
        assert_eq!(owner.layer, OwnerLayer::Overlays);
        assert_eq!(owner.source_path, "overlays/templates/replacement.json");
        assert_eq!(owner.source_sha256, hex_digest(&file.bytes));
        assert_eq!(owner.source_mode, 0o100755);
        assert!(!owner.runtime_sync_writable);
        assert_eq!(
            owner.blocked_reason.as_deref(),
            Some("registered_overlay_requires_review")
        );

        let inspection = inspection_evaluation(&plan);
        assert_eq!(inspection.schema_version, 2);
        assert_eq!(inspection.purpose, "check");
        assert!(!inspection.deliverable);
        assert_eq!(inspection.materialized_root_sha256, None);
        assert_eq!(inspection.patches.len(), 1);
        assert_eq!(inspection.patches[0].patch_id, spec.id);
        assert_eq!(inspection.patches[0].declared_state, "active");
        assert_eq!(
            inspection.patches[0].placement.as_deref(),
            Some("overlay-replacement")
        );
        assert_eq!(
            inspection.patches[0].effective_state.as_deref(),
            Some("ready")
        );
        assert!(inspection.patches[0].applicable);
        assert!(inspection.patches[0].selected);
        assert!(!inspection.patches[0].materialized);
        assert!(inspection.patches[0].findings.is_empty());
        assert!(inspection.findings.is_empty());

        let pretty = crate::evidence::to_pretty_json(plan.evidence())
            .expect("serialize actual plan inspection");
        assert!(pretty.ends_with("}\n"));
        assert!(!pretty.ends_with("\n\n"));
        assert!(!pretty.contains("owners"));
        assert!(!pretty.contains("repository_hygiene"));
        let pretty_value: Value =
            serde_json::from_str(&pretty).expect("parse actual plan evidence");
        assert_eq!(
            pretty_value["overlay_governance"]["evaluation"]["schemaVersion"],
            2
        );

        let expected = plan.expected_evaluation();
        assert!(expected.deliverable);
        assert_eq!(
            expected.materialized_root_sha256.as_deref(),
            Some(plan.root_sha256())
        );
        assert!(expected.patches[0].materialized);
        assert_eq!(root_hash(plan.files()).unwrap(), plan.root_sha256());
        assert!(
            plan.owners()
                .windows(2)
                .all(|pair| pair[0].runtime_path < pair[1].runtime_path)
        );
        assert_eq!(
            expected.patches[0]
                .current_payload_hashes
                .get(&spec.path)
                .map(String::as_str),
            Some(hex_digest(&file.bytes).as_str())
        );

        let files = plan.files().to_vec();
        let owners = plan.owners().to_vec();
        let inspection = inspection.clone();
        let expected = expected.clone();
        write(
            fixture.path(),
            "src/templates/replacement.json",
            b"mutated source",
        );
        write(
            fixture.path(),
            "overlays/templates/replacement.json",
            b"mutated overlay",
        );
        write(
            fixture.path(),
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        assert_eq!(plan.files(), files);
        assert_eq!(plan.owners(), owners);
        assert_eq!(inspection_evaluation(&plan), &inspection);
        assert_eq!(plan.expected_evaluation(), &expected);
    }

    #[test]
    fn frozen_input_consistency_rejects_snapshot_mode_or_hash_map_disagreement() {
        let registry = super::super::patch_registry::parse(valid_patch_registry())
            .expect("parse synthetic patch registry");
        let patch = registry.patches.into_iter().next().expect("one patch");
        let path = patch.changes[0].path.clone();
        let source_file = FrozenFile {
            path: path.clone(),
            bytes: b"current source".to_vec(),
            mode: 0o100644,
        };
        let overlay_file = FrozenFile {
            path: path.clone(),
            bytes: b"current overlay".to_vec(),
            mode: 0o100755,
        };
        let row = PatchAssessment {
            patch_id: patch.id.clone(),
            declared_state: patch.declared_state,
            placement: patch.placement,
            effective_state: Some(PatchEffectiveState::Ready),
            applicable: true,
            selected: true,
            reviewed_vendor_hashes: BTreeMap::from([(
                path.clone(),
                patch.changes[0].old_vendor.sha256.clone(),
            )]),
            current_vendor_hashes: BTreeMap::from([(path.clone(), source_file.sha256())]),
            reviewed_payload_hashes: BTreeMap::from([(
                path.clone(),
                patch.changes[0].current_patched.sha256.clone(),
            )]),
            current_payload_hashes: BTreeMap::from([(path.clone(), overlay_file.sha256())]),
            findings: Vec::new(),
        };
        let source = BTreeMap::from([(path.clone(), source_file)]);
        let overlay = BTreeMap::from([(path.clone(), overlay_file.clone())]);

        assert_eq!(
            validate_patch_evaluation_consistency(
                std::slice::from_ref(&patch),
                std::slice::from_ref(&row),
                std::slice::from_ref(&overlay_file),
                &source,
                &overlay,
            ),
            Ok(())
        );

        let mut wrong_mode = overlay_file.clone();
        wrong_mode.mode = 0o100644;
        assert_eq!(
            validate_patch_evaluation_consistency(
                std::slice::from_ref(&patch),
                std::slice::from_ref(&row),
                std::slice::from_ref(&wrong_mode),
                &source,
                &overlay,
            ),
            Err(format!(
                "frozen payload snapshot differs from overlay for {path}"
            ))
        );

        let mut wrong_hashes = row;
        wrong_hashes
            .current_payload_hashes
            .insert(path, "different".to_owned());
        assert!(
            validate_patch_evaluation_consistency(
                std::slice::from_ref(&patch),
                std::slice::from_ref(&wrong_hashes),
                std::slice::from_ref(&overlay_file),
                &source,
                &overlay,
            )
            .expect_err("mismatched current hash map")
            .starts_with("assessment current hashes differ for patch ")
        );
    }

    #[test]
    fn store_json_overrides_eligible_patch_without_clearing_patch_materialized() {
        let fixture = fixture();
        let spec = ReplacementSpec::ready("templates/product.json");
        install_replacement(fixture.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);

        let plan = inspect_with_object_resolver(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            resolver,
        )
        .expect("store override plan");

        let file = plan
            .files()
            .iter()
            .find(|file| file.path == spec.path)
            .expect("final store file");
        assert_eq!(file.bytes, br#"{"layer":"store"}"#);
        let owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == spec.path)
            .expect("final store owner");
        assert_eq!(owner.layer, OwnerLayer::Stores);
        assert_eq!(
            owner.source_path,
            "stores/alpha-store/templates/product.json"
        );
        assert!(owner.runtime_sync_writable);
        assert_eq!(inspection_evaluation(&plan).purpose, "build");
        assert_eq!(plan.expected_evaluation().purpose, "build");
        assert!(plan.expected_evaluation().patches[0].materialized);
    }

    #[test]
    fn no_intent_gate_distinguishes_applicable_review_from_nonapplicable_warning_and_invalid() {
        let applicable = fixture();
        let mut spec = ReplacementSpec::ready("templates/applicable.json");
        spec.source_bytes = None;
        install_replacement(applicable.path(), &spec);
        write(
            applicable.path(),
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"selected","includes":["assets/additive.js"],"excludes":[],"stores":[],"allStores":true}"#,
        );
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let error = inspect_with_object_resolver(
            applicable.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect_err("applicable review-required blocks without intent");
        assert_eq!(error.category(), "overlay-governance-blocked");
        let blocked = error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap();
        assert_eq!(
            blocked.patches[0].effective_state.as_deref(),
            Some("review-required")
        );
        assert!(blocked.patches[0].applicable);
        assert!(!blocked.patches[0].selected);
        assert!(!blocked.patches[0].materialized);
        assert!(!blocked.deliverable);
        assert_eq!(blocked.materialized_root_sha256, None);

        let nonapplicable = fixture();
        let mut spec = ReplacementSpec::ready("templates/nonapplicable.json");
        spec.source_bytes = None;
        spec.all_stores = false;
        spec.stores = vec!["beta-store".to_owned()];
        install_replacement(nonapplicable.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let plan = inspect_with_object_resolver(
            nonapplicable.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect("nonapplicable warning does not block");
        let row = &inspection_evaluation(&plan).patches[0];
        assert_eq!(row.effective_state.as_deref(), Some("review-required"));
        assert!(!row.applicable);
        assert!(!row.materialized);
        assert!(!plan.expected_evaluation().patches[0].materialized);
        assert!(plan.files().iter().all(|file| file.path != spec.path));

        let invalid = fixture();
        let mut spec = ReplacementSpec::ready("templates/nonapplicable-invalid.json");
        spec.overlay_bytes = None;
        spec.all_stores = false;
        spec.stores = vec!["beta-store".to_owned()];
        install_replacement(invalid.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let error = inspect_with_object_resolver(
            invalid.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect_err("nonapplicable invalid still blocks");
        let row = &error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap()
            .patches[0];
        assert_eq!(row.effective_state.as_deref(), Some("invalid"));
        assert!(!row.applicable);
        assert!(!row.materialized);
    }

    #[test]
    fn selected_review_required_intent_produces_owned_review_only_two_views() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/reviewed.json");
        let current_vendor = br#"{"layer":"current-vendor-drift"}"#.to_vec();
        let current_overlay = br#"{"layer":"current-overlay-drift"}"#.to_vec();
        spec.source_bytes = Some(current_vendor.clone());
        spec.overlay_bytes = Some(current_overlay.clone());
        spec.overlay_mode = 0o755;
        install_replacement(fixture.path(), &spec);
        let (resolver, calls) = RecordingObjectResolver::from_spec(&spec);
        let intent = "  inspect current drift locally  ";

        let plan = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some(intent),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect("valid local intent authorizes a review-only plan");

        assert_eq!(
            calls.borrow().as_slice(),
            [
                "vendor:templates/reviewed.json",
                "payload:templates/reviewed.json"
            ]
        );
        assert_eq!(plan.preflight_status(), PreflightStatus::ReviewOnly);
        assert_eq!(plan.preflight_status().as_str(), "review-only");
        assert_eq!(plan.evidence().overlay_governance.status, "review-only");
        assert!(plan.evidence().overlay_governance.materialization_allowed);

        let inspection = inspection_evaluation(&plan);
        assert_eq!(inspection.review_intent.as_deref(), Some(intent));
        assert!(!inspection.deliverable);
        assert_eq!(inspection.materialized_root_sha256, None);
        assert_eq!(
            inspection.patches[0].effective_state.as_deref(),
            Some("review-required")
        );
        assert!(!inspection.patches[0].materialized);

        let expected = plan.expected_evaluation();
        assert_eq!(expected.review_intent.as_deref(), Some(intent));
        assert!(!expected.deliverable);
        assert_eq!(
            expected.materialized_root_sha256.as_deref(),
            Some(plan.root_sha256())
        );
        assert!(expected.patches[0].materialized);

        let compact = crate::evidence::evaluation_to_compact_json(expected)
            .expect("serialize review-only expected evaluation");
        assert!(compact.ends_with('\n'));
        assert!(!compact.ends_with("\n\n"));
        let compact_wire: Value =
            serde_json::from_str(&compact).expect("parse compact review-only evaluation");
        assert_eq!(compact_wire["reviewIntent"], intent);
        assert_eq!(compact_wire["deliverable"], false);
        assert_eq!(compact_wire["materializedRootSha256"], plan.root_sha256());

        let pretty = crate::evidence::to_pretty_json(plan.evidence())
            .expect("serialize outer review-only evidence");
        assert!(pretty.ends_with('\n'));
        assert!(!pretty.ends_with("\n\n"));
        let pretty_wire: Value =
            serde_json::from_str(&pretty).expect("parse outer review-only evidence");
        assert_eq!(
            pretty_wire["overlay_governance"]["evaluation"]["reviewIntent"],
            intent
        );
        assert_eq!(
            pretty_wire["overlay_governance"]["evaluation"]["deliverable"],
            false
        );
        assert_eq!(
            pretty_wire["overlay_governance"]["evaluation"]["materializedRootSha256"],
            Value::Null
        );

        let file = plan
            .files()
            .iter()
            .find(|file| file.path == spec.path)
            .expect("selected review payload is in the virtual artifact");
        assert_eq!(file.bytes, current_overlay);
        assert_ne!(
            file.bytes, spec.reviewed_payload_bytes,
            "review intent materializes the current frozen overlay, not the reviewed Git payload"
        );
        assert_eq!(file.mode, 0o100755);
        let owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == spec.path)
            .expect("selected review payload owner");
        assert_eq!(owner.layer, OwnerLayer::Overlays);
        assert_eq!(owner.source_path, "overlays/templates/reviewed.json");
        assert_eq!(owner.source_sha256, file.sha256());
        assert_eq!(owner.source_mode, 0o100755);
        assert!(!owner.runtime_sync_writable);
        assert_eq!(
            owner.blocked_reason.as_deref(),
            Some("registered_overlay_requires_review")
        );

        let files = plan.files().to_vec();
        let owners = plan.owners().to_vec();
        let inspection = inspection.clone();
        let expected = expected.clone();
        write(
            fixture.path(),
            "src/templates/reviewed.json",
            br#"{"mutated":"source"}"#,
        );
        write(
            fixture.path(),
            "overlays/templates/reviewed.json",
            br#"{"mutated":"overlay"}"#,
        );
        write(
            fixture.path(),
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        assert_eq!(plan.files(), files);
        assert_eq!(plan.owners(), owners);
        assert_eq!(inspection_evaluation(&plan), &inspection);
        assert_eq!(plan.expected_evaluation(), &expected);
    }

    #[test]
    fn intent_validation_precedes_manifest_and_resolver_startup() {
        for (purpose, intent, expected_context) in [
            (
                CompositionPurpose::Build,
                " \t\n",
                "overlay review intent must contain non-whitespace text",
            ),
            (
                CompositionPurpose::Deploy,
                "inspect locally",
                "overlay review intent is forbidden for purpose deploy",
            ),
        ] {
            let fixture = fixture();
            write(fixture.path(), "overlays/manifest.json", b"invalid");
            let calls = Rc::new(Cell::new(0));
            let observed = Rc::clone(&calls);

            let error = inspect_composition_with_patch_resolver_and_intent(
                fixture.path(),
                "alpha-store",
                purpose,
                Some(intent),
                move |canonical_root| {
                    observed.set(observed.get() + 1);
                    Ok((identity(canonical_root), IdentityOnlyPatchResolver))
                },
            )
            .expect_err("invalid intent must win before manifest and Git");

            assert_eq!(error.category(), "overlay-review-intent-invalid");
            assert!(error.to_string().contains(expected_context));
            assert_eq!(calls.get(), 0);
            assert!(!fixture.path().join(".runtime").exists());
            assert!(!fixture.path().join("dist").exists());
        }
    }

    #[test]
    fn project_store_and_preliminary_failures_precede_invalid_review_intent() {
        for (store, purpose, intent) in [
            ("gamma-store", CompositionPurpose::Build, " \t\n"),
            ("../unsafe", CompositionPurpose::Build, " \t\n"),
        ] {
            let fixture = fixture();
            let calls = Rc::new(Cell::new(0));
            let observed = Rc::clone(&calls);

            let error = inspect_composition_with_patch_resolver_and_intent(
                fixture.path(),
                store,
                purpose,
                Some(intent),
                move |_| -> Result<(RepositoryIdentity, IdentityOnlyPatchResolver), GitError> {
                    observed.set(observed.get() + 1);
                    unreachable!("invalid store must prevent Git startup")
                },
            )
            .expect_err("store validation must precede invalid review intent");

            assert_eq!(error.category(), "store-registry-invalid", "store={store}");
            assert_eq!(calls.get(), 0, "store={store}");
            assert!(!fixture.path().join(".runtime").exists(), "store={store}");
            assert!(!fixture.path().join("dist").exists(), "store={store}");
        }

        for (fault, purpose, intent, expected_category) in [
            (
                "theme",
                CompositionPurpose::Build,
                " \t\n",
                "theme-identity-invalid",
            ),
            (
                "source",
                CompositionPurpose::Deploy,
                "inspect non-local source fault",
                "source-layer-invalid",
            ),
            (
                "store",
                CompositionPurpose::Build,
                " \t\n",
                "store-layer-invalid",
            ),
            (
                "store-json",
                CompositionPurpose::Deploy,
                "inspect non-local store JSON fault",
                "store-json-invalid",
            ),
        ] {
            let fixture = fixture();
            match fault {
                "theme" => write(fixture.path(), "src/config/settings_schema.json", b"[]"),
                "source" => write(fixture.path(), "src/unknown-root/file.txt", b"invalid"),
                "store" => write(
                    fixture.path(),
                    "stores/alpha-store/unknown-root/file.txt",
                    b"invalid",
                ),
                "store-json" => write(
                    fixture.path(),
                    "stores/alpha-store/templates/product.json",
                    b"invalid",
                ),
                _ => unreachable!(),
            }
            let calls = Rc::new(Cell::new(0));
            let observed = Rc::clone(&calls);

            let error = inspect_composition_with_patch_resolver_and_intent(
                fixture.path(),
                "alpha-store",
                purpose,
                Some(intent),
                move |_| -> Result<(RepositoryIdentity, IdentityOnlyPatchResolver), GitError> {
                    observed.set(observed.get() + 1);
                    unreachable!("preliminary failure must prevent Git startup")
                },
            )
            .expect_err("preliminary validation must precede invalid review intent");

            assert_eq!(error.category(), expected_category, "fault={fault}");
            assert_eq!(calls.get(), 0, "fault={fault}");
            assert!(!fixture.path().join(".runtime").exists(), "fault={fault}");
            assert!(!fixture.path().join("dist").exists(), "fault={fault}");
        }
    }

    #[test]
    fn exact_empty_public_review_intent_is_absent_and_preserves_ready_behavior() {
        let fixture = fixture();
        let initialized = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(fixture.path())
            .status()
            .expect("launch local Git fixture init");
        assert!(initialized.success());

        let plan = inspect_composition_with_review_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some(""),
        )
        .expect("exact empty intent is absent");

        assert_eq!(plan.preflight_status(), PreflightStatus::Ready);
        assert_eq!(plan.evidence().overlay_governance.status, "ready");
        assert_eq!(inspection_evaluation(&plan).review_intent, None);
        assert!(plan.expected_evaluation().deliverable);
        assert_eq!(
            plan.expected_evaluation()
                .materialized_root_sha256
                .as_deref(),
            Some(plan.root_sha256())
        );
    }

    #[test]
    fn unselected_applicable_review_intent_keeps_source_and_does_not_materialize_payload() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/unselected.json");
        let current_vendor = br#"{"layer":"current-source"}"#.to_vec();
        spec.source_bytes = Some(current_vendor.clone());
        install_replacement(fixture.path(), &spec);
        write(
            fixture.path(),
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"selected","includes":["assets/additive.js"],"excludes":[],"stores":[],"allStores":true}"#,
        );
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);

        let plan = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some("review unselected drift"),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect("an unselected applicable review target still authorizes review-only");

        assert_eq!(plan.preflight_status(), PreflightStatus::ReviewOnly);
        let inspection = inspection_evaluation(&plan);
        assert!(inspection.patches[0].applicable);
        assert!(!inspection.patches[0].selected);
        assert_eq!(
            inspection.patches[0].effective_state.as_deref(),
            Some("review-required")
        );
        assert!(!inspection.patches[0].materialized);
        assert!(!plan.expected_evaluation().patches[0].materialized);
        assert!(!plan.expected_evaluation().deliverable);
        let file = plan
            .files()
            .iter()
            .find(|file| file.path == spec.path)
            .expect("current source remains in the artifact");
        assert_eq!(file.bytes, current_vendor);
        let owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == spec.path)
            .expect("current source owner remains");
        assert_eq!(owner.layer, OwnerLayer::Src);
        assert_eq!(owner.source_path, "src/templates/unselected.json");
    }

    #[test]
    fn review_intent_without_applicable_review_target_errors_after_full_evaluation() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/nonapplicable-intent.json");
        spec.source_bytes = Some(br#"{"layer":"current-drift"}"#.to_vec());
        spec.all_stores = false;
        spec.stores = vec!["beta-store".to_owned()];
        install_replacement(fixture.path(), &spec);
        let (resolver, calls) = RecordingObjectResolver::from_spec(&spec);

        let error = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some("review nonapplicable drift"),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect_err("intent without an applicable review target must fail");

        assert_eq!(error.category(), "overlay-review-intent-no-target");
        assert!(
            error
                .to_string()
                .contains("requires an applicable review-required patch")
        );
        assert_eq!(
            calls.borrow().as_slice(),
            [
                "vendor:templates/nonapplicable-intent.json",
                "payload:templates/nonapplicable-intent.json"
            ],
            "no-target is decided only after full patch evaluation"
        );
        assert!(!fixture.path().join(".runtime").exists());
        assert!(!fixture.path().join("dist").exists());
    }

    #[test]
    fn invalid_patch_dominates_review_intent_and_keeps_blocked_evidence() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/invalid-intent.json");
        spec.overlay_bytes = None;
        install_replacement(fixture.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let intent = "inspect invalid patch locally";

        let error = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some(intent),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect_err("intent must not bypass invalid governance");

        assert_eq!(error.category(), "overlay-governance-blocked");
        let evidence = error.evidence().expect("blocked evidence");
        assert_eq!(evidence.overlay_governance.status, "blocked");
        assert!(!evidence.overlay_governance.materialization_allowed);
        assert_eq!(
            evidence.overlay_governance.error_code.as_deref(),
            Some("overlay-governance-blocked")
        );
        let evaluation = evidence
            .overlay_governance
            .evaluation
            .as_ref()
            .expect("full blocked evaluation");
        assert_eq!(evaluation.review_intent.as_deref(), Some(intent));
        assert_eq!(
            evaluation.patches[0].effective_state.as_deref(),
            Some("invalid")
        );
        assert!(!evaluation.patches[0].materialized);
        assert!(!evaluation.deliverable);
        assert_eq!(evaluation.materialized_root_sha256, None);
    }

    #[test]
    fn global_blocking_finding_dominates_review_intent_with_a_valid_review_target() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/global-blocked.json");
        spec.source_bytes = Some(br#"{"layer":"current-vendor-drift"}"#.to_vec());
        install_replacement(fixture.path(), &spec);
        write(
            fixture.path(),
            "stores/alpha-store/assets/runtime.js",
            b"unsupported runtime code\n",
        );
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let intent = "inspect valid patch despite global blocker";

        let error = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some(intent),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect_err("review intent must not bypass a global blocking finding");

        assert_eq!(error.category(), "overlay-governance-blocked");
        let evaluation = error
            .evidence()
            .and_then(|evidence| evidence.overlay_governance.evaluation.as_ref())
            .expect("blocked error keeps the full evaluation");
        assert_eq!(evaluation.review_intent.as_deref(), Some(intent));
        assert_eq!(
            evaluation.patches[0].effective_state.as_deref(),
            Some("review-required")
        );
        assert!(evaluation.patches[0].applicable);
        assert!(!evaluation.patches[0].materialized);
        assert!(evaluation.findings.iter().any(|finding| {
            finding.path == "assets/runtime.js" && finding.code == "store_runtime_code"
        }));
        assert!(!evaluation.deliverable);
        assert_eq!(evaluation.materialized_root_sha256, None);
    }

    #[test]
    fn direct_source_review_target_authorizes_review_only_without_replacement_materialization() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("snippets/direct-review.liquid");
        spec.id = "direct-review".to_owned();
        spec.placement = "direct-src";
        spec.vendor_bytes = b"vendor source\n".to_vec();
        spec.reviewed_payload_bytes =
            b"shopify-theme-composer-patch:direct-review:begin\nreviewed\nshopify-theme-composer-patch:direct-review:end\n".to_vec();
        let current =
            b"shopify-theme-composer-patch:direct-review:begin\ncurrent drift\nshopify-theme-composer-patch:direct-review:end\n".to_vec();
        spec.source_bytes = Some(current.clone());
        spec.overlay_bytes = None;
        install_replacement(fixture.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);

        let plan = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some("review direct source drift"),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect("direct-src can satisfy the applicable review gate");

        assert_eq!(plan.preflight_status(), PreflightStatus::ReviewOnly);
        let inspection = inspection_evaluation(&plan);
        let row = &inspection.patches[0];
        assert_eq!(row.placement.as_deref(), Some("direct-src"));
        assert!(row.applicable);
        assert!(!row.selected);
        assert_eq!(row.effective_state.as_deref(), Some("review-required"));
        assert!(!row.materialized);
        assert!(!plan.expected_evaluation().patches[0].materialized);
        let file = plan
            .files()
            .iter()
            .find(|file| file.path == spec.path)
            .expect("direct source remains in artifact");
        assert_eq!(file.bytes, current);
        assert_eq!(
            plan.owners()
                .iter()
                .find(|owner| owner.runtime_path == spec.path)
                .expect("direct source owner")
                .layer,
            OwnerLayer::Src
        );
    }

    #[test]
    fn store_override_keeps_review_patch_intermediate_materialized() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/product.json");
        spec.source_bytes = Some(br#"{"layer":"current-vendor-drift"}"#.to_vec());
        install_replacement(fixture.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);

        let plan = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some("review store precedence"),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect("store override review-only plan");

        assert!(plan.expected_evaluation().patches[0].materialized);
        assert!(!plan.expected_evaluation().deliverable);
        let file = plan
            .files()
            .iter()
            .find(|file| file.path == spec.path)
            .expect("store final file");
        assert_eq!(file.bytes, br#"{"layer":"store"}"#);
        let owner = plan
            .owners()
            .iter()
            .find(|owner| owner.runtime_path == spec.path)
            .expect("store final owner");
        assert_eq!(owner.layer, OwnerLayer::Stores);
        assert_eq!(
            owner.source_path,
            "stores/alpha-store/templates/product.json"
        );
        assert!(owner.runtime_sync_writable);
    }

    #[test]
    fn ready_patch_still_materializes_when_another_patch_authorizes_review_only() {
        let fixture = fixture();
        let mut ready = ReplacementSpec::ready("templates/ready-with-review.json");
        ready.id = "a-ready".to_owned();
        let mut review = ReplacementSpec::ready("templates/review-target.json");
        review.id = "b-review".to_owned();
        review.source_bytes = Some(br#"{"layer":"current-vendor-drift"}"#.to_vec());
        install_replacements(fixture.path(), &[ready.clone(), review.clone()]);
        let (resolver, _) = RecordingObjectResolver::from_specs(&[ready.clone(), review.clone()]);

        let plan = inspect_composition_with_patch_resolver_and_intent(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Build,
            Some("review one patch without dropping ready patches"),
            move |canonical_root| Ok((identity(canonical_root), resolver)),
        )
        .expect("ready and review-required patches form one review-only artifact");

        assert_eq!(plan.preflight_status(), PreflightStatus::ReviewOnly);
        let expected = plan.expected_evaluation();
        assert_eq!(
            expected
                .patches
                .iter()
                .map(|patch| (
                    patch.patch_id.as_str(),
                    patch.effective_state.as_deref(),
                    patch.materialized
                ))
                .collect::<Vec<_>>(),
            vec![
                ("a-ready", Some("ready"), true),
                ("b-review", Some("review-required"), true),
            ]
        );
        assert_eq!(
            plan.files()
                .iter()
                .find(|file| file.path == ready.path)
                .expect("ready patch file")
                .bytes,
            ready.overlay_bytes.unwrap()
        );
        assert_eq!(
            plan.files()
                .iter()
                .find(|file| file.path == review.path)
                .expect("review patch file")
                .bytes,
            review.overlay_bytes.unwrap()
        );
    }

    #[test]
    fn governance_blocked_literal_truth_table_covers_intent_and_global_errors() {
        let row = |declared_state, effective_state, applicable, selected| PatchAssessment {
            patch_id: "synthetic-governance".to_owned(),
            declared_state,
            placement: Placement::OverlayReplacement,
            effective_state,
            applicable,
            selected,
            reviewed_vendor_hashes: BTreeMap::new(),
            current_vendor_hashes: BTreeMap::new(),
            reviewed_payload_hashes: BTreeMap::new(),
            current_payload_hashes: BTreeMap::new(),
            findings: Vec::new(),
        };
        let review_required = Some(PatchEffectiveState::ReviewRequired);
        let cases = vec![
            (
                "active applicable review without intent",
                row(DeclaredState::Active, review_required, true, true),
                false,
                true,
            ),
            (
                "retired review counterpart",
                row(DeclaredState::Retired, review_required, true, true),
                false,
                false,
            ),
            (
                "nonapplicable review counterpart",
                row(DeclaredState::Active, review_required, false, true),
                false,
                false,
            ),
            (
                "unselected active applicable review",
                row(DeclaredState::Active, review_required, true, false),
                false,
                true,
            ),
            (
                "valid intent suppresses review blocker",
                row(DeclaredState::Active, review_required, true, true),
                true,
                false,
            ),
            (
                "invalid without intent",
                row(
                    DeclaredState::Retired,
                    Some(PatchEffectiveState::Invalid),
                    false,
                    false,
                ),
                false,
                true,
            ),
            (
                "invalid with intent",
                row(
                    DeclaredState::Retired,
                    Some(PatchEffectiveState::Invalid),
                    false,
                    false,
                ),
                true,
                true,
            ),
        ];

        for (label, row, has_review_intent, expected) in cases {
            assert_eq!(
                governance_blocked(std::slice::from_ref(&row), &[], has_review_intent),
                expected,
                "{label}"
            );
        }

        let top_level_error = Finding {
            severity: "error".to_owned(),
            code: "synthetic-global-error".to_owned(),
            path: "templates/synthetic.json".to_owned(),
            message: "synthetic global blocker".to_owned(),
        };
        for has_review_intent in [false, true] {
            assert!(
                governance_blocked(
                    &[],
                    std::slice::from_ref(&top_level_error),
                    has_review_intent
                ),
                "top-level error must block with has_review_intent={has_review_intent}"
            );
        }
    }

    #[test]
    fn preflight_status_wire_literals_are_stable() {
        assert_eq!(PreflightStatus::Ready.as_str(), "ready");
        assert_eq!(PreflightStatus::ReviewOnly.as_str(), "review-only");
        assert_eq!(PreflightStatus::Blocked.as_str(), "blocked");
    }

    #[test]
    fn registered_patch_eligibility_literal_truth_table_covers_every_gate_and_intent() {
        let row =
            |declared_state, placement, effective_state, applicable, selected| PatchAssessment {
                patch_id: "synthetic-eligibility".to_owned(),
                declared_state,
                placement,
                effective_state,
                applicable,
                selected,
                reviewed_vendor_hashes: BTreeMap::new(),
                current_vendor_hashes: BTreeMap::new(),
                reviewed_payload_hashes: BTreeMap::new(),
                current_payload_hashes: BTreeMap::new(),
                findings: Vec::new(),
            };
        let ready = Some(PatchEffectiveState::Ready);
        let review_required = Some(PatchEffectiveState::ReviewRequired);
        let cases = vec![
            (
                "ready without intent",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    ready,
                    true,
                    true,
                ),
                false,
                true,
            ),
            (
                "ready with intent",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    ready,
                    true,
                    true,
                ),
                true,
                true,
            ),
            (
                "retired",
                row(
                    DeclaredState::Retired,
                    Placement::OverlayReplacement,
                    ready,
                    true,
                    true,
                ),
                false,
                false,
            ),
            (
                "direct-src",
                row(
                    DeclaredState::Active,
                    Placement::DirectSrc,
                    ready,
                    true,
                    true,
                ),
                false,
                false,
            ),
            (
                "nonapplicable",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    ready,
                    false,
                    true,
                ),
                false,
                false,
            ),
            (
                "unselected",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    ready,
                    true,
                    false,
                ),
                false,
                false,
            ),
            (
                "invalid",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    Some(PatchEffectiveState::Invalid),
                    true,
                    true,
                ),
                true,
                false,
            ),
            (
                "null effective state",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    None,
                    true,
                    true,
                ),
                true,
                false,
            ),
            (
                "review-required without intent",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    review_required,
                    true,
                    true,
                ),
                false,
                false,
            ),
            (
                "review-required with intent",
                row(
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    review_required,
                    true,
                    true,
                ),
                true,
                true,
            ),
        ];

        for (label, row, has_review_intent, expected) in cases {
            assert_eq!(
                eligible_registered_patch(&row, has_review_intent),
                expected,
                "{label}"
            );
        }
    }

    #[test]
    fn retired_clean_never_materializes_and_retired_residue_blocks() {
        let clean = fixture();
        let mut spec = ReplacementSpec::ready("templates/retired.json");
        spec.declared_state = "retired";
        spec.overlay_bytes = None;
        install_replacement(clean.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let plan = inspect_with_object_resolver(
            clean.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect("clean retired patch is nonblocking");
        let row = &inspection_evaluation(&plan).patches[0];
        assert_eq!(row.effective_state, None);
        assert!(!row.materialized);
        assert!(!plan.expected_evaluation().patches[0].materialized);

        let residue = fixture();
        let mut spec = ReplacementSpec::ready("templates/retired.json");
        spec.declared_state = "retired";
        install_replacement(residue.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
        let error = inspect_with_object_resolver(
            residue.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect_err("retired residue is invalid");
        let row = &error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap()
            .patches[0];
        assert_eq!(row.effective_state.as_deref(), Some("invalid"));
        assert!(!row.materialized);
    }

    #[test]
    fn registered_paths_in_each_inventory_are_neither_unregistered_nor_generic() {
        for inventory in ["selected", "excluded", "scope-excluded"] {
            let fixture = fixture();
            let mut spec = ReplacementSpec::ready("templates/registered.json");
            match inventory {
                "scope-excluded" => {
                    spec.all_stores = false;
                    spec.stores = vec!["beta-store".to_owned()];
                }
                "selected" | "excluded" => {}
                _ => unreachable!(),
            }
            install_replacement(fixture.path(), &spec);
            match inventory {
                "excluded" => write(
                    fixture.path(),
                    "overlays/manifest.json",
                    br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":["templates/registered.json"],"stores":[],"allStores":true}"#,
                ),
                "scope-excluded" => write(
                    fixture.path(),
                    "overlays/manifest.json",
                    br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":["beta-store"],"allStores":false}"#,
                ),
                "selected" => {}
                _ => unreachable!(),
            }
            let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
            let plan = inspect_with_object_resolver(
                fixture.path(),
                "alpha-store",
                CompositionPurpose::Check,
                resolver,
            )
            .expect("registered inventory path remains governed by registry");
            let evaluation = inspection_evaluation(&plan);
            assert!(evaluation.findings.iter().all(|finding| {
                !matches!(
                    finding.code.as_str(),
                    "unregistered_overlay_replacement" | "managed_additive_missing"
                )
            }));
            assert_eq!(
                evaluation.selected_files.contains(&spec.path),
                inventory == "selected"
            );
            assert_eq!(
                evaluation.excluded_files.contains(&spec.path),
                inventory == "excluded"
            );
            assert_eq!(
                evaluation.scope_excluded_files.contains(&spec.path),
                inventory == "scope-excluded"
            );
            assert_eq!(
                plan.expected_evaluation().patches[0].materialized,
                inventory == "selected"
            );
        }
    }

    #[test]
    fn direct_source_registration_does_not_own_an_overlay_payload_path() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("snippets/direct.liquid");
        spec.placement = "direct-src";
        spec.vendor_bytes = b"vendor source\n".to_vec();
        spec.reviewed_payload_bytes =
            b"shopify-theme-composer-patch:foundation-review:begin\npatched\nshopify-theme-composer-patch:foundation-review:end\n".to_vec();
        spec.source_bytes = Some(spec.reviewed_payload_bytes.clone());
        spec.overlay_bytes = Some(b"unregistered overlay\n".to_vec());
        install_replacement(fixture.path(), &spec);
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);

        let error = inspect_with_object_resolver(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect_err("direct-src must not register an overlay payload owner");
        let evaluation = error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap();
        assert_eq!(
            evaluation.patches[0].placement.as_deref(),
            Some("direct-src")
        );
        assert_eq!(
            evaluation.patches[0].effective_state.as_deref(),
            Some("ready")
        );
        assert!(evaluation.findings.iter().any(|finding| {
            finding.code == "unregistered_overlay_replacement" && finding.path == spec.path
        }));
        assert!(!evaluation.patches[0].materialized);
    }

    #[test]
    fn registered_invalid_json_blocks_even_when_unselected_and_hashes_match() {
        let fixture = fixture();
        let mut spec = ReplacementSpec::ready("templates/invalid.json");
        spec.reviewed_payload_bytes = b"not-json".to_vec();
        spec.overlay_bytes = Some(b"not-json".to_vec());
        install_replacement(fixture.path(), &spec);
        write(
            fixture.path(),
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"selected","includes":["assets/additive.js"],"excludes":[],"stores":[],"allStores":true}"#,
        );
        let (resolver, _) = RecordingObjectResolver::from_spec(&spec);

        let error = inspect_with_object_resolver(
            fixture.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect_err("invalid registered JSON blocks");
        let evaluation = error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap();
        assert!(!evaluation.patches[0].selected);
        assert_eq!(
            evaluation.patches[0].effective_state.as_deref(),
            Some("ready")
        );
        assert!(evaluation.findings.iter().any(|finding| {
            finding.code == "overlay_json_invalid" && finding.path == spec.path
        }));
        assert!(!evaluation.deliverable);
        assert_eq!(evaluation.materialized_root_sha256, None);
    }

    #[cfg(unix)]
    #[test]
    fn ordinary_evidence_and_locator_findings_complete_but_fatal_object_failure_precedes_tree_freeze()
     {
        use std::os::unix::fs::symlink;

        let ordinary = fixture();
        let mut spec = ReplacementSpec::ready("templates/ordinary.json");
        spec.evidence_present = false;
        install_replacement(ordinary.path(), &spec);
        let (resolver, calls) = RecordingObjectResolver::from_spec(&spec);
        let resolver = resolver
            .fail("vendor:templates/ordinary.json", ObjectFailure::Locator)
            .fail("payload:templates/ordinary.json", ObjectFailure::Locator);
        let error = inspect_with_object_resolver(
            ordinary.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect_err("ordinary findings block after full evaluation");
        assert_eq!(error.category(), "overlay-governance-blocked");
        assert_eq!(
            calls.borrow().as_slice(),
            [
                "vendor:templates/ordinary.json",
                "payload:templates/ordinary.json"
            ]
        );
        let evaluation = error
            .evidence()
            .unwrap()
            .overlay_governance
            .evaluation
            .as_ref()
            .unwrap();
        for code in [
            "review_evidence_missing",
            "vendor_locator_invalid",
            "payload_locator_invalid",
        ] {
            assert!(
                evaluation
                    .findings
                    .iter()
                    .any(|finding| finding.code == code),
                "top-level findings must retain {code}"
            );
            assert!(
                evaluation.patches[0]
                    .findings
                    .iter()
                    .any(|finding| finding.code == code),
                "patch row must retain {code}"
            );
        }

        let fatal = fixture();
        let spec = ReplacementSpec::ready("templates/fatal.json");
        install_replacement(fatal.path(), &spec);
        let outside = tempfile::tempdir().expect("create fatal tree target");
        write(outside.path(), "unsafe.liquid", b"outside");
        fs::create_dir_all(fatal.path().join("src/sections"))
            .expect("create fatal source directory");
        symlink(
            outside.path().join("unsafe.liquid"),
            fatal.path().join("src/sections/unsafe.liquid"),
        )
        .expect("create nested source symlink");
        let (resolver, calls) = RecordingObjectResolver::from_spec(&spec);
        let resolver = resolver.fail("vendor:templates/fatal.json", ObjectFailure::Unavailable);
        let error = inspect_with_object_resolver(
            fatal.path(),
            "alpha-store",
            CompositionPurpose::Check,
            resolver,
        )
        .expect_err("fatal object failure wins before source freeze");
        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(calls.borrow().as_slice(), ["vendor:templates/fatal.json"]);
        let governance = &error.evidence().unwrap().overlay_governance;
        assert_eq!(
            governance.error_code.as_deref(),
            Some("patch-evaluator-unavailable")
        );
        assert_eq!(governance.evaluation, None);
    }

    #[test]
    fn explicit_check_and_build_purposes_are_preserved_in_both_views() {
        for (purpose, expected) in [
            (CompositionPurpose::Check, "check"),
            (CompositionPurpose::Build, "build"),
        ] {
            let fixture = fixture();
            let spec = ReplacementSpec::ready("templates/purpose.json");
            install_replacement(fixture.path(), &spec);
            let (resolver, _) = RecordingObjectResolver::from_spec(&spec);
            let plan =
                inspect_with_object_resolver(fixture.path(), "alpha-store", purpose, resolver)
                    .expect("purpose-specific plan");

            assert_eq!(inspection_evaluation(&plan).purpose, expected);
            assert_eq!(plan.expected_evaluation().purpose, expected);
        }
    }

    #[allow(dead_code)]
    fn _assert_paths_are_owned(_: PathBuf) {}
}
