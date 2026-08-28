//! Backfill 的所有权、游标来源与机器可读报告合同。

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::path::Path;

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt as _;

use serde::Serialize;

use crate::deploy::lineage::{ReusableLineageInspector, WorkflowGitSession};
use crate::deploy::unicode15::{is_space, trim_space_bytes};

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
    pub cannot_claim: Vec<String>,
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
    git.run_combined(root, arguments).map_err(|error| {
        BackfillError::process(
            format!("{}: {error}", context.into()),
            error.discovered_exit_code(),
        )
    })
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
