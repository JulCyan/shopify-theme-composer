#![allow(
    dead_code,
    reason = "Task 1B2 will consume this frozen review evidence contract"
)]

use super::patch_registry::{
    EvidenceRef, GitBlobLocator, Patch, is_canonical_evidence_path, is_full_object_id, is_sha256,
};
#[cfg(unix)]
use super::tree::ensure_same_metadata;
use super::tree::is_canonical_overlay_payload_path;
#[cfg(unix)]
use cap_std::ambient_authority;
#[cfg(unix)]
use cap_std::fs::{Dir, DirEntry, Metadata};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
#[cfg(unix)]
use std::io::Read;
use std::marker::PhantomData;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FrozenReviewEvidenceSet {
    pub(crate) entries: Vec<FrozenReviewEvidenceEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FrozenReviewEvidenceEntry {
    Verified(FrozenReviewEvidence),
    Invalid(InvalidReviewEvidence),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FrozenReviewEvidence {
    pub(crate) patch_id: String,
    pub(crate) reference: EvidenceRef,
    pub(crate) artifact: ReviewArtifact,
    pub(crate) raw_bytes: Vec<u8>,
    pub(crate) raw_sha256: String,
    pub(crate) nested_evidence: Vec<FrozenNestedEvidence>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct InvalidReviewEvidence {
    pub(crate) patch_id: String,
    pub(crate) reference: EvidenceRef,
    pub(crate) frozen: Option<FrozenReviewEvidence>,
    pub(crate) issues: Vec<ReviewEvidenceIssue>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ReviewEvidenceIssue {
    pub(crate) code: ReviewEvidenceIssueCode,
    pub(crate) reference: EvidenceRef,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReviewEvidenceIssueCode {
    ReviewEvidenceMissing,
    ReviewEvidenceInvalid,
    ValidationEvidenceMissing,
    ValidationEvidenceInvalid,
}

impl ReviewEvidenceIssueCode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ReviewEvidenceMissing => "review_evidence_missing",
            Self::ReviewEvidenceInvalid => "review_evidence_invalid",
            Self::ValidationEvidenceMissing => "validation_evidence_missing",
            Self::ValidationEvidenceInvalid => "validation_evidence_invalid",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ReviewArtifact {
    pub(crate) schema_version: u8,
    pub(crate) patch_id: String,
    pub(crate) result: String,
    pub(crate) reviewed_vendor_hashes: BTreeMap<String, String>,
    pub(crate) reviewed_payload_locators: BTreeMap<String, GitBlobLocator>,
    pub(crate) reviewed_payload_hashes: BTreeMap<String, String>,
    pub(crate) validations: Vec<ReviewValidation>,
    pub(crate) reviewer: String,
    pub(crate) reviewed_at: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ReviewValidation {
    pub(crate) kind: ReviewValidationKind,
    pub(crate) evidence: EvidenceRef,
    pub(crate) result: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReviewValidationKind {
    Test,
    ThemeCheck,
    BehaviorSmoke,
    DesignReview,
    Readback,
    Other,
}

impl ReviewValidationKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::ThemeCheck => "theme-check",
            Self::BehaviorSmoke => "behavior-smoke",
            Self::DesignReview => "design-review",
            Self::Readback => "readback",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FrozenNestedEvidence {
    pub(crate) reference: EvidenceRef,
    pub(crate) raw_bytes: Vec<u8>,
    pub(crate) raw_sha256: String,
}

#[derive(Debug)]
pub(crate) struct ReviewEvidenceReaderError {
    category: &'static str,
    context: &'static str,
}

impl ReviewEvidenceReaderError {
    fn new(category: &'static str, context: &'static str) -> Self {
        Self { category, context }
    }

    pub(crate) fn category(&self) -> &'static str {
        self.category
    }
}

impl fmt::Display for ReviewEvidenceReaderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category, self.context)
    }
}

impl std::error::Error for ReviewEvidenceReaderError {}

pub(crate) fn freeze_patch_review_evidence(
    project_root: &Path,
    patches: &[Patch],
) -> Result<FrozenReviewEvidenceSet, ReviewEvidenceReaderError> {
    #[cfg(not(unix))]
    {
        let _ = (project_root, patches);
        Err(ReviewEvidenceReaderError::new(
            "review_evidence_identity_unsupported",
            "equivalent filesystem identity is unsupported",
        ))
    }

    #[cfg(unix)]
    freeze_patch_review_evidence_inner(project_root, patches, None)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReviewEvidenceHookPoint {
    AfterFileRead,
}

#[cfg(test)]
fn freeze_patch_review_evidence_with_hook<F>(
    project_root: &Path,
    patches: &[Patch],
    hook: F,
) -> Result<FrozenReviewEvidenceSet, ReviewEvidenceReaderError>
where
    F: FnMut(ReviewEvidenceHookPoint, &str) + 'static,
{
    #[cfg(not(unix))]
    {
        let _ = hook;
        freeze_patch_review_evidence(project_root, patches)
    }

    #[cfg(unix)]
    {
        freeze_patch_review_evidence_inner(project_root, patches, Some(Box::new(hook)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReviewArtifact {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    #[serde(rename = "patchId")]
    patch_id: String,
    result: String,
    #[serde(rename = "reviewedVendorHashes")]
    reviewed_vendor_hashes: UniqueMap<String>,
    #[serde(rename = "reviewedPayloadLocators")]
    reviewed_payload_locators: UniqueMap<RawGitBlobLocator>,
    #[serde(rename = "reviewedPayloadHashes")]
    reviewed_payload_hashes: UniqueMap<String>,
    validations: Vec<RawReviewValidation>,
    reviewer: String,
    #[serde(rename = "reviewedAt")]
    reviewed_at: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGitBlobLocator {
    kind: String,
    #[serde(rename = "objectId")]
    object_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReviewValidation {
    kind: String,
    evidence: RawEvidenceRef,
    result: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEvidenceRef {
    path: String,
    sha256: String,
}

struct UniqueMap<Value>(BTreeMap<String, Value>);

impl<'de, Value> Deserialize<'de> for UniqueMap<Value>
where
    Value: Deserialize<'de>,
{
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        deserializer.deserialize_map(UniqueMapVisitor(PhantomData))
    }
}

struct UniqueMapVisitor<Value>(PhantomData<Value>);

impl<'de, Value> Visitor<'de> for UniqueMapVisitor<Value>
where
    Value: Deserialize<'de>,
{
    type Value = UniqueMap<Value>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object with unique keys")
    }

    fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
    where
        Access: MapAccess<'de>,
    {
        let mut values = BTreeMap::new();
        while let Some((key, value)) = access.next_entry::<String, Value>()? {
            if values.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate dynamic map key"));
            }
        }
        Ok(UniqueMap(values))
    }
}

fn parse_review_artifact(bytes: &[u8], patch: &Patch) -> Result<ReviewArtifact, ()> {
    let raw: RawReviewArtifact = serde_json::from_slice(bytes).map_err(|_| ())?;
    if raw.schema_version != 2
        || raw.patch_id != patch.id
        || raw.result != "approved"
        || raw.reviewer.trim().is_empty()
        || !is_exact_utc_timestamp(&raw.reviewed_at)
    {
        return Err(());
    }

    let reviewed_vendor_hashes = raw.reviewed_vendor_hashes.0;
    let reviewed_payload_hashes = raw.reviewed_payload_hashes.0;
    let raw_payload_locators = raw.reviewed_payload_locators.0;
    if reviewed_vendor_hashes.is_empty()
        || reviewed_payload_hashes.is_empty()
        || raw_payload_locators.is_empty()
    {
        return Err(());
    }
    validate_hash_map(&reviewed_vendor_hashes)?;
    validate_hash_map(&reviewed_payload_hashes)?;

    let mut reviewed_payload_locators = BTreeMap::new();
    for (path, locator) in raw_payload_locators {
        if !is_canonical_overlay_payload_path(&path)
            || locator.kind != "git-blob"
            || !is_full_object_id(&locator.object_id)
        {
            return Err(());
        }
        reviewed_payload_locators.insert(
            path,
            GitBlobLocator {
                object_id: locator.object_id,
            },
        );
    }

    let expected_vendor_hashes = patch
        .changes
        .iter()
        .map(|change| (change.path.clone(), change.old_vendor.sha256.clone()))
        .collect::<BTreeMap<_, _>>();
    let expected_payload_locators = patch
        .changes
        .iter()
        .map(|change| (change.path.clone(), change.current_patched.locator.clone()))
        .collect::<BTreeMap<_, _>>();
    let expected_payload_hashes = patch
        .changes
        .iter()
        .map(|change| (change.path.clone(), change.current_patched.sha256.clone()))
        .collect::<BTreeMap<_, _>>();
    if reviewed_vendor_hashes != expected_vendor_hashes
        || reviewed_payload_locators != expected_payload_locators
        || reviewed_payload_hashes != expected_payload_hashes
    {
        return Err(());
    }

    if raw.validations.is_empty() {
        return Err(());
    }
    let mut evidence_paths = std::collections::BTreeSet::new();
    let mut evidence_refs = std::collections::BTreeSet::new();
    let mut validations = Vec::with_capacity(raw.validations.len());
    for validation in raw.validations {
        let kind = ReviewValidationKind::parse(&validation.kind).ok_or(())?;
        if validation.result != "pass"
            || !is_canonical_evidence_path(&validation.evidence.path)
            || !is_sha256(&validation.evidence.sha256)
        {
            return Err(());
        }
        let evidence = EvidenceRef {
            path: validation.evidence.path,
            sha256: validation.evidence.sha256,
        };
        if !evidence_paths.insert(evidence.path.clone()) || !evidence_refs.insert(evidence.clone())
        {
            return Err(());
        }
        validations.push(ReviewValidation {
            kind,
            evidence,
            result: validation.result,
        });
    }

    Ok(ReviewArtifact {
        schema_version: raw.schema_version,
        patch_id: raw.patch_id,
        result: raw.result,
        reviewed_vendor_hashes,
        reviewed_payload_locators,
        reviewed_payload_hashes,
        validations,
        reviewer: raw.reviewer,
        reviewed_at: raw.reviewed_at,
    })
}

fn validate_hash_map(values: &BTreeMap<String, String>) -> Result<(), ()> {
    for (path, sha256) in values {
        if !is_canonical_overlay_payload_path(path) || !is_sha256(sha256) {
            return Err(());
        }
    }
    Ok(())
}

impl ReviewValidationKind {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "test" => Some(Self::Test),
            "theme-check" => Some(Self::ThemeCheck),
            "behavior-smoke" => Some(Self::BehaviorSmoke),
            "design-review" => Some(Self::DesignReview),
            "readback" => Some(Self::Readback),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

fn is_exact_utc_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 20
        || !bytes.is_ascii()
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return false;
    }
    let Some(year) = decimal(&bytes[0..4]) else {
        return false;
    };
    let Some(month) = decimal(&bytes[5..7]) else {
        return false;
    };
    let Some(day) = decimal(&bytes[8..10]) else {
        return false;
    };
    let Some(hour) = decimal(&bytes[11..13]) else {
        return false;
    };
    let Some(minute) = decimal(&bytes[14..16]) else {
        return false;
    };
    let Some(second) = decimal(&bytes[17..19]) else {
        return false;
    };
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let leap_year = year % 400 == 0 || (year % 4 == 0 && year % 100 != 0);
    let month_days = match month {
        2 if leap_year => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=month_days).contains(&day)
}

fn decimal(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0_u32, |value, byte| {
        if byte.is_ascii_digit() {
            Some(value * 10 + u32::from(byte - b'0'))
        } else {
            None
        }
    })
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CapabilityReadError {
    Missing,
    Invalid,
}

#[cfg(unix)]
type ReviewEvidenceHook = dyn FnMut(ReviewEvidenceHookPoint, &str);

#[cfg(unix)]
struct EvidenceReader {
    root: Dir,
    root_path: PathBuf,
    root_metadata: Metadata,
    hook: Option<Box<ReviewEvidenceHook>>,
}

#[cfg(unix)]
impl EvidenceReader {
    fn pin(
        root_path: &Path,
        hook: Option<Box<ReviewEvidenceHook>>,
    ) -> Result<Self, ReviewEvidenceReaderError> {
        let before = std::fs::symlink_metadata(root_path)
            .map(Metadata::from_just_metadata)
            .map_err(|_| project_root_error())?;
        if before.is_symlink() || !before.is_dir() {
            return Err(project_root_error());
        }
        let root = Dir::open_ambient_dir(root_path, ambient_authority())
            .map_err(|_| project_root_error())?;
        let opened = root.dir_metadata().map_err(|_| project_root_error())?;
        ensure_same_metadata(&before, &opened).map_err(|_| project_root_error())?;
        let current = std::fs::symlink_metadata(root_path)
            .map(Metadata::from_just_metadata)
            .map_err(|_| project_root_error())?;
        ensure_same_metadata(&before, &current).map_err(|_| project_root_error())?;
        Ok(Self {
            root,
            root_path: root_path.to_owned(),
            root_metadata: before,
            hook,
        })
    }

    fn read(&mut self, relative: &str) -> Result<Vec<u8>, CapabilityReadError> {
        let components = relative.split('/').collect::<Vec<_>>();
        let root = self
            .root
            .try_clone()
            .map_err(|_| CapabilityReadError::Invalid)?;
        self.read_components(&root, &components, "")
    }

    fn read_components(
        &mut self,
        directory: &Dir,
        components: &[&str],
        parent: &str,
    ) -> Result<Vec<u8>, CapabilityReadError> {
        let Some((component, rest)) = components.split_first() else {
            return Err(CapabilityReadError::Invalid);
        };
        let relative = if parent.is_empty() {
            (*component).to_owned()
        } else {
            format!("{parent}/{component}")
        };
        let entry = exact_entry(directory, component)?;
        let name = entry.file_name();
        let before = directory
            .symlink_metadata(&name)
            .map_err(|_| CapabilityReadError::Invalid)?;
        if before.is_symlink() {
            return Err(CapabilityReadError::Invalid);
        }

        if rest.is_empty() {
            if !before.is_file() {
                return Err(CapabilityReadError::Invalid);
            }
            let mut opened = entry.open().map_err(|_| CapabilityReadError::Invalid)?;
            let opened_metadata = opened
                .metadata()
                .map_err(|_| CapabilityReadError::Invalid)?;
            ensure_same_metadata(&before, &opened_metadata)
                .map_err(|_| CapabilityReadError::Invalid)?;
            verify_path(directory, &name, &before)?;

            let mut bytes = Vec::new();
            opened
                .read_to_end(&mut bytes)
                .map_err(|_| CapabilityReadError::Invalid)?;
            if bytes.len() as u64 != before.len() {
                return Err(CapabilityReadError::Invalid);
            }
            if let Some(hook) = self.hook.as_deref_mut() {
                hook(ReviewEvidenceHookPoint::AfterFileRead, &relative);
            }
            let after_handle = opened
                .metadata()
                .map_err(|_| CapabilityReadError::Invalid)?;
            ensure_same_metadata(&before, &after_handle)
                .map_err(|_| CapabilityReadError::Invalid)?;
            verify_path(directory, &name, &before)?;
            return Ok(bytes);
        }

        if !before.is_dir() {
            return Err(CapabilityReadError::Invalid);
        }
        let child = entry.open_dir().map_err(|_| CapabilityReadError::Invalid)?;
        let opened = child
            .dir_metadata()
            .map_err(|_| CapabilityReadError::Invalid)?;
        ensure_same_metadata(&before, &opened).map_err(|_| CapabilityReadError::Invalid)?;
        verify_path(directory, &name, &before)?;
        let result = self.read_components(&child, rest, &relative);
        let after_handle = child
            .dir_metadata()
            .map_err(|_| CapabilityReadError::Invalid)?;
        ensure_same_metadata(&before, &after_handle).map_err(|_| CapabilityReadError::Invalid)?;
        verify_path(directory, &name, &before)?;
        result
    }

    fn verify_root(&self) -> Result<(), ReviewEvidenceReaderError> {
        let after_handle = self.root.dir_metadata().map_err(|_| project_root_error())?;
        ensure_same_metadata(&self.root_metadata, &after_handle)
            .map_err(|_| project_root_error())?;
        let after_path = std::fs::symlink_metadata(&self.root_path)
            .map(Metadata::from_just_metadata)
            .map_err(|_| project_root_error())?;
        ensure_same_metadata(&self.root_metadata, &after_path).map_err(|_| project_root_error())
    }
}

#[cfg(unix)]
fn exact_entry(directory: &Dir, expected: &str) -> Result<DirEntry, CapabilityReadError> {
    let entries = directory
        .entries()
        .map_err(|_| CapabilityReadError::Invalid)?;
    let mut case_fold_match = false;
    for entry in entries {
        let entry = entry.map_err(|_| CapabilityReadError::Invalid)?;
        let name = entry.file_name();
        if name == std::ffi::OsStr::new(expected) {
            return Ok(entry);
        }
        if name
            .to_str()
            .is_some_and(|value| value.eq_ignore_ascii_case(expected))
        {
            case_fold_match = true;
        }
    }
    if case_fold_match {
        Err(CapabilityReadError::Invalid)
    } else {
        Err(CapabilityReadError::Missing)
    }
}

#[cfg(unix)]
fn verify_path(
    directory: &Dir,
    name: &std::ffi::OsStr,
    before: &Metadata,
) -> Result<(), CapabilityReadError> {
    let current = directory
        .symlink_metadata(name)
        .map_err(|_| CapabilityReadError::Invalid)?;
    ensure_same_metadata(before, &current).map_err(|_| CapabilityReadError::Invalid)
}

fn project_root_error() -> ReviewEvidenceReaderError {
    ReviewEvidenceReaderError::new(
        "review_evidence_project_root_invalid",
        "project root identity is invalid",
    )
}

#[cfg(unix)]
fn freeze_patch_review_evidence_inner(
    project_root: &Path,
    patches: &[Patch],
    hook: Option<Box<ReviewEvidenceHook>>,
) -> Result<FrozenReviewEvidenceSet, ReviewEvidenceReaderError> {
    let mut reader = EvidenceReader::pin(project_root, hook)?;
    let mut entries = Vec::new();
    for patch in patches {
        for reference in &patch.validation_evidence {
            entries.push(freeze_one_review(&mut reader, patch, reference));
        }
    }
    reader.verify_root()?;
    Ok(FrozenReviewEvidenceSet { entries })
}

#[cfg(unix)]
fn freeze_one_review(
    reader: &mut EvidenceReader,
    patch: &Patch,
    reference: &EvidenceRef,
) -> FrozenReviewEvidenceEntry {
    let top_invalid = |code| {
        FrozenReviewEvidenceEntry::Invalid(InvalidReviewEvidence {
            patch_id: patch.id.clone(),
            reference: reference.clone(),
            frozen: None,
            issues: vec![ReviewEvidenceIssue {
                code,
                reference: reference.clone(),
            }],
        })
    };
    if !is_canonical_evidence_path(&reference.path) || !is_sha256(&reference.sha256) {
        return top_invalid(ReviewEvidenceIssueCode::ReviewEvidenceInvalid);
    }
    let raw_bytes = match reader.read(&reference.path) {
        Ok(bytes) => bytes,
        Err(CapabilityReadError::Missing) => {
            return top_invalid(ReviewEvidenceIssueCode::ReviewEvidenceMissing);
        }
        Err(CapabilityReadError::Invalid) => {
            return top_invalid(ReviewEvidenceIssueCode::ReviewEvidenceInvalid);
        }
    };
    let raw_sha256 = digest(&raw_bytes);
    if raw_sha256 != reference.sha256 {
        return top_invalid(ReviewEvidenceIssueCode::ReviewEvidenceInvalid);
    }
    let artifact = match parse_review_artifact(&raw_bytes, patch) {
        Ok(artifact) => artifact,
        Err(()) => return top_invalid(ReviewEvidenceIssueCode::ReviewEvidenceInvalid),
    };

    let mut nested_evidence = Vec::new();
    let mut issues = Vec::new();
    for validation in &artifact.validations {
        let nested_reference = &validation.evidence;
        match reader.read(&nested_reference.path) {
            Ok(bytes) => {
                let raw_sha256 = digest(&bytes);
                if raw_sha256 == nested_reference.sha256 {
                    nested_evidence.push(FrozenNestedEvidence {
                        reference: nested_reference.clone(),
                        raw_bytes: bytes,
                        raw_sha256,
                    });
                } else {
                    issues.push(ReviewEvidenceIssue {
                        code: ReviewEvidenceIssueCode::ValidationEvidenceInvalid,
                        reference: nested_reference.clone(),
                    });
                }
            }
            Err(CapabilityReadError::Missing) => issues.push(ReviewEvidenceIssue {
                code: ReviewEvidenceIssueCode::ValidationEvidenceMissing,
                reference: nested_reference.clone(),
            }),
            Err(CapabilityReadError::Invalid) => issues.push(ReviewEvidenceIssue {
                code: ReviewEvidenceIssueCode::ValidationEvidenceInvalid,
                reference: nested_reference.clone(),
            }),
        }
    }
    let frozen = FrozenReviewEvidence {
        patch_id: patch.id.clone(),
        reference: reference.clone(),
        artifact,
        raw_bytes,
        raw_sha256,
        nested_evidence,
    };
    if issues.is_empty() {
        FrozenReviewEvidenceEntry::Verified(frozen)
    } else {
        FrozenReviewEvidenceEntry::Invalid(InvalidReviewEvidence {
            patch_id: patch.id.clone(),
            reference: reference.clone(),
            frozen: Some(frozen),
            issues,
        })
    }
}

#[cfg(all(test, not(unix)))]
mod non_unix_tests {
    use super::*;

    #[test]
    fn fails_closed_before_any_review_evidence_read() {
        let error =
            freeze_patch_review_evidence(Path::new("definitely-missing-review-evidence-root"), &[])
                .expect_err("non-Unix must fail before reading the project root");

        assert_eq!(error.category(), "review_evidence_identity_unsupported");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::composition::patch_registry::{
        CurrentPatchedAnchor, DeclaredState, EvidenceRef, GitBlobLocator, GitObjectLocator,
        OldVendorAnchor, Patch, PatchChange, PatchScope, Placement, Risk,
    };
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    const NESTED_BYTES: &[u8] = b"neutral validation\n";
    const NESTED_SHA256: &str = "7ea55d6c7262fd156f69189898d3bee048b506d7c16ae6f234eb9d7d81b77b3b";
    const VALID_ARTIFACT_SHA256: &str =
        "bc284c390463a4abde5385f5eff27b338c091e263dd97ad1a17055f2a57cee7c";
    const VALID_ARTIFACT: &[u8] = b"{\"schemaVersion\":2,\"patchId\":\"foundation-review\",\"result\":\"approved\",\"reviewedVendorHashes\":{\"sections/foundation.liquid\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"},\"reviewedPayloadLocators\":{\"sections/foundation.liquid\":{\"kind\":\"git-blob\",\"objectId\":\"2222222222222222222222222222222222222222\"}},\"reviewedPayloadHashes\":{\"sections/foundation.liquid\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"},\"validations\":[{\"kind\":\"test\",\"evidence\":{\"path\":\"ops/reviews/validation.txt\",\"sha256\":\"7ea55d6c7262fd156f69189898d3bee048b506d7c16ae6f234eb9d7d81b77b3b\"},\"result\":\"pass\"}],\"reviewer\":\"  review-team  \",\"reviewedAt\":\"2024-02-29T23:59:59Z\"}\n";
    const VALID_VALIDATION: &str = "{\"kind\":\"test\",\"evidence\":{\"path\":\"ops/reviews/validation.txt\",\"sha256\":\"7ea55d6c7262fd156f69189898d3bee048b506d7c16ae6f234eb9d7d81b77b3b\"},\"result\":\"pass\"}";

    fn sha256(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn write(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("fixture path has parent"))
            .expect("create fixture parent");
        fs::write(path, bytes).expect("write fixture");
    }

    fn evidence_ref(path: &str, bytes: &[u8]) -> EvidenceRef {
        EvidenceRef {
            path: path.to_owned(),
            sha256: sha256(bytes),
        }
    }

    fn valid_patch() -> Patch {
        Patch {
            id: "foundation-review".to_owned(),
            declared_state: DeclaredState::Active,
            placement: Placement::OverlayReplacement,
            scope: PatchScope {
                stores: vec!["alpha-store".to_owned()],
                all_stores: false,
            },
            reason: "neutral reason".to_owned(),
            risk: Risk::Medium,
            changes: vec![PatchChange {
                path: "sections/foundation.liquid".to_owned(),
                old_vendor: OldVendorAnchor {
                    locator: GitObjectLocator {
                        revision: "1111111111111111111111111111111111111111".to_owned(),
                        tree_path: "src/sections/foundation.liquid".to_owned(),
                    },
                    sha256: "a".repeat(64),
                },
                current_patched: CurrentPatchedAnchor {
                    locator: GitBlobLocator {
                        object_id: "2".repeat(40),
                    },
                    sha256: "b".repeat(64),
                },
            }],
            validation_evidence: vec![EvidenceRef {
                path: "ops/reviews/foundation-review.json".to_owned(),
                sha256: VALID_ARTIFACT_SHA256.to_owned(),
            }],
            exit_condition: "neutral exit".to_owned(),
        }
    }

    fn freeze_fixture(root: &Path, artifact: &[u8]) -> FrozenReviewEvidenceSet {
        write(root, "ops/reviews/foundation-review.json", artifact);
        write(root, "ops/reviews/validation.txt", NESTED_BYTES);
        let mut patch = valid_patch();
        patch.validation_evidence[0] = evidence_ref("ops/reviews/foundation-review.json", artifact);
        freeze_patch_review_evidence(root, &[patch]).expect("pin project root")
    }

    fn assert_single_invalid(artifact: &[u8], code: &str) {
        let temp = TempDir::new().expect("tempdir");
        let frozen = freeze_fixture(temp.path(), artifact);
        assert_eq!(frozen.entries.len(), 1);
        match &frozen.entries[0] {
            FrozenReviewEvidenceEntry::Invalid(invalid) => {
                assert_eq!(invalid.issues.len(), 1);
                assert_eq!(invalid.issues[0].code.as_str(), code);
            }
            FrozenReviewEvidenceEntry::Verified(_) => panic!("invalid artifact was accepted"),
        }
    }

    fn replaced(from: &str, to: &str) -> Vec<u8> {
        let raw = std::str::from_utf8(VALID_ARTIFACT).expect("fixture is UTF-8");
        let replaced = raw.replacen(from, to, 1);
        assert_ne!(replaced, raw, "replacement must change fixture");
        replaced.into_bytes()
    }

    #[test]
    fn freezes_valid_v2_artifact_and_exact_nested_bytes() {
        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        write(temp.path(), "ops/reviews/validation.txt", NESTED_BYTES);

        let frozen = freeze_patch_review_evidence(temp.path(), &[valid_patch()])
            .expect("freeze review evidence");

        assert_eq!(frozen.entries.len(), 1);
        let FrozenReviewEvidenceEntry::Verified(verified) = &frozen.entries[0] else {
            panic!("valid artifact was rejected");
        };
        assert_eq!(verified.patch_id, "foundation-review");
        assert_eq!(
            verified.reference.path,
            "ops/reviews/foundation-review.json"
        );
        assert_eq!(verified.raw_bytes, VALID_ARTIFACT);
        assert_eq!(verified.raw_sha256, VALID_ARTIFACT_SHA256);
        assert_eq!(verified.artifact.schema_version, 2);
        assert_eq!(verified.artifact.patch_id, "foundation-review");
        assert_eq!(verified.artifact.result, "approved");
        assert_eq!(
            verified
                .artifact
                .reviewed_vendor_hashes
                .get("sections/foundation.liquid")
                .map(String::as_str),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            verified
                .artifact
                .reviewed_payload_locators
                .get("sections/foundation.liquid")
                .map(|locator| locator.object_id.as_str()),
            Some("2222222222222222222222222222222222222222")
        );
        assert_eq!(
            verified
                .artifact
                .reviewed_payload_hashes
                .get("sections/foundation.liquid")
                .map(String::as_str),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(verified.artifact.validations.len(), 1);
        assert_eq!(verified.artifact.validations[0].kind.as_str(), "test");
        assert_eq!(verified.artifact.reviewer, "  review-team  ");
        assert_eq!(verified.artifact.reviewed_at, "2024-02-29T23:59:59Z");
        assert_eq!(verified.nested_evidence.len(), 1);
        assert_eq!(verified.nested_evidence[0].raw_bytes, NESTED_BYTES);
        assert_eq!(verified.nested_evidence[0].raw_sha256, NESTED_SHA256);
    }

    #[test]
    fn records_every_top_level_ref_even_after_success() {
        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        write(temp.path(), "ops/reviews/validation.txt", NESTED_BYTES);
        let mut patch = valid_patch();
        patch.validation_evidence.push(EvidenceRef {
            path: "specs/reviews/missing.json".to_owned(),
            sha256: "c".repeat(64),
        });
        write(temp.path(), "specs/reviews/invalid.json", b"{}\n");
        patch
            .validation_evidence
            .push(evidence_ref("specs/reviews/invalid.json", b"{}\n"));

        let frozen =
            freeze_patch_review_evidence(temp.path(), &[patch]).expect("freeze review evidence");

        assert!(matches!(
            frozen.entries[0],
            FrozenReviewEvidenceEntry::Verified(_)
        ));
        let FrozenReviewEvidenceEntry::Invalid(second) = &frozen.entries[1] else {
            panic!("missing second ref was accepted");
        };
        assert_eq!(second.issues[0].code.as_str(), "review_evidence_missing");
        let FrozenReviewEvidenceEntry::Invalid(third) = &frozen.entries[2] else {
            panic!("invalid third ref was accepted");
        };
        assert_eq!(third.issues[0].code.as_str(), "review_evidence_invalid");
    }

    #[test]
    fn rejects_top_level_exact_object_violations() {
        let cases = [
            replaced(
                "{\"schemaVersion\":2",
                "{\"unknown\":true,\"schemaVersion\":2",
            ),
            replaced(
                "{\"schemaVersion\":2",
                "{\"schemaVersion\":2,\"schemaVersion\":2",
            ),
            replaced(",\"reviewedAt\":\"2024-02-29T23:59:59Z\"", ""),
            replaced("\"reviewer\":\"  review-team  \"", "\"reviewer\":null"),
            replaced("\"schemaVersion\":2", "\"schemaVersion\":\"2\""),
            {
                let mut trailing = VALID_ARTIFACT.to_vec();
                trailing.extend_from_slice(b"{}\n");
                trailing
            },
        ];
        for artifact in cases {
            assert_single_invalid(&artifact, "review_evidence_invalid");
        }
    }

    #[test]
    fn rejects_duplicate_keys_in_each_dynamic_map() {
        let cases = [
            replaced(
                "{\"sections/foundation.liquid\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}",
                "{\"sections/foundation.liquid\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"sections/foundation.liquid\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}",
            ),
            replaced(
                "{\"sections/foundation.liquid\":{\"kind\":\"git-blob\",\"objectId\":\"2222222222222222222222222222222222222222\"}}",
                "{\"sections/foundation.liquid\":{\"kind\":\"git-blob\",\"objectId\":\"2222222222222222222222222222222222222222\"},\"sections/foundation.liquid\":{\"kind\":\"git-blob\",\"objectId\":\"2222222222222222222222222222222222222222\"}}",
            ),
            replaced(
                "{\"sections/foundation.liquid\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"}",
                "{\"sections/foundation.liquid\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\"sections/foundation.liquid\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"}",
            ),
        ];
        for artifact in cases {
            assert_single_invalid(&artifact, "review_evidence_invalid");
        }
    }

    #[test]
    fn rejects_locator_validation_and_nested_ref_object_violations() {
        let cases = [
            replaced(
                "\"kind\":\"git-blob\",\"objectId\"",
                "\"kind\":\"git-blob\",\"kind\":\"git-blob\",\"objectId\"",
            ),
            replaced(
                "\"kind\":\"git-blob\",\"objectId\"",
                "\"kind\":\"git-blob\",\"extra\":true,\"objectId\"",
            ),
            replaced(
                "{\"kind\":\"git-blob\",\"objectId\":\"2222222222222222222222222222222222222222\"}",
                "null",
            ),
            replaced(
                "{\"kind\":\"test\",\"evidence\"",
                "{\"kind\":\"test\",\"kind\":\"test\",\"evidence\"",
            ),
            replaced(
                "{\"kind\":\"test\",\"evidence\"",
                "{\"kind\":\"test\",\"extra\":true,\"evidence\"",
            ),
            replaced(
                "{\"kind\":\"test\",\"evidence\":{",
                "{\"kind\":\"test\",\"evidence\":null,\"discarded\":{",
            ),
            replaced(
                "{\"path\":\"ops/reviews/validation.txt\",\"sha256\"",
                "{\"path\":\"ops/reviews/validation.txt\",\"path\":\"ops/reviews/validation.txt\",\"sha256\"",
            ),
            replaced(
                "{\"path\":\"ops/reviews/validation.txt\",\"sha256\"",
                "{\"path\":\"ops/reviews/validation.txt\",\"extra\":true,\"sha256\"",
            ),
            replaced(
                "\"evidence\":{\"path\":\"ops/reviews/validation.txt\",\"sha256\":\"7ea55d6c7262fd156f69189898d3bee048b506d7c16ae6f234eb9d7d81b77b3b\"}",
                "\"evidence\":null",
            ),
            replaced(
                "\"path\":\"ops/reviews/validation.txt\"",
                "\"path\":\"other/reviews/validation.txt\"",
            ),
            replaced(
                "7ea55d6c7262fd156f69189898d3bee048b506d7c16ae6f234eb9d7d81b77b3b",
                "7EA55D6C7262FD156F69189898D3BEE048B506D7C16AE6F234EB9D7D81B77B3B",
            ),
            replaced(VALID_VALIDATION, "null"),
        ];
        for artifact in cases {
            assert_single_invalid(&artifact, "review_evidence_invalid");
        }
    }

    #[test]
    fn rejects_empty_mismatched_or_invalid_review_maps() {
        let cases = [
            replaced(
                "{\"sections/foundation.liquid\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}",
                "{}",
            ),
            replaced(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            ),
            replaced("sections/foundation.liquid", "Sections/foundation.liquid"),
            replaced(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            ),
            replaced(
                "{\"sections/foundation.liquid\":{\"kind\":\"git-blob\",\"objectId\":\"2222222222222222222222222222222222222222\"}}",
                "{}",
            ),
            replaced("\"kind\":\"git-blob\"", "\"kind\":\"git-object\""),
            replaced(
                "2222222222222222222222222222222222222222",
                "222222222222222222222222222222222222222",
            ),
            replaced(
                "2222222222222222222222222222222222222222",
                "3333333333333333333333333333333333333333",
            ),
            replaced(
                "{\"sections/foundation.liquid\":\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"}",
                "{}",
            ),
            replaced(
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            ),
        ];
        for artifact in cases {
            assert_single_invalid(&artifact, "review_evidence_invalid");
        }
    }

    #[test]
    fn validates_kind_result_reviewer_patch_and_schema_contract() {
        for kind in [
            "test",
            "theme-check",
            "behavior-smoke",
            "design-review",
            "readback",
            "other",
        ] {
            let artifact = if kind == "test" {
                VALID_ARTIFACT.to_vec()
            } else {
                replaced("\"kind\":\"test\"", &format!("\"kind\":\"{kind}\""))
            };
            let temp = TempDir::new().expect("tempdir");
            let frozen = freeze_fixture(temp.path(), &artifact);
            assert!(matches!(
                frozen.entries[0],
                FrozenReviewEvidenceEntry::Verified(_)
            ));
        }
        for invalid_kind in ["", "Test", "lint", "behavior_smoke"] {
            let artifact = replaced("\"kind\":\"test\"", &format!("\"kind\":\"{invalid_kind}\""));
            assert_single_invalid(&artifact, "review_evidence_invalid");
        }
        for artifact in [
            replaced(
                &format!("\"validations\":[{VALID_VALIDATION}]"),
                "\"validations\":[]",
            ),
            replaced("\"result\":\"pass\"", "\"result\":\"fail\""),
            replaced("\"reviewer\":\"  review-team  \"", "\"reviewer\":\"   \""),
            replaced(
                "\"patchId\":\"foundation-review\"",
                "\"patchId\":\"other-review\"",
            ),
            replaced("\"schemaVersion\":2", "\"schemaVersion\":1"),
            replaced("\"result\":\"approved\"", "\"result\":\"rejected\""),
        ] {
            assert_single_invalid(&artifact, "review_evidence_invalid");
        }
    }

    #[test]
    fn validates_exact_utc_gregorian_timestamp_boundaries() {
        for valid in [
            "0000-01-01T00:00:00Z",
            "0000-02-29T00:00:00Z",
            "2000-02-29T00:00:00Z",
            "2023-02-28T23:59:59Z",
            "2024-04-30T12:30:45Z",
            "2024-12-31T23:59:59Z",
        ] {
            let artifact = replaced("2024-02-29T23:59:59Z", valid);
            let temp = TempDir::new().expect("tempdir");
            let frozen = freeze_fixture(temp.path(), &artifact);
            assert!(matches!(
                frozen.entries[0],
                FrozenReviewEvidenceEntry::Verified(_)
            ));
        }
        for invalid in [
            "1900-02-29T00:00:00Z",
            "2023-02-29T00:00:00Z",
            "2024-00-01T00:00:00Z",
            "2024-13-01T00:00:00Z",
            "2024-04-31T00:00:00Z",
            "2024-01-00T00:00:00Z",
            "2024-01-32T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01T00:60:00Z",
            "2024-01-01T00:00:60Z",
            "2024-01-01T00:00:00.1Z",
            "2024-01-01T00:00:00+00:00",
            "2024-1-01T00:00:00Z",
            "202x-01-01T00:00:00Z",
            "202/-01-01T00:00:00Z",
        ] {
            let artifact = replaced("2024-02-29T23:59:59Z", invalid);
            assert_single_invalid(&artifact, "review_evidence_invalid");
        }
    }

    #[test]
    fn rejects_nested_duplicates_missing_files_and_hash_mismatch() {
        let duplicate_path = replaced(
            "}],\"reviewer\"",
            "},{\"kind\":\"other\",\"evidence\":{\"path\":\"ops/reviews/validation.txt\",\"sha256\":\"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\"},\"result\":\"pass\"}],\"reviewer\"",
        );
        assert_single_invalid(&duplicate_path, "review_evidence_invalid");

        let duplicate_ref = replaced(
            "}],\"reviewer\"",
            "},{\"kind\":\"other\",\"evidence\":{\"path\":\"ops/reviews/validation.txt\",\"sha256\":\"7ea55d6c7262fd156f69189898d3bee048b506d7c16ae6f234eb9d7d81b77b3b\"},\"result\":\"pass\"}],\"reviewer\"",
        );
        assert_single_invalid(&duplicate_ref, "review_evidence_invalid");

        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        let frozen = freeze_patch_review_evidence(temp.path(), &[valid_patch()])
            .expect("freeze missing nested evidence");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("missing nested evidence was accepted");
        };
        assert_eq!(
            invalid.issues[0].code.as_str(),
            "validation_evidence_missing"
        );

        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        write(temp.path(), "ops/reviews/validation.txt", b"wrong bytes\n");
        let frozen = freeze_patch_review_evidence(temp.path(), &[valid_patch()])
            .expect("freeze mismatched nested evidence");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("mismatched nested evidence was accepted");
        };
        assert_eq!(
            invalid.issues[0].code.as_str(),
            "validation_evidence_invalid"
        );
    }

    #[test]
    fn reads_every_distinct_nested_ref_before_returning_issues() {
        let artifact = replaced(
            "}],\"reviewer\"",
            "},{\"kind\":\"other\",\"evidence\":{\"path\":\"specs/reviews/second.txt\",\"sha256\":\"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\"},\"result\":\"pass\"}],\"reviewer\"",
        );
        let temp = TempDir::new().expect("tempdir");
        write(temp.path(), "ops/reviews/foundation-review.json", &artifact);
        let mut patch = valid_patch();
        patch.validation_evidence[0] =
            evidence_ref("ops/reviews/foundation-review.json", &artifact);

        let frozen =
            freeze_patch_review_evidence(temp.path(), &[patch]).expect("freeze all nested refs");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("missing nested refs were accepted");
        };
        assert_eq!(invalid.issues.len(), 2);
        assert_eq!(
            invalid.issues[0].reference.path,
            "ops/reviews/validation.txt"
        );
        assert_eq!(invalid.issues[1].reference.path, "specs/reviews/second.txt");
    }

    #[test]
    fn distinguishes_top_level_raw_hash_mismatch() {
        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        let mut patch = valid_patch();
        patch.validation_evidence[0].sha256 = "d".repeat(64);
        let frozen = freeze_patch_review_evidence(temp.path(), &[patch])
            .expect("freeze top-level hash mismatch");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("top-level hash mismatch was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_nonregular_casefold_and_missing_components() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().expect("tempdir");
        write(temp.path(), "outside.json", VALID_ARTIFACT);
        fs::create_dir_all(temp.path().join("ops/reviews")).expect("create fixture dirs");
        symlink(
            temp.path().join("outside.json"),
            temp.path().join("ops/reviews/foundation-review.json"),
        )
        .expect("create final symlink");
        let frozen =
            freeze_patch_review_evidence(temp.path(), &[valid_patch()]).expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("final symlink was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");

        let temp = TempDir::new().expect("tempdir");
        fs::create_dir_all(temp.path().join("real/reviews")).expect("create real ancestor");
        symlink(temp.path().join("real"), temp.path().join("ops"))
            .expect("create ancestor symlink");
        let frozen =
            freeze_patch_review_evidence(temp.path(), &[valid_patch()]).expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("ancestor symlink was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");

        let temp = TempDir::new().expect("tempdir");
        fs::create_dir_all(temp.path().join("ops/reviews/foundation-review.json"))
            .expect("create nonregular final object");
        let frozen =
            freeze_patch_review_evidence(temp.path(), &[valid_patch()]).expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("nonregular final object was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");

        let temp = TempDir::new().expect("tempdir");
        fs::write(temp.path().join("ops"), b"not a directory").expect("create nonregular ancestor");
        let frozen =
            freeze_patch_review_evidence(temp.path(), &[valid_patch()]).expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("nonregular ancestor was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");

        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "Ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        let frozen =
            freeze_patch_review_evidence(temp.path(), &[valid_patch()]).expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("case-fold-only component was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");

        let temp = TempDir::new().expect("tempdir");
        let frozen =
            freeze_patch_review_evidence(temp.path(), &[valid_patch()]).expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("missing component was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_missing");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_and_nonregular_project_roots() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new().expect("tempdir");
        let real = temp.path().join("real");
        fs::create_dir(&real).expect("create real root");
        let linked = temp.path().join("linked");
        symlink(&real, &linked).expect("create root symlink");
        let error = freeze_patch_review_evidence(&linked, &[valid_patch()])
            .expect_err("root symlink must fail");
        assert_eq!(error.category(), "review_evidence_project_root_invalid");

        let file = temp.path().join("file-root");
        fs::write(&file, b"root").expect("write file root");
        let error =
            freeze_patch_review_evidence(&file, &[valid_patch()]).expect_err("file root must fail");
        assert_eq!(error.category(), "review_evidence_project_root_invalid");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_final_path_replacement_after_read() {
        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        write(temp.path(), "ops/reviews/validation.txt", NESTED_BYTES);
        let target = temp.path().join("ops/reviews/foundation-review.json");
        let moved = temp.path().join("ops/reviews/moved.json");
        let frozen = freeze_patch_review_evidence_with_hook(
            temp.path(),
            &[valid_patch()],
            move |point, relative| {
                if point == ReviewEvidenceHookPoint::AfterFileRead
                    && relative == "ops/reviews/foundation-review.json"
                {
                    fs::rename(&target, &moved).expect("move opened artifact");
                    fs::write(&target, VALID_ARTIFACT).expect("replace artifact path");
                }
            },
        )
        .expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("post-read path replacement was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_opened_handle_metadata_drift_after_read() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().expect("tempdir");
        write(
            temp.path(),
            "ops/reviews/foundation-review.json",
            VALID_ARTIFACT,
        );
        write(temp.path(), "ops/reviews/validation.txt", NESTED_BYTES);
        let target = temp.path().join("ops/reviews/foundation-review.json");
        let frozen = freeze_patch_review_evidence_with_hook(
            temp.path(),
            &[valid_patch()],
            move |point, relative| {
                if point == ReviewEvidenceHookPoint::AfterFileRead
                    && relative == "ops/reviews/foundation-review.json"
                {
                    let mut permissions = fs::metadata(&target)
                        .expect("inspect artifact")
                        .permissions();
                    permissions.set_mode(0o600);
                    fs::set_permissions(&target, permissions).expect("change artifact mode");
                }
            },
        )
        .expect("pin project root");
        let FrozenReviewEvidenceEntry::Invalid(invalid) = &frozen.entries[0] else {
            panic!("post-read handle drift was accepted");
        };
        assert_eq!(invalid.issues[0].code.as_str(), "review_evidence_invalid");
    }
}
