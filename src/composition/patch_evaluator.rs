//! Registered patch authority resolution and frozen current-state evaluation.

use super::manifest::OverlaySelection;
use super::patch_registry::{DeclaredState, Patch, PatchChange, Placement};
use super::review_evidence::{FrozenReviewEvidenceEntry, FrozenReviewEvidenceSet};
use super::tree::{FrozenFile, is_store_data_path};
use crate::evidence::Finding;
use crate::external::git::{
    GitObjectError, GitObjectResolver, ResolvedPayloadBlob, ResolvedVendorBlob,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub(crate) trait PatchObjectResolver {
    fn resolve_vendor(
        &mut self,
        change: &PatchChange,
    ) -> Result<ResolvedVendorBlob, GitObjectError>;

    fn resolve_payload(
        &mut self,
        change: &PatchChange,
    ) -> Result<ResolvedPayloadBlob, GitObjectError>;
}

impl PatchObjectResolver for GitObjectResolver {
    fn resolve_vendor(
        &mut self,
        change: &PatchChange,
    ) -> Result<ResolvedVendorBlob, GitObjectError> {
        GitObjectResolver::resolve_vendor(self, change)
    }

    fn resolve_payload(
        &mut self,
        change: &PatchChange,
    ) -> Result<ResolvedPayloadBlob, GitObjectError> {
        GitObjectResolver::resolve_payload(self, change)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FrozenPatchAuthority {
    pub(crate) rows: Vec<FrozenPatchAuthorityRow>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FrozenPatchAuthorityRow {
    pub(crate) patch: Patch,
    pub(crate) applicable: bool,
    pub(crate) selected: bool,
    pub(crate) vendor_blobs: Vec<Option<ResolvedVendorBlob>>,
    pub(crate) payload_blobs: Vec<Option<ResolvedPayloadBlob>>,
    pub(crate) findings: Vec<Finding>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FrozenPathObservation {
    Absent,
    Safe(FrozenFile),
    Unsafe,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct FrozenPatchCurrentState {
    pub(crate) source: BTreeMap<String, FrozenPathObservation>,
    pub(crate) overlay: BTreeMap<String, FrozenPathObservation>,
    pub(crate) store: BTreeMap<String, FrozenPathObservation>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PatchEffectiveState {
    Invalid,
    ReviewRequired,
    Ready,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PatchAssessment {
    pub(crate) patch_id: String,
    pub(crate) declared_state: DeclaredState,
    pub(crate) placement: Placement,
    pub(crate) effective_state: Option<PatchEffectiveState>,
    pub(crate) applicable: bool,
    pub(crate) selected: bool,
    pub(crate) reviewed_vendor_hashes: BTreeMap<String, String>,
    pub(crate) current_vendor_hashes: BTreeMap<String, String>,
    pub(crate) reviewed_payload_hashes: BTreeMap<String, String>,
    pub(crate) current_payload_hashes: BTreeMap<String, String>,
    pub(crate) findings: Vec<Finding>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PatchEvaluation {
    pub(crate) rows: Vec<PatchAssessment>,
    pub(crate) payload_snapshots: Vec<FrozenFile>,
}

#[derive(Debug)]
pub(crate) struct PatchEvaluatorError {
    context: String,
}

impl PatchEvaluatorError {
    pub(crate) fn category(&self) -> &'static str {
        "patch-evaluator-unavailable"
    }
}

impl fmt::Display for PatchEvaluatorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category(), self.context)
    }
}

impl std::error::Error for PatchEvaluatorError {}

pub(crate) fn resolve_patch_authority<R>(
    selection: &OverlaySelection,
    evidence: &FrozenReviewEvidenceSet,
    target_store: &str,
    resolver: &mut R,
) -> Result<FrozenPatchAuthority, PatchEvaluatorError>
where
    R: PatchObjectResolver,
{
    let mut patches = selection.patch_registry.patches.clone();
    patches.sort_by(|left, right| left.id.cmp(&right.id));
    let selected_paths = selection
        .selected
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let mut rows = Vec::with_capacity(patches.len());

    for patch in patches {
        let mut findings = Vec::new();
        if !patch_structure_is_valid(&patch) {
            findings.push(finding("patch_structure_invalid", &patch.id));
        }
        if !patch_scope_is_within_manifest(&patch, selection) {
            findings.push(finding("patch_scope_invalid", &patch.id));
        }
        map_review_evidence(&patch, evidence, &mut findings);

        let selected_count = patch
            .changes
            .iter()
            .filter(|change| selected_paths.contains(change.path.as_str()))
            .count();
        let selected = !patch.changes.is_empty() && selected_count == patch.changes.len();
        if selected_count > 0 && selected_count < patch.changes.len() {
            findings.push(finding("partial_selection", &patch.id));
        }
        if patch.declared_state == DeclaredState::Retired && selected_count > 0 {
            findings.push(finding("retired_payload_selected", &patch.id));
        }
        let applicable = patch.declared_state == DeclaredState::Active
            && (patch.scope.all_stores
                || patch.scope.stores.iter().any(|store| store == target_store));

        let mut vendor_blobs = Vec::with_capacity(patch.changes.len());
        for change in &patch.changes {
            let resolved = match resolver.resolve_vendor(change) {
                Ok(resolved) => freeze_vendor_blob(change, resolved),
                Err(GitObjectError::LocatorInvalid { .. }) => None,
                Err(GitObjectError::Unavailable(error)) => {
                    return Err(PatchEvaluatorError {
                        context: error.to_string(),
                    });
                }
            };
            if resolved.is_none() {
                findings.push(finding("vendor_locator_invalid", &change.path));
            }
            vendor_blobs.push(resolved);
        }

        let mut payload_blobs = Vec::with_capacity(patch.changes.len());
        for change in &patch.changes {
            let resolved = match resolver.resolve_payload(change) {
                Ok(resolved) => freeze_payload_blob(change, resolved),
                Err(GitObjectError::LocatorInvalid { .. }) => None,
                Err(GitObjectError::Unavailable(error)) => {
                    return Err(PatchEvaluatorError {
                        context: error.to_string(),
                    });
                }
            };
            if resolved.is_none() {
                findings.push(finding("payload_locator_invalid", &change.path));
            }
            payload_blobs.push(resolved);
        }

        canonicalize_findings(&mut findings);
        rows.push(FrozenPatchAuthorityRow {
            patch,
            applicable,
            selected,
            vendor_blobs,
            payload_blobs,
            findings,
        });
    }

    Ok(FrozenPatchAuthority { rows })
}

pub(crate) fn evaluate_patch_current_state(
    authority: &FrozenPatchAuthority,
    current: &FrozenPatchCurrentState,
) -> PatchEvaluation {
    let mut rows = Vec::with_capacity(authority.rows.len());
    let mut payload_snapshots = BTreeMap::new();

    for authority_row in &authority.rows {
        let patch = &authority_row.patch;
        let mut findings = authority_row.findings.clone();
        let mut reviewed_vendor_hashes = BTreeMap::new();
        let mut current_vendor_hashes = BTreeMap::new();
        let mut reviewed_payload_hashes = BTreeMap::new();
        let mut current_payload_hashes = BTreeMap::new();

        for change in &patch.changes {
            reviewed_vendor_hashes.insert(change.path.clone(), change.old_vendor.sha256.clone());
            reviewed_payload_hashes
                .insert(change.path.clone(), change.current_patched.sha256.clone());

            match (patch.declared_state, patch.placement) {
                (DeclaredState::Retired, Placement::DirectSrc) => evaluate_retired_direct(
                    patch,
                    change,
                    observe(&current.source, &change.path),
                    &mut findings,
                ),
                (DeclaredState::Retired, Placement::OverlayReplacement) => {
                    evaluate_retired_overlay(
                        change,
                        observe(&current.overlay, &change.path),
                        &mut current_payload_hashes,
                        &mut payload_snapshots,
                        &mut findings,
                    );
                }
                (DeclaredState::Active, Placement::DirectSrc) => evaluate_active_direct(
                    patch,
                    change,
                    observe(&current.source, &change.path),
                    &mut current_payload_hashes,
                    &mut findings,
                ),
                (DeclaredState::Active, Placement::OverlayReplacement) => {
                    evaluate_active_overlay(
                        patch,
                        change,
                        observe(&current.source, &change.path),
                        observe(&current.overlay, &change.path),
                        &mut current_vendor_hashes,
                        &mut current_payload_hashes,
                        &mut payload_snapshots,
                        &mut findings,
                    );
                }
            }

            if (patch.declared_state, patch.placement)
                != (DeclaredState::Retired, Placement::DirectSrc)
            {
                match observe(&current.store, &change.path) {
                    Observation::Unsafe => {
                        findings.push(finding("store_runtime_conflict", &change.path));
                    }
                    Observation::Safe(_) if !is_store_data_path(&change.path) => {
                        findings.push(finding("store_runtime_conflict", &change.path));
                    }
                    Observation::Absent | Observation::Safe(_) => {}
                }
            }
        }

        canonicalize_findings(&mut findings);
        let effective_state = effective_state(patch.declared_state, &findings);
        rows.push(PatchAssessment {
            patch_id: patch.id.clone(),
            declared_state: patch.declared_state,
            placement: patch.placement,
            effective_state,
            applicable: authority_row.applicable,
            selected: authority_row.selected,
            reviewed_vendor_hashes,
            current_vendor_hashes,
            reviewed_payload_hashes,
            current_payload_hashes,
            findings,
        });
    }

    PatchEvaluation {
        rows,
        payload_snapshots: payload_snapshots.into_values().collect(),
    }
}

fn patch_structure_is_valid(patch: &Patch) -> bool {
    if patch.changes.is_empty() || patch.validation_evidence.is_empty() {
        return false;
    }
    let mut paths = BTreeSet::new();
    patch.changes.iter().all(|change| {
        paths.insert(change.path.as_str())
            && change.old_vendor.locator.tree_path == format!("src/{}", change.path)
    })
}

fn patch_scope_is_within_manifest(patch: &Patch, selection: &OverlaySelection) -> bool {
    if selection.manifest.all_stores {
        return true;
    }
    if patch.scope.all_stores {
        return false;
    }
    let manifest_stores = selection
        .manifest
        .stores
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    patch
        .scope
        .stores
        .iter()
        .all(|store| manifest_stores.contains(store.as_str()))
}

fn map_review_evidence(
    patch: &Patch,
    evidence: &FrozenReviewEvidenceSet,
    findings: &mut Vec<Finding>,
) {
    let mut seen = BTreeSet::new();
    for entry in &evidence.entries {
        match entry {
            FrozenReviewEvidenceEntry::Verified(frozen) if frozen.patch_id == patch.id => {
                seen.insert(frozen.reference.clone());
            }
            FrozenReviewEvidenceEntry::Invalid(invalid) if invalid.patch_id == patch.id => {
                seen.insert(invalid.reference.clone());
                if invalid.issues.is_empty() {
                    findings.push(finding("review_evidence_invalid", &invalid.reference.path));
                } else {
                    findings.extend(
                        invalid
                            .issues
                            .iter()
                            .map(|issue| finding(issue.code.as_str(), &issue.reference.path)),
                    );
                }
            }
            FrozenReviewEvidenceEntry::Verified(_) | FrozenReviewEvidenceEntry::Invalid(_) => {}
        }
    }
    for reference in &patch.validation_evidence {
        if !seen.contains(reference) {
            findings.push(finding("review_evidence_missing", &reference.path));
        }
    }
}

fn freeze_vendor_blob(
    change: &PatchChange,
    resolved: ResolvedVendorBlob,
) -> Option<ResolvedVendorBlob> {
    let sha256 = digest(&resolved.bytes);
    if sha256 != change.old_vendor.sha256 {
        return None;
    }
    Some(ResolvedVendorBlob {
        object_id: resolved.object_id,
        mode: resolved.mode,
        bytes: resolved.bytes,
        sha256,
    })
}

fn freeze_payload_blob(
    change: &PatchChange,
    resolved: ResolvedPayloadBlob,
) -> Option<ResolvedPayloadBlob> {
    let sha256 = digest(&resolved.bytes);
    if sha256 != change.current_patched.sha256 {
        return None;
    }
    Some(ResolvedPayloadBlob {
        object_id: resolved.object_id,
        bytes: resolved.bytes,
        sha256,
    })
}

#[derive(Clone, Copy)]
enum Observation<'a> {
    Absent,
    Safe(&'a FrozenFile),
    Unsafe,
}

fn observe<'a>(layer: &'a BTreeMap<String, FrozenPathObservation>, path: &str) -> Observation<'a> {
    match layer.get(path) {
        None | Some(FrozenPathObservation::Absent) => Observation::Absent,
        Some(FrozenPathObservation::Safe(file)) if file.path == path => Observation::Safe(file),
        Some(FrozenPathObservation::Safe(_) | FrozenPathObservation::Unsafe) => Observation::Unsafe,
    }
}

fn evaluate_retired_direct(
    patch: &Patch,
    change: &PatchChange,
    source: Observation<'_>,
    findings: &mut Vec<Finding>,
) {
    let clean = match source {
        Observation::Safe(file) => {
            let sha256 = file.sha256();
            sha256 == change.old_vendor.sha256 && !has_exact_marker_pair(&file.bytes, &patch.id)
        }
        Observation::Absent | Observation::Unsafe => false,
    };
    if !clean {
        findings.push(finding("retired_payload_residue", &change.path));
    }
}

fn evaluate_retired_overlay(
    change: &PatchChange,
    overlay: Observation<'_>,
    current_payload_hashes: &mut BTreeMap<String, String>,
    payload_snapshots: &mut BTreeMap<String, FrozenFile>,
    findings: &mut Vec<Finding>,
) {
    match overlay {
        Observation::Absent => {}
        Observation::Safe(file) => {
            current_payload_hashes.insert(change.path.clone(), file.sha256());
            payload_snapshots.insert(change.path.clone(), file.clone());
            findings.push(finding("retired_payload_residue", &change.path));
        }
        Observation::Unsafe => {
            findings.push(finding("retired_payload_residue", &change.path));
        }
    }
}

fn evaluate_active_direct(
    patch: &Patch,
    change: &PatchChange,
    source: Observation<'_>,
    current_payload_hashes: &mut BTreeMap<String, String>,
    findings: &mut Vec<Finding>,
) {
    match source {
        Observation::Absent => findings.push(finding("active_payload_missing", &change.path)),
        Observation::Unsafe => findings.push(finding("current_vendor_unsafe", &change.path)),
        Observation::Safe(file) => {
            let sha256 = file.sha256();
            current_payload_hashes.insert(change.path.clone(), sha256.clone());
            if sha256 != change.current_patched.sha256 {
                findings.push(finding("payload_content_drift", &change.path));
            }
            if !has_exact_marker_pair(&file.bytes, &patch.id) {
                findings.push(finding("direct_source_marker_invalid", &change.path));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_active_overlay(
    patch: &Patch,
    change: &PatchChange,
    source: Observation<'_>,
    overlay: Observation<'_>,
    current_vendor_hashes: &mut BTreeMap<String, String>,
    current_payload_hashes: &mut BTreeMap<String, String>,
    payload_snapshots: &mut BTreeMap<String, FrozenFile>,
    findings: &mut Vec<Finding>,
) {
    match source {
        Observation::Absent => findings.push(finding("vendor_path_missing", &change.path)),
        Observation::Unsafe => findings.push(finding("current_vendor_unsafe", &change.path)),
        Observation::Safe(file) => {
            let sha256 = file.sha256();
            current_vendor_hashes.insert(change.path.clone(), sha256.clone());
            if sha256 != change.old_vendor.sha256 {
                findings.push(finding("vendor_content_drift", &change.path));
            }
        }
    }

    match overlay {
        Observation::Absent => findings.push(finding("active_payload_missing", &change.path)),
        Observation::Unsafe => findings.push(finding("active_payload_unsafe", &change.path)),
        Observation::Safe(file) => {
            let sha256 = file.sha256();
            current_payload_hashes.insert(change.path.clone(), sha256.clone());
            payload_snapshots.insert(change.path.clone(), file.clone());
            if sha256 != change.current_patched.sha256 {
                findings.push(finding("payload_content_drift", &change.path));
            }
            if overlay_marker_is_required(change) && !has_exact_marker_pair(&file.bytes, &patch.id)
            {
                findings.push(finding("overlay_patch_marker_invalid", &change.path));
            }
        }
    }
}

fn overlay_marker_is_required(change: &PatchChange) -> bool {
    change.old_vendor.sha256 != change.current_patched.sha256
        && [".liquid", ".js", ".css", ".scss"]
            .iter()
            .any(|suffix| change.path.ends_with(suffix))
}

fn has_exact_marker_pair(bytes: &[u8], patch_id: &str) -> bool {
    let begin = format!("lp-patch:{patch_id}:begin");
    let end = format!("lp-patch:{patch_id}:end");
    let begin_positions = occurrences(bytes, begin.as_bytes());
    let end_positions = occurrences(bytes, end.as_bytes());
    begin_positions.len() == 1 && end_positions.len() == 1 && begin_positions[0] < end_positions[0]
}

fn occurrences(bytes: &[u8], needle: &[u8]) -> Vec<usize> {
    bytes
        .windows(needle.len())
        .enumerate()
        .filter_map(|(index, window)| (window == needle).then_some(index))
        .collect()
}

fn effective_state(
    declared_state: DeclaredState,
    findings: &[Finding],
) -> Option<PatchEffectiveState> {
    if findings.iter().any(|finding| finding.severity == "error") {
        Some(PatchEffectiveState::Invalid)
    } else if findings.iter().any(|finding| finding.severity == "warning") {
        Some(PatchEffectiveState::ReviewRequired)
    } else if declared_state == DeclaredState::Retired {
        None
    } else {
        Some(PatchEffectiveState::Ready)
    }
}

fn finding(code: &str, path: &str) -> Finding {
    Finding {
        severity: finding_severity(code).to_owned(),
        code: code.to_owned(),
        path: path.to_owned(),
        message: finding_message(code).to_owned(),
    }
}

fn finding_severity(code: &str) -> &'static str {
    match code {
        "vendor_path_missing"
        | "vendor_content_drift"
        | "additive_vendor_collision"
        | "payload_content_drift" => "warning",
        _ => "error",
    }
}

fn finding_message(code: &str) -> &'static str {
    match code {
        "review_evidence_missing" => "patch review evidence is missing",
        "review_evidence_invalid" => "patch review evidence is invalid",
        "validation_evidence_missing" => "nested validation evidence is missing",
        "validation_evidence_invalid" => "nested validation evidence is invalid",
        "patch_scope_invalid" => "patch scope exceeds manifest scope",
        "patch_structure_invalid" => "patch structure is invalid",
        "partial_selection" => "patch payload selection is partial",
        "retired_payload_selected" => "retired patch is selected",
        "retired_payload_residue" => "retired payload residue exists",
        "vendor_locator_invalid" => "reviewed vendor locator is invalid",
        "payload_locator_invalid" => "reviewed payload locator is invalid",
        "active_payload_missing" => "active payload is missing",
        "active_payload_unsafe" => "active payload is not a safe regular file",
        "current_vendor_unsafe" => "current vendor path is not a safe regular file",
        "store_runtime_conflict" => "store runtime code conflicts with registered overlay",
        "vendor_path_missing" => "current vendor path is missing",
        "vendor_content_drift" => "current vendor bytes differ from reviewed bytes",
        "additive_vendor_collision" => "vendor now contains an additive payload path",
        "payload_content_drift" => "current payload bytes differ from reviewed bytes",
        "direct_source_marker_invalid" | "overlay_patch_marker_invalid" => {
            "patch evaluation finding"
        }
        _ => "patch evaluation finding",
    }
}

const FINDING_RANK: [&str; 19] = [
    "review_evidence_missing",
    "review_evidence_invalid",
    "validation_evidence_missing",
    "validation_evidence_invalid",
    "patch_scope_invalid",
    "patch_structure_invalid",
    "partial_selection",
    "retired_payload_selected",
    "retired_payload_residue",
    "vendor_locator_invalid",
    "payload_locator_invalid",
    "active_payload_missing",
    "active_payload_unsafe",
    "current_vendor_unsafe",
    "store_runtime_conflict",
    "vendor_path_missing",
    "vendor_content_drift",
    "additive_vendor_collision",
    "payload_content_drift",
];

pub(crate) fn canonicalize_findings(findings: &mut Vec<Finding>) {
    findings.sort_by(|left, right| {
        finding_rank(&left.code)
            .cmp(&finding_rank(&right.code))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.code.cmp(&right.code))
            .then_with(|| left.severity.cmp(&right.severity))
            .then_with(|| left.message.cmp(&right.message))
    });
    findings.dedup();
}

fn finding_rank(code: &str) -> usize {
    FINDING_RANK
        .iter()
        .position(|candidate| *candidate == code)
        .unwrap_or(FINDING_RANK.len())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::manifest::{IncludeMode, OverlayManifest};
    use crate::composition::patch_registry::{
        CurrentPatchedAnchor, EvidenceRef, GitBlobLocator, GitObjectLocator, OldVendorAnchor,
        PatchRegistry, PatchScope, Risk,
    };
    use crate::composition::review_evidence::{
        FrozenNestedEvidence, FrozenReviewEvidence, FrozenReviewEvidenceEntry,
        InvalidReviewEvidence, ReviewArtifact, ReviewEvidenceIssue, ReviewEvidenceIssueCode,
        ReviewValidation, ReviewValidationKind,
    };
    use crate::external::git::GitError;
    use sha2::{Digest, Sha256};
    use std::collections::{BTreeMap, BTreeSet};

    #[derive(Clone, Copy)]
    enum Failure {
        LocatorInvalid,
        Unavailable,
    }

    #[derive(Default)]
    struct RecordingResolver {
        calls: Vec<String>,
        vendor_bytes: BTreeMap<String, Vec<u8>>,
        payload_bytes: BTreeMap<String, Vec<u8>>,
        vendor_modes: BTreeMap<String, String>,
        failures: BTreeMap<String, Failure>,
    }

    impl RecordingResolver {
        fn with_vendor(mut self, path: &str, bytes: &[u8]) -> Self {
            self.vendor_bytes.insert(path.to_owned(), bytes.to_vec());
            self
        }

        fn with_payload(mut self, path: &str, bytes: &[u8]) -> Self {
            self.payload_bytes.insert(path.to_owned(), bytes.to_vec());
            self
        }

        fn with_vendor_mode(mut self, path: &str, mode: &str) -> Self {
            self.vendor_modes.insert(path.to_owned(), mode.to_owned());
            self
        }

        fn failing(mut self, call: &str, failure: Failure) -> Self {
            self.failures.insert(call.to_owned(), failure);
            self
        }

        fn failure(&self, call: &str) -> Option<GitObjectError> {
            match self.failures.get(call) {
                Some(Failure::LocatorInvalid) => Some(GitObjectError::LocatorInvalid {
                    context: "synthetic locator failure".to_owned(),
                }),
                Some(Failure::Unavailable) => Some(GitObjectError::Unavailable(GitError::new(
                    "synthetic resolver outage",
                ))),
                None => None,
            }
        }
    }

    impl PatchObjectResolver for RecordingResolver {
        fn resolve_vendor(
            &mut self,
            change: &PatchChange,
        ) -> Result<ResolvedVendorBlob, GitObjectError> {
            let call = format!("vendor:{}", change.path);
            self.calls.push(call.clone());
            if let Some(error) = self.failure(&call) {
                return Err(error);
            }
            let bytes = self
                .vendor_bytes
                .get(&change.path)
                .cloned()
                .unwrap_or_else(|| reviewed_vendor(&change.path));
            Ok(ResolvedVendorBlob {
                object_id: "3333333333333333333333333333333333333333".to_owned(),
                mode: self
                    .vendor_modes
                    .get(&change.path)
                    .cloned()
                    .unwrap_or_else(|| "100644".to_owned()),
                sha256: digest(&bytes),
                bytes,
            })
        }

        fn resolve_payload(
            &mut self,
            change: &PatchChange,
        ) -> Result<ResolvedPayloadBlob, GitObjectError> {
            let call = format!("payload:{}", change.path);
            self.calls.push(call.clone());
            if let Some(error) = self.failure(&call) {
                return Err(error);
            }
            let bytes = self
                .payload_bytes
                .get(&change.path)
                .cloned()
                .unwrap_or_else(|| reviewed_payload(&change.path));
            Ok(ResolvedPayloadBlob {
                object_id: change.current_patched.locator.object_id.clone(),
                sha256: digest(&bytes),
                bytes,
            })
        }
    }

    fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn reviewed_vendor(path: &str) -> Vec<u8> {
        format!("reviewed vendor for {path}").into_bytes()
    }

    fn reviewed_payload(path: &str) -> Vec<u8> {
        format!("reviewed payload for {path}").into_bytes()
    }

    fn change(path: &str) -> PatchChange {
        change_with(path, &reviewed_vendor(path), &reviewed_payload(path))
    }

    fn change_with(path: &str, vendor: &[u8], payload: &[u8]) -> PatchChange {
        PatchChange {
            path: path.to_owned(),
            old_vendor: OldVendorAnchor {
                locator: GitObjectLocator {
                    revision: "1111111111111111111111111111111111111111".to_owned(),
                    tree_path: format!("src/{path}"),
                },
                sha256: digest(vendor),
            },
            current_patched: CurrentPatchedAnchor {
                locator: GitBlobLocator {
                    object_id: "2222222222222222222222222222222222222222".to_owned(),
                },
                sha256: digest(payload),
            },
        }
    }

    fn patch(
        id: &str,
        declared_state: DeclaredState,
        placement: Placement,
        changes: Vec<PatchChange>,
    ) -> Patch {
        Patch {
            id: id.to_owned(),
            declared_state,
            placement,
            scope: PatchScope {
                stores: Vec::new(),
                all_stores: true,
            },
            reason: "neutral reason".to_owned(),
            risk: Risk::Low,
            changes,
            validation_evidence: vec![EvidenceRef {
                path: format!("ops/{id}.json"),
                sha256: digest(b"neutral evidence"),
            }],
            exit_condition: "neutral exit".to_owned(),
        }
    }

    fn selection(patches: Vec<Patch>, selected: &[&str]) -> OverlaySelection {
        OverlaySelection {
            manifest: OverlayManifest {
                version: 2,
                id: "neutral-overlay".to_owned(),
                include_mode: IncludeMode::Selected,
                includes: selected.iter().map(|path| (*path).to_owned()).collect(),
                excludes: Vec::new(),
                stores: Vec::new(),
                all_stores: true,
            },
            patch_registry: PatchRegistry {
                version: 2,
                patches,
            },
            selected: selected.iter().map(|path| (*path).to_owned()).collect(),
            excluded: Vec::new(),
            scope_excluded: Vec::new(),
            inventory: selected.iter().map(|path| (*path).to_owned()).collect(),
            source_intersection: Vec::new(),
        }
    }

    fn verified_evidence(patch: &Patch) -> FrozenReviewEvidenceEntry {
        let nested_bytes = b"neutral nested evidence";
        let nested_reference = EvidenceRef {
            path: format!("specs/{}-validation.txt", patch.id),
            sha256: digest(nested_bytes),
        };
        let reviewed_vendor_hashes = patch
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.old_vendor.sha256.clone()))
            .collect();
        let reviewed_payload_locators = patch
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.current_patched.locator.clone()))
            .collect();
        let reviewed_payload_hashes = patch
            .changes
            .iter()
            .map(|change| (change.path.clone(), change.current_patched.sha256.clone()))
            .collect();
        FrozenReviewEvidenceEntry::Verified(FrozenReviewEvidence {
            patch_id: patch.id.clone(),
            reference: patch.validation_evidence[0].clone(),
            artifact: ReviewArtifact {
                schema_version: 2,
                patch_id: patch.id.clone(),
                result: "approved".to_owned(),
                reviewed_vendor_hashes,
                reviewed_payload_locators,
                reviewed_payload_hashes,
                validations: vec![ReviewValidation {
                    kind: ReviewValidationKind::Test,
                    evidence: nested_reference.clone(),
                    result: "pass".to_owned(),
                }],
                reviewer: "neutral-reviewer".to_owned(),
                reviewed_at: "2026-01-02T03:04:05Z".to_owned(),
            },
            raw_bytes: b"neutral evidence".to_vec(),
            raw_sha256: digest(b"neutral evidence"),
            nested_evidence: vec![FrozenNestedEvidence {
                reference: nested_reference,
                raw_bytes: nested_bytes.to_vec(),
                raw_sha256: digest(nested_bytes),
            }],
        })
    }

    fn evidence_for(patches: &[Patch]) -> FrozenReviewEvidenceSet {
        FrozenReviewEvidenceSet {
            entries: patches.iter().map(verified_evidence).collect(),
        }
    }

    fn authority(
        selection: &OverlaySelection,
        resolver: &mut RecordingResolver,
    ) -> FrozenPatchAuthority {
        let evidence = evidence_for(&selection.patch_registry.patches);
        resolve_patch_authority(selection, &evidence, "alpha-store", resolver)
            .expect("authority resolution")
    }

    fn file(path: &str, bytes: &[u8], mode: u32) -> FrozenFile {
        FrozenFile {
            path: path.to_owned(),
            bytes: bytes.to_vec(),
            mode,
        }
    }

    fn insert_safe(layer: &mut BTreeMap<String, FrozenPathObservation>, path: &str, bytes: &[u8]) {
        layer.insert(
            path.to_owned(),
            FrozenPathObservation::Safe(file(path, bytes, 0o100644)),
        );
    }

    fn finding_codes(row: &PatchAssessment) -> Vec<&str> {
        row.findings
            .iter()
            .map(|finding| finding.code.as_str())
            .collect()
    }

    fn finding_tuples(row: &PatchAssessment) -> Vec<(&str, &str, &str, &str)> {
        row.findings
            .iter()
            .map(|finding| {
                (
                    finding.severity.as_str(),
                    finding.code.as_str(),
                    finding.path.as_str(),
                    finding.message.as_str(),
                )
            })
            .collect()
    }

    #[test]
    fn sorts_rows_and_schedules_each_patch_as_all_vendors_then_all_payloads() {
        let zeta = patch(
            "zeta-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change("assets/zeta-a.js"), change("assets/zeta-b.js")],
        );
        let alpha = patch(
            "alpha-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change("assets/alpha-b.js"), change("assets/alpha-a.js")],
        );
        let selection = selection(vec![zeta.clone(), alpha.clone()], &[]);
        let evidence = evidence_for(&[zeta, alpha]);
        let mut resolver =
            RecordingResolver::default().with_vendor_mode("assets/alpha-b.js", "100755");

        let result = resolve_patch_authority(&selection, &evidence, "alpha-store", &mut resolver)
            .expect("authority resolution");

        assert_eq!(
            result
                .rows
                .iter()
                .map(|row| row.patch.id.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha-patch", "zeta-patch"]
        );
        assert_eq!(
            resolver.calls,
            vec![
                "vendor:assets/alpha-b.js",
                "vendor:assets/alpha-a.js",
                "payload:assets/alpha-b.js",
                "payload:assets/alpha-a.js",
                "vendor:assets/zeta-a.js",
                "vendor:assets/zeta-b.js",
                "payload:assets/zeta-a.js",
                "payload:assets/zeta-b.js",
            ]
        );
        let vendor = result.rows[0].vendor_blobs[0]
            .as_ref()
            .expect("resolved vendor blob");
        assert_eq!(vendor.object_id, "3333333333333333333333333333333333333333");
        assert_eq!(vendor.mode, "100755");
        assert_eq!(vendor.bytes, reviewed_vendor("assets/alpha-b.js"));
        assert_eq!(vendor.sha256, digest(&vendor.bytes));
        let payload = result.rows[0].payload_blobs[0]
            .as_ref()
            .expect("resolved payload blob");
        assert_eq!(
            payload.object_id,
            "2222222222222222222222222222222222222222"
        );
        assert_eq!(payload.bytes, reviewed_payload("assets/alpha-b.js"));
        assert_eq!(payload.sha256, digest(&payload.bytes));
    }

    #[test]
    fn retired_patch_still_schedules_all_vendors_then_all_payloads() {
        let first = "assets/retired-first.js";
        let second = "assets/retired-second.js";
        let patch = patch(
            "retired-schedule",
            DeclaredState::Retired,
            Placement::DirectSrc,
            vec![change(first), change(second)],
        );
        let selection = selection(vec![patch], &[]);
        let evidence = evidence_for(&selection.patch_registry.patches);
        let mut resolver = RecordingResolver::default();

        let authority =
            resolve_patch_authority(&selection, &evidence, "alpha-store", &mut resolver)
                .expect("retired patch authority resolution");

        assert_eq!(authority.rows.len(), 1);
        assert_eq!(
            resolver.calls,
            vec![
                "vendor:assets/retired-first.js",
                "vendor:assets/retired-second.js",
                "payload:assets/retired-first.js",
                "payload:assets/retired-second.js",
            ]
        );
        assert!(authority.rows[0].vendor_blobs.iter().all(Option::is_some));
        assert!(authority.rows[0].payload_blobs.iter().all(Option::is_some));
    }

    #[test]
    fn active_overlay_ready_retains_exact_current_payload_bytes_mode_and_sha() {
        let path = "sections/hero.liquid";
        let vendor = b"neutral vendor\n";
        let payload = b"\xfflp-patch:hero-review:begin\r\nneutral\r\nlp-patch:hero-review:end\x00";
        let patch = patch(
            "hero-review",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change_with(path, vendor, payload)],
        );
        let selection = selection(vec![patch], &[path]);
        let mut resolver = RecordingResolver::default()
            .with_vendor(path, vendor)
            .with_payload(path, payload);
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(&mut current.source, path, vendor);
        current.overlay.insert(
            path.to_owned(),
            FrozenPathObservation::Safe(file(path, payload, 0o100755)),
        );

        let result = evaluate_patch_current_state(&authority, &current);

        assert_eq!(
            result.rows[0].effective_state,
            Some(PatchEffectiveState::Ready)
        );
        assert!(result.rows[0].findings.is_empty());
        assert_eq!(
            result.rows[0].current_payload_hashes.get(path),
            Some(&digest(payload))
        );
        assert_eq!(
            result.payload_snapshots,
            vec![file(path, payload, 0o100755)]
        );
    }

    #[test]
    fn drift_is_review_required_and_any_error_dominates_existing_warnings() {
        let warning_path = "assets/warning.js";
        let invalid_path = "assets/invalid.js";
        let warning_vendor = b"warning vendor";
        let warning_payload = b"lp-patch:warning-patch:begin\nreviewed\nlp-patch:warning-patch:end";
        let invalid_vendor = b"invalid vendor";
        let invalid_payload = b"lp-patch:invalid-patch:begin\nreviewed\nlp-patch:invalid-patch:end";
        let warning = patch(
            "warning-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change_with(warning_path, warning_vendor, warning_payload)],
        );
        let invalid = patch(
            "invalid-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change_with(invalid_path, invalid_vendor, invalid_payload)],
        );
        let selection = selection(vec![warning, invalid], &[warning_path, invalid_path]);
        let mut resolver = RecordingResolver::default()
            .with_vendor(warning_path, warning_vendor)
            .with_payload(warning_path, warning_payload)
            .with_vendor(invalid_path, invalid_vendor)
            .with_payload(invalid_path, invalid_payload);
        let authority = authority(&selection, &mut resolver);
        let warning_current = b"lp-patch:warning-patch:begin\ncurrent\nlp-patch:warning-patch:end";
        let invalid_current = b"lp-patch:invalid-patch:begin\ncurrent\nlp-patch:invalid-patch:end";
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(&mut current.source, warning_path, b"changed warning vendor");
        insert_safe(&mut current.overlay, warning_path, warning_current);
        insert_safe(&mut current.source, invalid_path, b"changed invalid vendor");
        insert_safe(&mut current.overlay, invalid_path, invalid_current);
        current
            .store
            .insert(invalid_path.to_owned(), FrozenPathObservation::Unsafe);

        let result = evaluate_patch_current_state(&authority, &current);
        let rows = result
            .rows
            .iter()
            .map(|row| (row.patch_id.as_str(), row))
            .collect::<BTreeMap<_, _>>();

        assert_eq!(
            rows["warning-patch"].effective_state,
            Some(PatchEffectiveState::ReviewRequired)
        );
        assert_eq!(
            finding_codes(rows["warning-patch"]),
            vec!["vendor_content_drift", "payload_content_drift"]
        );
        assert_eq!(
            rows["invalid-patch"].effective_state,
            Some(PatchEffectiveState::Invalid)
        );
        assert_eq!(
            finding_codes(rows["invalid-patch"]),
            vec![
                "store_runtime_conflict",
                "vendor_content_drift",
                "payload_content_drift"
            ]
        );
    }

    #[test]
    fn derives_zero_full_partial_selection_and_retired_partial_findings() {
        let zero = patch(
            "zero-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change("assets/zero-a.js"), change("assets/zero-b.js")],
        );
        let full = patch(
            "full-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change("assets/full-a.js"), change("assets/full-b.js")],
        );
        let partial = patch(
            "partial-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change("assets/partial-a.js"), change("assets/partial-b.js")],
        );
        let retired = patch(
            "retired-patch",
            DeclaredState::Retired,
            Placement::OverlayReplacement,
            vec![change("assets/retired-a.js"), change("assets/retired-b.js")],
        );
        let selection = selection(
            vec![zero, full, partial, retired],
            &[
                "assets/full-a.js",
                "assets/full-b.js",
                "assets/partial-a.js",
                "assets/retired-a.js",
            ],
        );
        let mut resolver = RecordingResolver::default();

        let authority = authority(&selection, &mut resolver);
        let rows = authority
            .rows
            .iter()
            .map(|row| (row.patch.id.as_str(), row))
            .collect::<BTreeMap<_, _>>();

        assert!(!rows["zero-patch"].selected);
        assert!(rows["full-patch"].selected);
        assert!(!rows["partial-patch"].selected);
        assert_eq!(
            rows["partial-patch"]
                .findings
                .iter()
                .map(|finding| finding.code.as_str())
                .collect::<Vec<_>>(),
            vec!["partial_selection"]
        );
        assert!(!rows["retired-patch"].selected);
        assert_eq!(
            rows["retired-patch"]
                .findings
                .iter()
                .map(|finding| finding.code.as_str())
                .collect::<Vec<_>>(),
            vec!["partial_selection", "retired_payload_selected"]
        );
    }

    #[test]
    fn active_direct_source_covers_missing_unsafe_drift_and_marker_branches() {
        let missing = "assets/missing.js";
        let unsafe_path = "assets/unsafe.js";
        let drift = "assets/drift.js";
        let marker = "assets/marker.js";
        let drift_reviewed = b"lp-patch:direct-review:begin\nreviewed\nlp-patch:direct-review:end";
        let marker_reviewed = b"reviewed bytes without markers";
        let patch = patch(
            "direct-review",
            DeclaredState::Active,
            Placement::DirectSrc,
            vec![
                change_with(missing, b"old missing", b"new missing"),
                change_with(unsafe_path, b"old unsafe", b"new unsafe"),
                change_with(drift, b"old drift", drift_reviewed),
                change_with(marker, b"old marker", marker_reviewed),
            ],
        );
        let selection = selection(vec![patch], &[]);
        let mut resolver = RecordingResolver::default()
            .with_vendor(missing, b"old missing")
            .with_payload(missing, b"new missing")
            .with_vendor(unsafe_path, b"old unsafe")
            .with_payload(unsafe_path, b"new unsafe")
            .with_vendor(drift, b"old drift")
            .with_payload(drift, drift_reviewed)
            .with_vendor(marker, b"old marker")
            .with_payload(marker, marker_reviewed);
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        current
            .source
            .insert(unsafe_path.to_owned(), FrozenPathObservation::Unsafe);
        insert_safe(
            &mut current.source,
            drift,
            b"lp-patch:direct-review:begin\ncurrent\nlp-patch:direct-review:end",
        );
        insert_safe(&mut current.source, marker, marker_reviewed);

        let result = evaluate_patch_current_state(&authority, &current);
        let row = &result.rows[0];

        assert_eq!(row.effective_state, Some(PatchEffectiveState::Invalid));
        assert_eq!(
            finding_codes(row),
            vec![
                "active_payload_missing",
                "current_vendor_unsafe",
                "payload_content_drift",
                "direct_source_marker_invalid"
            ]
        );
        assert!(row.current_payload_hashes.contains_key(drift));
        assert!(row.current_payload_hashes.contains_key(marker));
        assert!(result.payload_snapshots.is_empty());
    }

    #[test]
    fn overlay_marker_contract_is_exact_and_conditionally_required() {
        let cases: Vec<(&str, &str, &[u8], &[u8])> = vec![
            (
                "missing-marker",
                "sections/missing.liquid",
                b"vendor missing",
                b"payload without marker",
            ),
            (
                "duplicate-marker",
                "assets/duplicate.js",
                b"vendor duplicate",
                b"lp-patch:duplicate-marker:begin lp-patch:duplicate-marker:begin lp-patch:duplicate-marker:end",
            ),
            (
                "reversed-marker",
                "assets/reversed.css",
                b"vendor reversed",
                b"lp-patch:reversed-marker:end lp-patch:reversed-marker:begin",
            ),
            (
                "begin-only-marker",
                "assets/begin-only.js",
                b"vendor begin only",
                b"lp-patch:begin-only-marker:begin",
            ),
            (
                "end-only-marker",
                "assets/end-only.css",
                b"vendor end only",
                b"lp-patch:end-only-marker:end",
            ),
            (
                "binary-marker",
                "assets/binary.scss",
                b"vendor binary",
                b"\x00\xfflp-patch:binary-marker:begin\r\nbody\r\nlp-patch:binary-marker:end\xfe",
            ),
            (
                "json-marker",
                "templates/page.json",
                b"vendor json",
                b"{\"neutral\":true}",
            ),
            (
                "uppercase-marker",
                "assets/upper.JS",
                b"vendor upper",
                b"payload upper",
            ),
            (
                "identical-marker",
                "sections/identical.liquid",
                b"identical reviewed bytes",
                b"identical reviewed bytes",
            ),
        ];
        let patches = cases
            .iter()
            .map(|(id, path, vendor, payload)| {
                patch(
                    id,
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    vec![change_with(path, vendor, payload)],
                )
            })
            .collect::<Vec<_>>();
        let selected = cases
            .iter()
            .map(|(_, path, _, _)| *path)
            .collect::<Vec<_>>();
        let selection = selection(patches, &selected);
        let mut resolver = RecordingResolver::default();
        let mut current = FrozenPatchCurrentState::default();
        for (_, path, vendor, payload) in &cases {
            resolver = resolver
                .with_vendor(path, vendor)
                .with_payload(path, payload);
            insert_safe(&mut current.source, path, vendor);
            insert_safe(&mut current.overlay, path, payload);
        }
        let authority = authority(&selection, &mut resolver);

        let result = evaluate_patch_current_state(&authority, &current);
        let rows = result
            .rows
            .iter()
            .map(|row| (row.patch_id.as_str(), row))
            .collect::<BTreeMap<_, _>>();

        for id in [
            "missing-marker",
            "duplicate-marker",
            "reversed-marker",
            "begin-only-marker",
            "end-only-marker",
        ] {
            assert_eq!(
                finding_codes(rows[id]),
                vec!["overlay_patch_marker_invalid"],
                "{id} must reject the exact marker mutation"
            );
        }
        for id in [
            "binary-marker",
            "json-marker",
            "uppercase-marker",
            "identical-marker",
        ] {
            assert!(
                rows[id].findings.is_empty(),
                "{id} must not require another marker rule"
            );
        }
        assert_eq!(
            result
                .payload_snapshots
                .iter()
                .find(|file| file.path == "assets/binary.scss")
                .expect("binary snapshot")
                .bytes,
            cases[5].3
        );
    }

    #[test]
    fn active_overlay_covers_vendor_and_payload_observation_branches() {
        let paths = [
            "assets/vendor-missing.js",
            "assets/vendor-unsafe.js",
            "assets/payload-missing.js",
            "assets/payload-unsafe.js",
        ];
        let patch_ids = [
            "vendor-missing",
            "vendor-unsafe",
            "payload-missing",
            "payload-unsafe",
        ];
        let patches = paths
            .iter()
            .zip(patch_ids)
            .map(|(path, patch_id)| {
                let payload = format!(
                    "lp-patch:{patch_id}:begin\nreviewed payload for {path}\nlp-patch:{patch_id}:end"
                );
                patch(
                    patch_id,
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    vec![change_with(path, &reviewed_vendor(path), payload.as_bytes())],
                )
            })
            .collect::<Vec<_>>();
        let selection = selection(patches, &paths);
        let mut resolver = RecordingResolver::default();
        let mut current = FrozenPatchCurrentState::default();
        for (path, patch_id) in paths.iter().zip(patch_ids) {
            let payload = format!(
                "lp-patch:{patch_id}:begin\nreviewed payload for {path}\nlp-patch:{patch_id}:end"
            );
            resolver = resolver.with_payload(path, payload.as_bytes());
            if *path != "assets/vendor-missing.js" {
                if *path == "assets/vendor-unsafe.js" {
                    current
                        .source
                        .insert((*path).to_owned(), FrozenPathObservation::Unsafe);
                } else {
                    insert_safe(&mut current.source, path, &reviewed_vendor(path));
                }
            }
            if *path != "assets/payload-missing.js" {
                if *path == "assets/payload-unsafe.js" {
                    current
                        .overlay
                        .insert((*path).to_owned(), FrozenPathObservation::Unsafe);
                } else {
                    insert_safe(&mut current.overlay, path, payload.as_bytes());
                }
            }
        }
        let evidence = evidence_for(&selection.patch_registry.patches);
        let authority =
            resolve_patch_authority(&selection, &evidence, "alpha-store", &mut resolver)
                .expect("authority resolution");

        let result = evaluate_patch_current_state(&authority, &current);
        let rows = result
            .rows
            .iter()
            .map(|row| (row.patch_id.as_str(), row))
            .collect::<BTreeMap<_, _>>();

        assert_eq!(
            finding_codes(rows["vendor-missing"]),
            vec!["vendor_path_missing"]
        );
        assert_eq!(
            finding_codes(rows["vendor-unsafe"]),
            vec!["current_vendor_unsafe"]
        );
        assert_eq!(
            finding_codes(rows["payload-missing"]),
            vec!["active_payload_missing"]
        );
        assert_eq!(
            finding_codes(rows["payload-unsafe"]),
            vec!["active_payload_unsafe"]
        );
    }

    #[test]
    fn retired_direct_and_overlay_have_null_only_when_clean() {
        let direct_path = "assets/retired-direct.js";
        let direct_residue_path = "assets/direct-residue.js";
        let overlay_path = "assets/retired-overlay.js";
        let overlay_residue_path = "assets/overlay-residue.js";
        let direct = patch(
            "retired-direct",
            DeclaredState::Retired,
            Placement::DirectSrc,
            vec![change(direct_path)],
        );
        let direct_residue = patch(
            "direct-residue",
            DeclaredState::Retired,
            Placement::DirectSrc,
            vec![change(direct_residue_path)],
        );
        let overlay = patch(
            "retired-overlay",
            DeclaredState::Retired,
            Placement::OverlayReplacement,
            vec![change(overlay_path)],
        );
        let overlay_residue = patch(
            "overlay-residue",
            DeclaredState::Retired,
            Placement::OverlayReplacement,
            vec![change(overlay_residue_path)],
        );
        let selection = selection(vec![direct, direct_residue, overlay, overlay_residue], &[]);
        let mut resolver = RecordingResolver::default();
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(
            &mut current.source,
            direct_path,
            &reviewed_vendor(direct_path),
        );
        insert_safe(
            &mut current.source,
            direct_residue_path,
            b"lp-patch:direct-residue:begin\nold\nlp-patch:direct-residue:end",
        );
        insert_safe(
            &mut current.overlay,
            overlay_residue_path,
            b"retired overlay residue",
        );

        let result = evaluate_patch_current_state(&authority, &current);
        let rows = result
            .rows
            .iter()
            .map(|row| (row.patch_id.as_str(), row))
            .collect::<BTreeMap<_, _>>();

        assert_eq!(rows["retired-direct"].effective_state, None);
        assert_eq!(rows["retired-overlay"].effective_state, None);
        assert_eq!(
            rows["direct-residue"].effective_state,
            Some(PatchEffectiveState::Invalid)
        );
        assert_eq!(
            rows["overlay-residue"].effective_state,
            Some(PatchEffectiveState::Invalid)
        );
        assert_eq!(
            finding_codes(rows["direct-residue"]),
            vec!["retired_payload_residue"]
        );
        assert_eq!(
            finding_codes(rows["overlay-residue"]),
            vec!["retired_payload_residue"]
        );
        assert_eq!(
            rows["overlay-residue"]
                .current_payload_hashes
                .get(overlay_residue_path),
            Some(&digest(b"retired overlay residue"))
        );
    }

    #[test]
    fn retired_direct_clean_row_keeps_both_current_hash_maps_and_snapshots_empty() {
        let path = "assets/retired-clean.js";
        let patch = patch(
            "retired-clean",
            DeclaredState::Retired,
            Placement::DirectSrc,
            vec![change(path)],
        );
        let selection = selection(vec![patch], &[]);
        let mut resolver = RecordingResolver::default();
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(&mut current.source, path, &reviewed_vendor(path));

        let result = evaluate_patch_current_state(&authority, &current);
        let row = &result.rows[0];

        assert_eq!(row.effective_state, None);
        assert!(row.findings.is_empty());
        assert_eq!(row.current_vendor_hashes, BTreeMap::new());
        assert_eq!(row.current_payload_hashes, BTreeMap::new());
        assert!(result.payload_snapshots.is_empty());
    }

    #[test]
    fn retired_direct_ignores_patch_level_store_observation() {
        let path = "assets/retired-store.js";
        let patch = patch(
            "retired-store",
            DeclaredState::Retired,
            Placement::DirectSrc,
            vec![change(path)],
        );
        let selection = selection(vec![patch], &[]);
        let mut resolver = RecordingResolver::default();
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(&mut current.source, path, &reviewed_vendor(path));
        current
            .store
            .insert(path.to_owned(), FrozenPathObservation::Unsafe);

        let result = evaluate_patch_current_state(&authority, &current);

        assert_eq!(result.rows[0].effective_state, None);
        assert!(result.rows[0].findings.is_empty());
    }

    #[test]
    fn retired_direct_isolates_clean_hash_marker_absent_and_unsafe_predicates() {
        let clean_path = "assets/retired-clean-only.js";
        let hash_path = "assets/retired-hash-only.js";
        let marker_path = "assets/retired-marker-only.js";
        let absent_path = "assets/retired-absent.js";
        let unsafe_path = "assets/retired-unsafe.js";
        let reviewed_hash_bytes = b"reviewed hash-only vendor";
        let marker_bytes = b"lp-patch:retired-marker-only:begin\nreviewed vendor\nlp-patch:retired-marker-only:end";
        let patches = vec![
            patch(
                "retired-clean-only",
                DeclaredState::Retired,
                Placement::DirectSrc,
                vec![change(clean_path)],
            ),
            patch(
                "retired-hash-only",
                DeclaredState::Retired,
                Placement::DirectSrc,
                vec![change_with(
                    hash_path,
                    reviewed_hash_bytes,
                    &reviewed_payload(hash_path),
                )],
            ),
            patch(
                "retired-marker-only",
                DeclaredState::Retired,
                Placement::DirectSrc,
                vec![change_with(
                    marker_path,
                    marker_bytes,
                    &reviewed_payload(marker_path),
                )],
            ),
            patch(
                "retired-absent",
                DeclaredState::Retired,
                Placement::DirectSrc,
                vec![change(absent_path)],
            ),
            patch(
                "retired-unsafe",
                DeclaredState::Retired,
                Placement::DirectSrc,
                vec![change(unsafe_path)],
            ),
        ];
        let selection = selection(patches, &[]);
        let mut resolver = RecordingResolver::default()
            .with_vendor(hash_path, reviewed_hash_bytes)
            .with_vendor(marker_path, marker_bytes);
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(
            &mut current.source,
            clean_path,
            &reviewed_vendor(clean_path),
        );
        insert_safe(
            &mut current.source,
            hash_path,
            b"changed hash-only vendor without markers",
        );
        insert_safe(&mut current.source, marker_path, marker_bytes);
        current
            .source
            .insert(absent_path.to_owned(), FrozenPathObservation::Absent);
        current
            .source
            .insert(unsafe_path.to_owned(), FrozenPathObservation::Unsafe);

        let result = evaluate_patch_current_state(&authority, &current);
        let rows = result
            .rows
            .iter()
            .map(|row| (row.patch_id.as_str(), row))
            .collect::<BTreeMap<_, _>>();

        assert_eq!(rows["retired-clean-only"].effective_state, None);
        assert!(rows["retired-clean-only"].findings.is_empty());
        for patch_id in [
            "retired-hash-only",
            "retired-marker-only",
            "retired-absent",
            "retired-unsafe",
        ] {
            assert_eq!(
                rows[patch_id].effective_state,
                Some(PatchEffectiveState::Invalid),
                "{patch_id} must be isolated residue"
            );
            assert_eq!(
                finding_codes(rows[patch_id]),
                vec!["retired_payload_residue"],
                "{patch_id} must have only the residue finding"
            );
        }
        for row in &result.rows {
            assert!(row.current_vendor_hashes.is_empty(), "{}", row.patch_id);
            assert!(row.current_payload_hashes.is_empty(), "{}", row.patch_id);
        }
        assert!(result.payload_snapshots.is_empty());
    }

    #[test]
    fn retired_overlay_unsafe_is_residue_without_hash_or_snapshot() {
        let path = "assets/retired-overlay-unsafe.js";
        let patch = patch(
            "retired-overlay-unsafe",
            DeclaredState::Retired,
            Placement::OverlayReplacement,
            vec![change(path)],
        );
        let selection = selection(vec![patch], &[]);
        let mut resolver = RecordingResolver::default();
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        current
            .overlay
            .insert(path.to_owned(), FrozenPathObservation::Unsafe);

        let result = evaluate_patch_current_state(&authority, &current);

        assert_eq!(
            result.rows[0].effective_state,
            Some(PatchEffectiveState::Invalid)
        );
        assert_eq!(
            finding_codes(&result.rows[0]),
            vec!["retired_payload_residue"]
        );
        assert!(result.rows[0].current_payload_hashes.is_empty());
        assert!(result.payload_snapshots.is_empty());
    }

    #[test]
    fn nonapplicable_unselected_patch_still_evaluates_evidence_git_and_current_state() {
        let path = "assets/nonapplicable.js";
        let mut patch = patch(
            "nonapplicable-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change(path)],
        );
        patch.scope = PatchScope {
            stores: vec!["beta-store".to_owned()],
            all_stores: false,
        };
        let selection = selection(vec![patch.clone()], &[]);
        let invalid = FrozenReviewEvidenceEntry::Invalid(InvalidReviewEvidence {
            patch_id: patch.id.clone(),
            reference: patch.validation_evidence[0].clone(),
            frozen: None,
            issues: vec![ReviewEvidenceIssue {
                code: ReviewEvidenceIssueCode::ReviewEvidenceInvalid,
                reference: patch.validation_evidence[0].clone(),
            }],
        });
        let mut resolver = RecordingResolver::default();

        let authority = resolve_patch_authority(
            &selection,
            &FrozenReviewEvidenceSet {
                entries: vec![invalid],
            },
            "alpha-store",
            &mut resolver,
        )
        .expect("authority resolution");
        let result = evaluate_patch_current_state(&authority, &FrozenPatchCurrentState::default());

        assert!(!authority.rows[0].applicable);
        assert!(!authority.rows[0].selected);
        assert_eq!(
            resolver.calls,
            vec![
                "vendor:assets/nonapplicable.js",
                "payload:assets/nonapplicable.js"
            ]
        );
        assert_eq!(
            finding_codes(&result.rows[0]),
            vec![
                "review_evidence_invalid",
                "active_payload_missing",
                "vendor_path_missing"
            ]
        );
        assert_eq!(
            result.rows[0].effective_state,
            Some(PatchEffectiveState::Invalid)
        );
    }

    #[test]
    fn maps_every_evidence_issue_and_continues_later_evidence_git_and_current_work() {
        let path = "assets/evidence.js";
        let mut patch = patch(
            "evidence-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change(path)],
        );
        patch.validation_evidence.push(EvidenceRef {
            path: "specs/later.json".to_owned(),
            sha256: digest(b"neutral evidence"),
        });
        let mut later = patch.clone();
        later.validation_evidence = vec![patch.validation_evidence[1].clone()];
        let invalid = FrozenReviewEvidenceEntry::Invalid(InvalidReviewEvidence {
            patch_id: patch.id.clone(),
            reference: patch.validation_evidence[0].clone(),
            frozen: None,
            issues: vec![
                ReviewEvidenceIssue {
                    code: ReviewEvidenceIssueCode::ReviewEvidenceMissing,
                    reference: EvidenceRef {
                        path: "ops/missing.json".to_owned(),
                        sha256: "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                            .to_owned(),
                    },
                },
                ReviewEvidenceIssue {
                    code: ReviewEvidenceIssueCode::ReviewEvidenceInvalid,
                    reference: EvidenceRef {
                        path: "ops/invalid.json".to_owned(),
                        sha256: "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                            .to_owned(),
                    },
                },
                ReviewEvidenceIssue {
                    code: ReviewEvidenceIssueCode::ValidationEvidenceMissing,
                    reference: EvidenceRef {
                        path: "specs/nested-missing.txt".to_owned(),
                        sha256: "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
                            .to_owned(),
                    },
                },
                ReviewEvidenceIssue {
                    code: ReviewEvidenceIssueCode::ValidationEvidenceInvalid,
                    reference: EvidenceRef {
                        path: "specs/nested-invalid.txt".to_owned(),
                        sha256: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
                            .to_owned(),
                    },
                },
            ],
        });
        let evidence = FrozenReviewEvidenceSet {
            entries: vec![invalid, verified_evidence(&later)],
        };
        let selection = selection(vec![patch], &[path]);
        let mut resolver = RecordingResolver::default();

        let authority =
            resolve_patch_authority(&selection, &evidence, "alpha-store", &mut resolver)
                .expect("authority resolution");
        let result = evaluate_patch_current_state(&authority, &FrozenPatchCurrentState::default());

        assert_eq!(
            resolver.calls,
            vec!["vendor:assets/evidence.js", "payload:assets/evidence.js"]
        );
        assert_eq!(
            finding_tuples(&result.rows[0]),
            vec![
                (
                    "error",
                    "review_evidence_missing",
                    "ops/missing.json",
                    "patch review evidence is missing"
                ),
                (
                    "error",
                    "review_evidence_invalid",
                    "ops/invalid.json",
                    "patch review evidence is invalid"
                ),
                (
                    "error",
                    "validation_evidence_missing",
                    "specs/nested-missing.txt",
                    "nested validation evidence is missing"
                ),
                (
                    "error",
                    "validation_evidence_invalid",
                    "specs/nested-invalid.txt",
                    "nested validation evidence is invalid"
                ),
                (
                    "error",
                    "active_payload_missing",
                    "assets/evidence.js",
                    "active payload is missing"
                ),
                (
                    "warning",
                    "vendor_path_missing",
                    "assets/evidence.js",
                    "current vendor path is missing"
                )
            ]
        );
    }

    #[test]
    fn locator_invalid_findings_continue_but_unavailable_stops_without_partial_authority() {
        let first = patch(
            "first-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change("assets/first.js"), change("assets/second.js")],
        );
        let later = patch(
            "later-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change("assets/later.js")],
        );
        let selection = selection(vec![later, first], &[]);
        let evidence = evidence_for(&selection.patch_registry.patches);
        let mut ordinary = RecordingResolver::default()
            .failing("vendor:assets/first.js", Failure::LocatorInvalid)
            .failing("payload:assets/second.js", Failure::LocatorInvalid);

        let authority =
            resolve_patch_authority(&selection, &evidence, "alpha-store", &mut ordinary)
                .expect("ordinary locator failures remain findings");

        assert_eq!(
            ordinary.calls,
            vec![
                "vendor:assets/first.js",
                "vendor:assets/second.js",
                "payload:assets/first.js",
                "payload:assets/second.js",
                "vendor:assets/later.js",
                "payload:assets/later.js",
            ]
        );
        assert_eq!(
            authority.rows[0]
                .findings
                .iter()
                .map(|finding| (finding.code.as_str(), finding.path.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("vendor_locator_invalid", "assets/first.js"),
                ("payload_locator_invalid", "assets/second.js")
            ]
        );

        let mut fatal =
            RecordingResolver::default().failing("vendor:assets/second.js", Failure::Unavailable);
        let error = resolve_patch_authority(&selection, &evidence, "alpha-store", &mut fatal)
            .expect_err("unavailable resolver must abort the whole run");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(
            fatal.calls,
            vec!["vendor:assets/first.js", "vendor:assets/second.js"]
        );

        let mut payload_fatal =
            RecordingResolver::default().failing("payload:assets/first.js", Failure::Unavailable);
        let error =
            resolve_patch_authority(&selection, &evidence, "alpha-store", &mut payload_fatal)
                .expect_err("payload unavailable must abort the whole run");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(
            payload_fatal.calls,
            vec![
                "vendor:assets/first.js",
                "vendor:assets/second.js",
                "payload:assets/first.js",
            ]
        );
    }

    #[test]
    fn store_data_is_allowed_while_safe_or_unsafe_runtime_store_paths_conflict() {
        let allowed = "templates/product.json";
        let safe_runtime = "assets/store-safe.js";
        let unsafe_runtime = "assets/store-unsafe.js";
        let cases = [
            ("allowed-store", allowed),
            ("safe-store", safe_runtime),
            ("unsafe-store", unsafe_runtime),
        ];
        let patches = cases
            .iter()
            .map(|(id, path)| {
                let vendor = reviewed_vendor(path);
                let payload = if path.ends_with(".js") {
                    format!("lp-patch:{id}:begin\nneutral\nlp-patch:{id}:end").into_bytes()
                } else {
                    reviewed_payload(path)
                };
                patch(
                    id,
                    DeclaredState::Active,
                    Placement::OverlayReplacement,
                    vec![change_with(path, &vendor, &payload)],
                )
            })
            .collect::<Vec<_>>();
        let selection = selection(
            patches,
            &cases.iter().map(|(_, path)| *path).collect::<Vec<_>>(),
        );
        let mut resolver = RecordingResolver::default();
        let mut current = FrozenPatchCurrentState::default();
        for (id, path) in cases {
            let vendor = reviewed_vendor(path);
            let payload = if path.ends_with(".js") {
                format!("lp-patch:{id}:begin\nneutral\nlp-patch:{id}:end").into_bytes()
            } else {
                reviewed_payload(path)
            };
            resolver = resolver
                .with_vendor(path, &vendor)
                .with_payload(path, &payload);
            insert_safe(&mut current.source, path, &vendor);
            insert_safe(&mut current.overlay, path, &payload);
        }
        insert_safe(&mut current.store, allowed, b"{\"store\":true}");
        insert_safe(&mut current.store, safe_runtime, b"runtime bytes");
        current
            .store
            .insert(unsafe_runtime.to_owned(), FrozenPathObservation::Unsafe);
        let authority = authority(&selection, &mut resolver);

        let result = evaluate_patch_current_state(&authority, &current);
        let rows = result
            .rows
            .iter()
            .map(|row| (row.patch_id.as_str(), row))
            .collect::<BTreeMap<_, _>>();

        assert!(!finding_codes(rows["allowed-store"]).contains(&"store_runtime_conflict"));
        assert_eq!(
            finding_codes(rows["safe-store"]),
            vec!["store_runtime_conflict"]
        );
        assert_eq!(
            finding_codes(rows["unsafe-store"]),
            vec!["store_runtime_conflict"]
        );
    }

    #[test]
    fn unsafe_allowed_store_json_is_an_exact_blocking_conflict() {
        let path = "templates/unsafe-product.json";
        let patch = patch(
            "unsafe-allowed-store",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change(path)],
        );
        let selection = selection(vec![patch], &[path]);
        let mut resolver = RecordingResolver::default();
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(&mut current.source, path, &reviewed_vendor(path));
        insert_safe(&mut current.overlay, path, &reviewed_payload(path));
        current
            .store
            .insert(path.to_owned(), FrozenPathObservation::Unsafe);

        let result = evaluate_patch_current_state(&authority, &current);

        assert_eq!(
            result.rows[0].effective_state,
            Some(PatchEffectiveState::Invalid)
        );
        assert_eq!(
            finding_tuples(&result.rows[0]),
            vec![(
                "error",
                "store_runtime_conflict",
                path,
                "store runtime code conflicts with registered overlay"
            )]
        );
    }

    #[test]
    fn canonical_findings_follow_rank_then_tuple_and_deduplicate_exact_duplicates() {
        let mut findings = vec![
            Finding {
                severity: "error".to_owned(),
                code: "overlay_patch_marker_invalid".to_owned(),
                path: "assets/z.js".to_owned(),
                message: "patch evaluation finding".to_owned(),
            },
            Finding {
                severity: "warning".to_owned(),
                code: "payload_content_drift".to_owned(),
                path: "assets/a.js".to_owned(),
                message: "current payload bytes differ from reviewed bytes".to_owned(),
            },
            Finding {
                severity: "error".to_owned(),
                code: "review_evidence_invalid".to_owned(),
                path: "ops/review.json".to_owned(),
                message: "patch review evidence is invalid".to_owned(),
            },
            Finding {
                severity: "error".to_owned(),
                code: "direct_source_marker_invalid".to_owned(),
                path: "assets/a.js".to_owned(),
                message: "patch evaluation finding".to_owned(),
            },
            Finding {
                severity: "error".to_owned(),
                code: "review_evidence_invalid".to_owned(),
                path: "ops/review.json".to_owned(),
                message: "patch review evidence is invalid".to_owned(),
            },
        ];

        canonicalize_findings(&mut findings);

        assert_eq!(
            findings
                .iter()
                .map(|finding| (finding.code.as_str(), finding.path.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("review_evidence_invalid", "ops/review.json"),
                ("payload_content_drift", "assets/a.js"),
                ("direct_source_marker_invalid", "assets/a.js"),
                ("overlay_patch_marker_invalid", "assets/z.js")
            ]
        );
        assert_eq!(
            findings
                .iter()
                .filter(|finding| finding.code == "review_evidence_invalid")
                .count(),
            1
        );
    }

    #[test]
    fn canonicalizes_shuffled_full_rank_and_preserves_near_duplicates() {
        let shuffled = [
            ("overlay_patch_marker_invalid", "error"),
            ("payload_content_drift", "warning"),
            ("direct_source_marker_invalid", "error"),
            ("additive_vendor_collision", "warning"),
            ("vendor_content_drift", "warning"),
            ("vendor_path_missing", "warning"),
            ("store_runtime_conflict", "error"),
            ("current_vendor_unsafe", "error"),
            ("active_payload_unsafe", "error"),
            ("active_payload_missing", "error"),
            ("payload_locator_invalid", "error"),
            ("vendor_locator_invalid", "error"),
            ("retired_payload_residue", "error"),
            ("retired_payload_selected", "error"),
            ("partial_selection", "error"),
            ("patch_structure_invalid", "error"),
            ("patch_scope_invalid", "error"),
            ("validation_evidence_invalid", "error"),
            ("validation_evidence_missing", "error"),
            ("review_evidence_invalid", "error"),
            ("review_evidence_missing", "error"),
        ];
        let mut findings = shuffled
            .into_iter()
            .map(|(code, severity)| Finding {
                severity: severity.to_owned(),
                code: code.to_owned(),
                path: if code == "vendor_content_drift" {
                    "assets/near.js".to_owned()
                } else {
                    "rank-path".to_owned()
                },
                message: if code == "vendor_content_drift" {
                    "current vendor bytes differ from reviewed bytes".to_owned()
                } else {
                    format!("literal message for {code}")
                },
            })
            .collect::<Vec<_>>();
        let exact_duplicate = Finding {
            severity: "warning".to_owned(),
            code: "vendor_content_drift".to_owned(),
            path: "assets/near.js".to_owned(),
            message: "current vendor bytes differ from reviewed bytes".to_owned(),
        };
        findings.push(exact_duplicate.clone());
        findings.push(Finding {
            severity: "error".to_owned(),
            ..exact_duplicate.clone()
        });
        findings.push(Finding {
            message: "alternate vendor drift message".to_owned(),
            ..exact_duplicate
        });

        canonicalize_findings(&mut findings);

        assert_eq!(
            findings
                .iter()
                .map(|finding| finding.code.as_str())
                .collect::<Vec<_>>(),
            vec![
                "review_evidence_missing",
                "review_evidence_invalid",
                "validation_evidence_missing",
                "validation_evidence_invalid",
                "patch_scope_invalid",
                "patch_structure_invalid",
                "partial_selection",
                "retired_payload_selected",
                "retired_payload_residue",
                "vendor_locator_invalid",
                "payload_locator_invalid",
                "active_payload_missing",
                "active_payload_unsafe",
                "current_vendor_unsafe",
                "store_runtime_conflict",
                "vendor_path_missing",
                "vendor_content_drift",
                "vendor_content_drift",
                "vendor_content_drift",
                "additive_vendor_collision",
                "payload_content_drift",
                "direct_source_marker_invalid",
                "overlay_patch_marker_invalid",
            ]
        );
        assert_eq!(
            findings
                .iter()
                .filter(|finding| finding.code == "vendor_content_drift")
                .map(|finding| (finding.severity.as_str(), finding.message.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("error", "current vendor bytes differ from reviewed bytes"),
                ("warning", "alternate vendor drift message"),
                ("warning", "current vendor bytes differ from reviewed bytes"),
            ]
        );
    }

    #[test]
    fn every_stable_finding_uses_the_exact_severity_and_message() {
        let cases = [
            (
                "review_evidence_missing",
                "error",
                "patch review evidence is missing",
            ),
            (
                "review_evidence_invalid",
                "error",
                "patch review evidence is invalid",
            ),
            (
                "validation_evidence_missing",
                "error",
                "nested validation evidence is missing",
            ),
            (
                "validation_evidence_invalid",
                "error",
                "nested validation evidence is invalid",
            ),
            (
                "patch_scope_invalid",
                "error",
                "patch scope exceeds manifest scope",
            ),
            (
                "patch_structure_invalid",
                "error",
                "patch structure is invalid",
            ),
            (
                "partial_selection",
                "error",
                "patch payload selection is partial",
            ),
            (
                "retired_payload_selected",
                "error",
                "retired patch is selected",
            ),
            (
                "retired_payload_residue",
                "error",
                "retired payload residue exists",
            ),
            (
                "vendor_locator_invalid",
                "error",
                "reviewed vendor locator is invalid",
            ),
            (
                "payload_locator_invalid",
                "error",
                "reviewed payload locator is invalid",
            ),
            (
                "active_payload_missing",
                "error",
                "active payload is missing",
            ),
            (
                "active_payload_unsafe",
                "error",
                "active payload is not a safe regular file",
            ),
            (
                "current_vendor_unsafe",
                "error",
                "current vendor path is not a safe regular file",
            ),
            (
                "store_runtime_conflict",
                "error",
                "store runtime code conflicts with registered overlay",
            ),
            (
                "vendor_path_missing",
                "warning",
                "current vendor path is missing",
            ),
            (
                "vendor_content_drift",
                "warning",
                "current vendor bytes differ from reviewed bytes",
            ),
            (
                "additive_vendor_collision",
                "warning",
                "vendor now contains an additive payload path",
            ),
            (
                "payload_content_drift",
                "warning",
                "current payload bytes differ from reviewed bytes",
            ),
            (
                "direct_source_marker_invalid",
                "error",
                "patch evaluation finding",
            ),
            (
                "overlay_patch_marker_invalid",
                "error",
                "patch evaluation finding",
            ),
        ];

        for (code, severity, message) in cases {
            assert_eq!(
                finding(code, "neutral-path"),
                Finding {
                    severity: severity.to_owned(),
                    code: code.to_owned(),
                    path: "neutral-path".to_owned(),
                    message: message.to_owned(),
                },
                "{code} must keep its stable severity/message pair"
            );
        }
    }

    #[test]
    fn frozen_snapshot_is_owned_and_current_bytes_never_come_from_reviewed_git_payload() {
        let path = "assets/frozen.js";
        let vendor = b"reviewed vendor";
        let reviewed = b"lp-patch:frozen-review:begin\nreviewed\nlp-patch:frozen-review:end";
        let current_bytes =
            b"\x00lp-patch:frozen-review:begin\r\ncurrent\r\nlp-patch:frozen-review:end\xff";
        let patch = patch(
            "frozen-review",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change_with(path, vendor, reviewed)],
        );
        let selection = selection(vec![patch], &[path]);
        let mut resolver = RecordingResolver::default()
            .with_vendor(path, vendor)
            .with_payload(path, reviewed);
        let authority = authority(&selection, &mut resolver);
        let mut current = FrozenPatchCurrentState::default();
        insert_safe(&mut current.source, path, vendor);
        current.overlay.insert(
            path.to_owned(),
            FrozenPathObservation::Safe(file(path, current_bytes, 0o100755)),
        );

        let result = evaluate_patch_current_state(&authority, &current);
        if let FrozenPathObservation::Safe(file) = current.overlay.get_mut(path).expect("input") {
            file.bytes.fill(b'x');
            file.mode = 0o100644;
        }

        assert_eq!(
            result.payload_snapshots,
            vec![file(path, current_bytes, 0o100755)]
        );
        assert_ne!(result.payload_snapshots[0].bytes, reviewed);
        assert_eq!(
            finding_codes(&result.rows[0]),
            vec!["payload_content_drift"]
        );
    }

    #[test]
    fn defensive_scope_and_structure_findings_do_not_skip_resolution() {
        let path = "assets/defensive.js";
        let mut patch = patch(
            "defensive-patch",
            DeclaredState::Active,
            Placement::OverlayReplacement,
            vec![change(path)],
        );
        patch.scope = PatchScope {
            stores: vec!["beta-store".to_owned()],
            all_stores: false,
        };
        patch.validation_evidence.clear();
        let mut selection = selection(vec![patch], &[]);
        selection.manifest = OverlayManifest {
            version: 2,
            id: "explicit-overlay".to_owned(),
            include_mode: IncludeMode::Selected,
            includes: vec![path.to_owned()],
            excludes: Vec::new(),
            stores: vec!["alpha-store".to_owned()],
            all_stores: false,
        };
        let mut resolver = RecordingResolver::default();

        let authority = resolve_patch_authority(
            &selection,
            &FrozenReviewEvidenceSet {
                entries: Vec::new(),
            },
            "alpha-store",
            &mut resolver,
        )
        .expect("defensive findings are nonfatal");

        assert_eq!(
            authority.rows[0]
                .findings
                .iter()
                .map(|finding| finding.code.as_str())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(["patch_scope_invalid", "patch_structure_invalid"])
        );
        assert_eq!(
            resolver.calls,
            vec!["vendor:assets/defensive.js", "payload:assets/defensive.js"]
        );
    }
}
