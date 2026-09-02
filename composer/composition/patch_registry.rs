//! Version 2 patch registry 的严格 wire 与 scope 合同。

use super::tree::is_canonical_overlay_payload_path;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PatchRegistry {
    pub(crate) version: u8,
    pub(crate) patches: Vec<Patch>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Patch {
    pub(crate) id: String,
    pub(crate) declared_state: DeclaredState,
    pub(crate) placement: Placement,
    pub(crate) scope: PatchScope,
    pub(crate) reason: String,
    pub(crate) risk: Risk,
    pub(crate) changes: Vec<PatchChange>,
    pub(crate) validation_evidence: Vec<EvidenceRef>,
    pub(crate) exit_condition: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeclaredState {
    Active,
    Retired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Placement {
    OverlayReplacement,
    DirectSrc,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Risk {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PatchScope {
    pub(crate) stores: Vec<String>,
    pub(crate) all_stores: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PatchChange {
    pub(crate) path: String,
    pub(crate) old_vendor: OldVendorAnchor,
    pub(crate) current_patched: CurrentPatchedAnchor,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OldVendorAnchor {
    pub(crate) locator: GitObjectLocator,
    pub(crate) sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CurrentPatchedAnchor {
    pub(crate) locator: GitBlobLocator,
    pub(crate) sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GitObjectLocator {
    pub(crate) revision: String,
    pub(crate) tree_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct GitBlobLocator {
    pub(crate) object_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct EvidenceRef {
    pub(crate) path: String,
    pub(crate) sha256: String,
}

#[derive(Debug)]
pub(crate) struct PatchRegistryError {
    context: String,
}

impl PatchRegistryError {
    fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }
}

impl fmt::Display for PatchRegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for PatchRegistryError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPatchRegistry {
    version: u8,
    patches: Vec<RawPatch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPatch {
    id: String,
    #[serde(rename = "declaredState")]
    declared_state: String,
    placement: String,
    scope: RawPatchScope,
    reason: String,
    risk: String,
    changes: Vec<RawPatchChange>,
    #[serde(rename = "validationEvidence")]
    validation_evidence: Vec<RawEvidenceRef>,
    #[serde(rename = "exitCondition")]
    exit_condition: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPatchScope {
    stores: Vec<String>,
    #[serde(rename = "allStores")]
    all_stores: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPatchChange {
    path: String,
    #[serde(rename = "oldVendor")]
    old_vendor: RawOldVendorAnchor,
    #[serde(rename = "currentPatched")]
    current_patched: RawCurrentPatchedAnchor,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOldVendorAnchor {
    locator: RawGitObjectLocator,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCurrentPatchedAnchor {
    locator: RawGitBlobLocator,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGitObjectLocator {
    kind: String,
    revision: String,
    #[serde(rename = "treePath")]
    tree_path: String,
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
struct RawEvidenceRef {
    path: String,
    sha256: String,
}

pub(crate) fn parse(bytes: &[u8]) -> Result<PatchRegistry, PatchRegistryError> {
    let raw: RawPatchRegistry = serde_json::from_slice(bytes)
        .map_err(|error| PatchRegistryError::new(format!("patches.json: {error}")))?;
    if raw.version != 2 {
        return Err(PatchRegistryError::new(format!(
            "patches.json: unsupported version {}",
            raw.version
        )));
    }

    let mut patch_ids = BTreeSet::new();
    let mut payload_owners = BTreeSet::new();
    let mut patches = Vec::with_capacity(raw.patches.len());
    for raw_patch in raw.patches {
        if !is_lower_kebab_case(&raw_patch.id) {
            return Err(invalid(format!("invalid patch id {:?}", raw_patch.id)));
        }
        if !patch_ids.insert(raw_patch.id.clone()) {
            return Err(invalid(format!("duplicate patch id {:?}", raw_patch.id)));
        }
        let declared_state = match raw_patch.declared_state.as_str() {
            "active" => DeclaredState::Active,
            "retired" => DeclaredState::Retired,
            value => return Err(invalid(format!("invalid declaredState {value:?}"))),
        };
        let placement = match raw_patch.placement.as_str() {
            "overlay-replacement" => Placement::OverlayReplacement,
            "direct-src" => Placement::DirectSrc,
            value => return Err(invalid(format!("invalid placement {value:?}"))),
        };
        let risk = match raw_patch.risk.as_str() {
            "low" => Risk::Low,
            "medium" => Risk::Medium,
            "high" => Risk::High,
            "critical" => Risk::Critical,
            value => return Err(invalid(format!("invalid risk {value:?}"))),
        };
        if raw_patch.reason.trim().is_empty() {
            return Err(invalid("reason must be nonempty after trim"));
        }
        if raw_patch.exit_condition.trim().is_empty() {
            return Err(invalid("exitCondition must be nonempty after trim"));
        }

        let scope = validate_scope(raw_patch.scope)?;
        if placement == Placement::DirectSrc && !scope.all_stores {
            return Err(invalid("direct-src requires allStores=true"));
        }
        if raw_patch.changes.is_empty() {
            return Err(invalid("changes must be a nonempty array"));
        }
        if raw_patch.validation_evidence.is_empty() {
            return Err(invalid("validationEvidence must be a nonempty array"));
        }

        let mut patch_paths = BTreeSet::new();
        let mut changes = Vec::with_capacity(raw_patch.changes.len());
        for raw_change in raw_patch.changes {
            if !is_canonical_overlay_payload_path(&raw_change.path) {
                return Err(invalid(format!(
                    "invalid canonical patch path {:?}",
                    raw_change.path
                )));
            }
            if placement == Placement::DirectSrc && !has_direct_src_suffix(&raw_change.path) {
                return Err(invalid(format!(
                    "invalid direct-src path suffix {:?}",
                    raw_change.path
                )));
            }
            if !patch_paths.insert(raw_change.path.clone()) {
                return Err(invalid(format!(
                    "duplicate change path {:?} within patch {:?}",
                    raw_change.path, raw_patch.id
                )));
            }
            if !payload_owners.insert(raw_change.path.clone()) {
                return Err(invalid(format!(
                    "duplicate patch owner for path {:?}",
                    raw_change.path
                )));
            }
            changes.push(validate_change(raw_change)?);
        }

        let validation_evidence = validate_evidence_refs(raw_patch.validation_evidence)?;
        patches.push(Patch {
            id: raw_patch.id,
            declared_state,
            placement,
            scope,
            reason: raw_patch.reason,
            risk,
            changes,
            validation_evidence,
            exit_condition: raw_patch.exit_condition,
        });
    }

    Ok(PatchRegistry {
        version: raw.version,
        patches,
    })
}

pub(crate) fn validate_manifest_scope(
    registry: &PatchRegistry,
    manifest_all_stores: bool,
    manifest_stores: &[String],
) -> Result<(), PatchRegistryError> {
    if manifest_all_stores {
        return Ok(());
    }
    let manifest_stores = manifest_stores
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    for patch in &registry.patches {
        if patch.scope.all_stores {
            return Err(invalid(format!(
                "patch {:?} all-store scope exceeds explicit manifest scope",
                patch.id
            )));
        }
        for store in &patch.scope.stores {
            if !manifest_stores.contains(store.as_str()) {
                return Err(invalid(format!(
                    "patch {:?} store {:?} exceeds manifest scope",
                    patch.id, store
                )));
            }
        }
    }
    Ok(())
}

fn validate_scope(raw: RawPatchScope) -> Result<PatchScope, PatchRegistryError> {
    if raw.all_stores {
        if !raw.stores.is_empty() {
            return Err(invalid("allStores=true requires empty stores"));
        }
    } else if raw.stores.is_empty() {
        return Err(invalid("allStores=false requires nonempty stores"));
    }
    let mut stores = BTreeSet::new();
    for store in &raw.stores {
        if store.is_empty() || !stores.insert(store) {
            return Err(invalid(format!("empty or duplicate patch store {store:?}")));
        }
    }
    Ok(PatchScope {
        stores: raw.stores,
        all_stores: raw.all_stores,
    })
}

fn validate_change(raw: RawPatchChange) -> Result<PatchChange, PatchRegistryError> {
    if raw.old_vendor.locator.kind != "git-object" {
        return Err(invalid(format!(
            "invalid oldVendor locator kind {:?}",
            raw.old_vendor.locator.kind
        )));
    }
    if !is_full_object_id(&raw.old_vendor.locator.revision) {
        return Err(invalid(format!(
            "invalid oldVendor revision {:?}",
            raw.old_vendor.locator.revision
        )));
    }
    let expected_tree_path = format!("src/{}", raw.path);
    if raw.old_vendor.locator.tree_path != expected_tree_path {
        return Err(invalid(format!(
            "oldVendor treePath must be {expected_tree_path:?}"
        )));
    }
    if !is_sha256(&raw.old_vendor.sha256) {
        return Err(invalid("invalid oldVendor sha256"));
    }
    if raw.current_patched.locator.kind != "git-blob" {
        return Err(invalid(format!(
            "invalid currentPatched locator kind {:?}",
            raw.current_patched.locator.kind
        )));
    }
    if !is_full_object_id(&raw.current_patched.locator.object_id) {
        return Err(invalid(format!(
            "invalid currentPatched objectId {:?}",
            raw.current_patched.locator.object_id
        )));
    }
    if !is_sha256(&raw.current_patched.sha256) {
        return Err(invalid("invalid currentPatched sha256"));
    }

    Ok(PatchChange {
        path: raw.path,
        old_vendor: OldVendorAnchor {
            locator: GitObjectLocator {
                revision: raw.old_vendor.locator.revision,
                tree_path: raw.old_vendor.locator.tree_path,
            },
            sha256: raw.old_vendor.sha256,
        },
        current_patched: CurrentPatchedAnchor {
            locator: GitBlobLocator {
                object_id: raw.current_patched.locator.object_id,
            },
            sha256: raw.current_patched.sha256,
        },
    })
}

fn validate_evidence_refs(
    raw_refs: Vec<RawEvidenceRef>,
) -> Result<Vec<EvidenceRef>, PatchRegistryError> {
    let mut paths = BTreeSet::new();
    let mut refs = BTreeSet::new();
    let mut validated = Vec::with_capacity(raw_refs.len());
    for raw in raw_refs {
        if !is_canonical_evidence_path(&raw.path) {
            return Err(invalid(format!(
                "invalid validationEvidence path {:?}",
                raw.path
            )));
        }
        if !is_sha256(&raw.sha256) {
            return Err(invalid("invalid validationEvidence sha256"));
        }
        let reference = EvidenceRef {
            path: raw.path,
            sha256: raw.sha256,
        };
        if !paths.insert(reference.path.clone()) {
            return Err(invalid(format!(
                "duplicate validationEvidence path {:?}",
                reference.path
            )));
        }
        if !refs.insert(reference.clone()) {
            return Err(invalid("duplicate validationEvidence ref"));
        }
        validated.push(reference);
    }
    Ok(validated)
}

fn is_lower_kebab_case(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

pub(super) fn is_full_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(is_lower_hex)
}

pub(super) fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(is_lower_hex)
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
}

fn has_direct_src_suffix(path: &str) -> bool {
    [".liquid", ".js", ".css", ".scss"]
        .iter()
        .any(|suffix| path.ends_with(suffix))
}

pub(super) fn is_canonical_evidence_path(path: &str) -> bool {
    let mut segments = path.split('/');
    let Some(root) = segments.next() else {
        return false;
    };
    if !matches!(root, "ops" | "specs") || !is_canonical_evidence_segment(root) {
        return false;
    }
    let mut has_leaf = false;
    for segment in segments {
        if !is_canonical_evidence_segment(segment) {
            return false;
        }
        has_leaf = true;
    }
    has_leaf
}

fn is_canonical_evidence_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    match bytes.next() {
        Some(first)
            if first.is_ascii_alphanumeric() || matches!(first, b'_' | b'@' | b'+' | b'-') => {}
        _ => return false,
    }
    bytes.all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'@' | b'+' | b'-' | b'.')
    })
}

fn invalid(context: impl Into<String>) -> PatchRegistryError {
    PatchRegistryError::new(format!("patches.json: {}", context.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_REPLACEMENT: &str = r#"{
        "version": 2,
        "patches": [{
            "id": "foundation-review",
            "declaredState": "active",
            "placement": "overlay-replacement",
            "scope": {"stores": ["beta-store", "alpha-store"], "allStores": false},
            "reason": "  preserve raw reason  ",
            "risk": "high",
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
                        "objectId": "2222222222222222222222222222222222222222222222222222222222222222"
                    },
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                }
            }, {
                "path": "assets/foundation.js",
                "oldVendor": {
                    "locator": {
                        "kind": "git-object",
                        "revision": "3333333333333333333333333333333333333333333333333333333333333333",
                        "treePath": "src/assets/foundation.js"
                    },
                    "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
                },
                "currentPatched": {
                    "locator": {
                        "kind": "git-blob",
                        "objectId": "4444444444444444444444444444444444444444"
                    },
                    "sha256": "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
                }
            }],
            "validationEvidence": [{
                "path": "specs/reviews/first.json",
                "sha256": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
            }, {
                "path": "ops/reviews/second.json",
                "sha256": "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"
            }],
            "exitCondition": " retire after parity "
        }]
    }"#;

    const VALID_DIRECT_SRC: &str = r#"{
        "patches": [{
            "exitCondition": "remove extension",
            "validationEvidence": [{
                "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                "path": "ops/reviews/direct.json"
            }],
            "changes": [{
                "currentPatched": {
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "locator": {"objectId": "2222222222222222222222222222222222222222", "kind": "git-blob"}
                },
                "oldVendor": {
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "locator": {
                        "treePath": "src/assets/direct.js",
                        "revision": "1111111111111111111111111111111111111111",
                        "kind": "git-object"
                    }
                },
                "path": "assets/direct.js"
            }],
            "risk": "medium",
            "reason": "direct extension",
            "scope": {"allStores": true, "stores": []},
            "placement": "direct-src",
            "declaredState": "active",
            "id": "direct-extension"
        }],
        "version": 2
    }"#;

    #[test]
    fn replacement_patch_parses_exact_typed_fields_and_preserves_array_and_string_values() {
        let registry = parse(VALID_REPLACEMENT.as_bytes()).expect("valid replacement registry");

        assert_eq!(registry.version, 2);
        assert_eq!(registry.patches.len(), 1);
        let patch = &registry.patches[0];
        assert_eq!(patch.id, "foundation-review");
        assert_eq!(patch.declared_state, DeclaredState::Active);
        assert_eq!(patch.placement, Placement::OverlayReplacement);
        assert_eq!(patch.scope.stores, ["beta-store", "alpha-store"]);
        assert!(!patch.scope.all_stores);
        assert_eq!(patch.reason, "  preserve raw reason  ");
        assert_eq!(patch.risk, Risk::High);
        assert_eq!(
            patch
                .changes
                .iter()
                .map(|change| change.path.as_str())
                .collect::<Vec<_>>(),
            ["sections/foundation.liquid", "assets/foundation.js"]
        );
        assert_eq!(patch.changes[0].old_vendor.locator.revision.len(), 40);
        assert_eq!(patch.changes[1].old_vendor.locator.revision.len(), 64);
        assert_eq!(patch.changes[0].current_patched.locator.object_id.len(), 64);
        assert_eq!(patch.changes[1].current_patched.locator.object_id.len(), 40);
        assert_eq!(
            patch
                .validation_evidence
                .iter()
                .map(|reference| reference.path.as_str())
                .collect::<Vec<_>>(),
            ["specs/reviews/first.json", "ops/reviews/second.json"]
        );
        assert_eq!(patch.exit_condition, " retire after parity ");
    }

    #[test]
    fn direct_src_patch_accepts_nonsemantic_object_key_order() {
        let registry = parse(VALID_DIRECT_SRC.as_bytes()).expect("valid direct-src registry");
        let patch = &registry.patches[0];

        assert_eq!(patch.id, "direct-extension");
        assert_eq!(patch.placement, Placement::DirectSrc);
        assert!(patch.scope.all_stores);
        assert_eq!(patch.changes[0].path, "assets/direct.js");

        for path in [
            "sections/direct.liquid",
            "assets/direct.css",
            "assets/direct.scss",
        ] {
            let input = VALID_DIRECT_SRC.replace("assets/direct.js", path);
            parse(input.as_bytes()).expect("allowed lowercase direct-src suffix");
        }
    }

    #[test]
    fn patch_array_order_is_preserved() {
        let first = extract_patch(VALID_REPLACEMENT);
        let second = first
            .replace("foundation-review", "second-review")
            .replace("sections/foundation.liquid", "sections/second.liquid")
            .replace("assets/foundation.js", "assets/second.js")
            .replace(
                "specs/reviews/first.json",
                "specs/reviews/second-first.json",
            )
            .replace("ops/reviews/second.json", "ops/reviews/second-last.json");
        let input = format!(r#"{{"version":2,"patches":[{second},{first}]}}"#);

        let registry = parse(input.as_bytes()).expect("two ordered patches");

        assert_eq!(
            registry
                .patches
                .iter()
                .map(|patch| patch.id.as_str())
                .collect::<Vec<_>>(),
            ["second-review", "foundation-review"]
        );
    }

    #[test]
    fn top_level_rejects_wrong_type_version_exact_fields_null_and_trailing_input() {
        for (name, input) in [
            ("top-level-array", r#"[]"#),
            ("top-level-string", r#""registry""#),
            ("wrong-version", r#"{"version":1,"patches":[]}"#),
            ("float-version", r#"{"version":2.0,"patches":[]}"#),
            ("unknown", r#"{"version":2,"patches":[],"extra":true}"#),
            ("duplicate", r#"{"version":2,"version":2,"patches":[]}"#),
            ("missing-version", r#"{"patches":[]}"#),
            ("missing-patches", r#"{"version":2}"#),
            ("null-version", r#"{"version":null,"patches":[]}"#),
            ("null-patches", r#"{"version":2,"patches":null}"#),
            ("non-array-patches", r#"{"version":2,"patches":{}}"#),
            ("trailing-value", r#"{"version":2,"patches":[]} false"#),
            ("trailing-token", r#"{"version":2,"patches":[]} x"#),
        ] {
            assert!(parse(input.as_bytes()).is_err(), "{name} must fail");
        }
    }

    #[test]
    fn array_elements_reject_null_and_scalar_types_independently() {
        for (name, input) in [
            ("null-patch", r#"{"version":2,"patches":[null]}"#.to_owned()),
            ("number-patch", r#"{"version":2,"patches":[9]}"#.to_owned()),
            (
                "null-change",
                replace_array(VALID_REPLACEMENT, "changes", "[null]"),
            ),
            (
                "number-change",
                replace_array(VALID_REPLACEMENT, "changes", "[9]"),
            ),
            (
                "null-evidence",
                replace_array(VALID_REPLACEMENT, "validationEvidence", "[null]"),
            ),
            (
                "number-evidence",
                replace_array(VALID_REPLACEMENT, "validationEvidence", "[9]"),
            ),
        ] {
            assert!(parse(input.as_bytes()).is_err(), "{name} must fail");
        }
    }

    #[test]
    fn nested_objects_reject_unknown_duplicate_missing_null_type_and_enum_mutations() {
        let mutations = [
            (
                "patch-unknown",
                "\"id\": \"foundation-review\"",
                "\"id\": \"foundation-review\", \"extra\": true",
            ),
            (
                "patch-duplicate",
                "\"declaredState\": \"active\"",
                "\"id\": \"foundation-review\", \"declaredState\": \"active\"",
            ),
            ("patch-missing", "            \"risk\": \"high\",\n", ""),
            (
                "patch-null",
                "\"reason\": \"  preserve raw reason  \"",
                "\"reason\": null",
            ),
            (
                "patch-type",
                "\"reason\": \"  preserve raw reason  \"",
                "\"reason\": false",
            ),
            (
                "state-enum",
                "\"declaredState\": \"active\"",
                "\"declaredState\": \"pending\"",
            ),
            (
                "placement-enum",
                "\"placement\": \"overlay-replacement\"",
                "\"placement\": \"overlay\"",
            ),
            ("risk-enum", "\"risk\": \"high\"", "\"risk\": \"unknown\""),
            (
                "scope-unknown",
                "\"allStores\": false",
                "\"allStores\": false, \"extra\": true",
            ),
            (
                "scope-duplicate",
                "\"allStores\": false",
                "\"allStores\": false, \"stores\": []",
            ),
            (
                "scope-missing",
                "\"stores\": [\"beta-store\", \"alpha-store\"], ",
                "",
            ),
            (
                "scope-null",
                "\"stores\": [\"beta-store\", \"alpha-store\"]",
                "\"stores\": null",
            ),
            (
                "scope-type",
                "\"allStores\": false",
                "\"allStores\": \"false\"",
            ),
            (
                "change-unknown",
                "\"path\": \"sections/foundation.liquid\"",
                "\"path\": \"sections/foundation.liquid\", \"extra\": true",
            ),
            (
                "change-duplicate",
                "\"path\": \"sections/foundation.liquid\"",
                "\"path\": \"sections/foundation.liquid\", \"path\": \"sections/foundation.liquid\"",
            ),
            (
                "change-missing",
                "                \"path\": \"sections/foundation.liquid\",\n",
                "",
            ),
            (
                "change-null",
                "\"path\": \"sections/foundation.liquid\"",
                "\"path\": null",
            ),
            (
                "change-type",
                "\"path\": \"sections/foundation.liquid\"",
                "\"path\": 7",
            ),
            (
                "anchor-unknown",
                "\"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
                "\"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", \"extra\": true",
            ),
            (
                "anchor-duplicate",
                "\"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
                "\"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", \"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
            ),
            (
                "anchor-missing",
                "                    },\n                    \"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n",
                "                    }\n",
            ),
            (
                "anchor-null",
                "\"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
                "\"sha256\": null",
            ),
            (
                "anchor-type",
                "\"sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
                "\"sha256\": 7",
            ),
            (
                "current-anchor-unknown",
                "\"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"",
                "\"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\", \"extra\": true",
            ),
            (
                "current-anchor-duplicate",
                "\"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"",
                "\"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\", \"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"",
            ),
            (
                "current-anchor-missing",
                "                    },\n                    \"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"\n",
                "                    }\n",
            ),
            (
                "current-anchor-null",
                "\"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"",
                "\"sha256\": null",
            ),
            (
                "current-anchor-type",
                "\"sha256\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"",
                "\"sha256\": 7",
            ),
            (
                "locator-unknown",
                "\"treePath\": \"src/sections/foundation.liquid\"",
                "\"treePath\": \"src/sections/foundation.liquid\", \"extra\": true",
            ),
            (
                "locator-duplicate",
                "\"revision\": \"1111111111111111111111111111111111111111\"",
                "\"revision\": \"1111111111111111111111111111111111111111\", \"revision\": \"1111111111111111111111111111111111111111\"",
            ),
            (
                "locator-missing",
                "                        \"kind\": \"git-object\",\n",
                "",
            ),
            ("locator-null", "\"kind\": \"git-object\"", "\"kind\": null"),
            ("locator-type", "\"kind\": \"git-object\"", "\"kind\": 7"),
            (
                "blob-locator-unknown",
                "\"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\"",
                "\"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\", \"extra\": true",
            ),
            (
                "blob-locator-duplicate",
                "\"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\"",
                "\"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\", \"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\"",
            ),
            (
                "blob-locator-missing",
                "\"kind\": \"git-blob\",\n                        \"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\"",
                "\"kind\": \"git-blob\"",
            ),
            (
                "blob-locator-null",
                "\"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\"",
                "\"objectId\": null",
            ),
            (
                "blob-locator-type",
                "\"objectId\": \"2222222222222222222222222222222222222222222222222222222222222222\"",
                "\"objectId\": 7",
            ),
            (
                "evidence-unknown",
                "\"path\": \"specs/reviews/first.json\"",
                "\"path\": \"specs/reviews/first.json\", \"extra\": true",
            ),
            (
                "evidence-duplicate",
                "\"path\": \"specs/reviews/first.json\"",
                "\"path\": \"specs/reviews/first.json\", \"path\": \"specs/reviews/first.json\"",
            ),
            (
                "evidence-missing",
                "                \"path\": \"specs/reviews/first.json\",\n",
                "",
            ),
            (
                "evidence-null",
                "\"path\": \"specs/reviews/first.json\"",
                "\"path\": null",
            ),
            (
                "evidence-type",
                "\"path\": \"specs/reviews/first.json\"",
                "\"path\": 7",
            ),
        ];

        for (name, from, to) in mutations {
            let input = mutate_once(VALID_REPLACEMENT, from, to);
            assert!(parse(input.as_bytes()).is_err(), "{name} must fail");
        }
    }

    #[test]
    fn semantic_validation_rejects_empty_duplicate_and_invalid_identity_constraints() {
        for field in ["changes", "validationEvidence"] {
            let input = replace_array(VALID_REPLACEMENT, field, "[]");
            assert!(parse(input.as_bytes()).is_err(), "empty {field} must fail");
        }

        for (name, from, to) in [
            ("invalid-id", "foundation-review", "Foundation Review"),
            ("empty-reason", "  preserve raw reason  ", "   "),
            ("empty-exit", " retire after parity ", " \t "),
            (
                "duplicate-store",
                "[\"beta-store\", \"alpha-store\"]",
                "[\"alpha-store\", \"alpha-store\"]",
            ),
            ("empty-store", "[\"beta-store\", \"alpha-store\"]", "[\"\"]"),
            (
                "all-stores-with-store",
                "{\"stores\": [\"beta-store\", \"alpha-store\"], \"allStores\": false}",
                "{\"stores\": [\"alpha-store\"], \"allStores\": true}",
            ),
            (
                "explicit-stores-empty",
                "{\"stores\": [\"beta-store\", \"alpha-store\"], \"allStores\": false}",
                "{\"stores\": [], \"allStores\": false}",
            ),
            (
                "bad-old-hash",
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "Aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            ),
            (
                "short-revision",
                "1111111111111111111111111111111111111111",
                "1111111",
            ),
            (
                "wrong-tree-path",
                "src/sections/foundation.liquid",
                "sections/foundation.liquid",
            ),
            ("wrong-old-kind", "git-object", "git-tree"),
            (
                "short-object-id",
                "2222222222222222222222222222222222222222222222222222222222222222",
                "2222222",
            ),
            ("wrong-blob-kind", "git-blob", "git-object"),
            (
                "bad-change-path",
                "sections/foundation.liquid",
                "sections/.hidden",
            ),
            (
                "bad-evidence-root",
                "specs/reviews/first.json",
                "docs/reviews/first.json",
            ),
            (
                "bad-evidence-segment",
                "specs/reviews/first.json",
                "specs/.reviews/first.json",
            ),
            (
                "bad-evidence-hash",
                "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                "eeee",
            ),
        ] {
            let input = mutate_once(VALID_REPLACEMENT, from, to);
            assert!(parse(input.as_bytes()).is_err(), "{name} must fail");
        }
    }

    #[test]
    fn duplicate_change_path_is_rejected_with_self_consistent_tree_path() {
        let input = VALID_REPLACEMENT.replace("assets/foundation.js", "sections/foundation.liquid");

        let error = parse(input.as_bytes()).expect_err("duplicate change path");

        assert_eq!(
            error.to_string(),
            "patches.json: duplicate change path \"sections/foundation.liquid\" within patch \"foundation-review\""
        );
    }

    #[test]
    fn duplicate_evidence_path_is_rejected_for_different_and_identical_refs() {
        let different_hash = mutate_once(
            VALID_REPLACEMENT,
            "ops/reviews/second.json",
            "specs/reviews/first.json",
        );
        let error = parse(different_hash.as_bytes()).expect_err("same path with different hash");
        assert_eq!(
            error.to_string(),
            "patches.json: duplicate validationEvidence path \"specs/reviews/first.json\""
        );

        let identical_ref = different_hash.replace(
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
        );
        assert!(parse(identical_ref.as_bytes()).is_err());
    }

    #[test]
    fn duplicate_patch_id_is_rejected_when_every_owned_path_is_distinct() {
        let first = extract_patch(VALID_REPLACEMENT);
        let second = distinct_patch(first, "foundation-review");
        let input = registry_with_patches(&[first, &second]);

        let error = parse(input.as_bytes()).expect_err("duplicate patch id");

        assert_eq!(
            error.to_string(),
            "patches.json: duplicate patch id \"foundation-review\""
        );
    }

    #[test]
    fn duplicate_payload_owner_across_distinct_patches_is_rejected() {
        let first = extract_patch(VALID_REPLACEMENT);
        let second = first
            .replace("foundation-review", "foundation-review-two")
            .replace("assets/foundation.js", "assets/foundation-two.js");
        let input = registry_with_patches(&[first, &second]);

        assert!(parse(input.as_bytes()).is_err());
    }

    #[test]
    fn direct_src_rejects_explicit_scope_non_runtime_suffix_and_noncanonical_path() {
        for (name, from, to) in [
            (
                "explicit-scope",
                "{\"allStores\": true, \"stores\": []}",
                "{\"allStores\": false, \"stores\": [\"alpha-store\"]}",
            ),
            ("uppercase-suffix", "assets/direct.js", "assets/direct.JS"),
            ("json-suffix", "assets/direct.js", "assets/direct.json"),
            ("noncanonical", "assets/direct.js", "assets/../direct.js"),
        ] {
            assert!(VALID_DIRECT_SRC.contains(from));
            let input = VALID_DIRECT_SRC.replace(from, to);
            assert!(parse(input.as_bytes()).is_err(), "{name} must fail");
        }
    }

    #[test]
    fn manifest_scope_subset_checks_all_active_and_retired_patches() {
        let explicit = vec!["alpha-store".to_owned(), "beta-store".to_owned()];
        let subset = parse(VALID_REPLACEMENT.as_bytes()).expect("explicit subset registry");
        validate_manifest_scope(&subset, false, &explicit).expect("patch stores are subset");
        validate_manifest_scope(&subset, true, &[]).expect("all-store manifest permits subset");

        let outside = parse(mutate_once(VALID_REPLACEMENT, "beta-store", "gamma-store").as_bytes())
            .expect("structurally valid outside scope");
        assert!(validate_manifest_scope(&outside, false, &explicit).is_err());

        let retired_outside = parse(
            mutate_once(
                &mutate_once(VALID_REPLACEMENT, "beta-store", "gamma-store"),
                "\"declaredState\": \"active\"",
                "\"declaredState\": \"retired\"",
            )
            .as_bytes(),
        )
        .expect("structurally valid retired outside scope");
        assert!(validate_manifest_scope(&retired_outside, false, &explicit).is_err());

        let all_stores = parse(VALID_DIRECT_SRC.as_bytes()).expect("all-store patch");
        assert!(validate_manifest_scope(&all_stores, false, &explicit).is_err());
        validate_manifest_scope(&all_stores, true, &[]).expect("all-store manifest permits all");
    }

    #[test]
    fn empty_version_two_registry_is_valid() {
        assert_eq!(
            parse(br#"{"version":2,"patches":[]}"#).expect("empty registry"),
            PatchRegistry {
                version: 2,
                patches: Vec::new(),
            }
        );
    }

    fn mutate_once(source: &str, from: &str, to: &str) -> String {
        assert!(source.contains(from), "mutation source {from:?}");
        source.replacen(from, to, 1)
    }

    fn replace_array(source: &str, field: &str, replacement: &str) -> String {
        let marker = format!("\"{field}\": [");
        let start = source.find(&marker).expect("array field") + marker.len() - 1;
        let mut depth = 0usize;
        let mut end = None;
        for (offset, byte) in source.as_bytes()[start..].iter().copied().enumerate() {
            match byte {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(start + offset + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end.expect("array end");
        format!("{}{replacement}{}", &source[..start], &source[end..])
    }

    fn extract_patch(registry: &str) -> &str {
        let start = registry.find("[{\n").expect("patch start") + 1;
        let end = registry.rfind("}]\n").expect("patch end") + 1;
        &registry[start..end]
    }

    fn distinct_patch(patch: &str, id: &str) -> String {
        patch
            .replace("foundation-review", id)
            .replace("sections/foundation.liquid", "sections/second.liquid")
            .replace("assets/foundation.js", "assets/second.js")
            .replace(
                "specs/reviews/first.json",
                "specs/reviews/second-first.json",
            )
            .replace("ops/reviews/second.json", "ops/reviews/second-last.json")
    }

    fn registry_with_patches(patches: &[&str]) -> String {
        format!(r#"{{"version":2,"patches":[{}]}}"#, patches.join(","))
    }
}
