//! Stable machine evidence wire contract。

use crate::project::RolloutStatus;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeIdentity {
    pub name: String,
    pub author: String,
    pub version: String,
    pub source_path: String,
    pub source_sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct Finding {
    pub severity: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub message: String,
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

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchEvidence {
    pub patch_id: String,
    pub declared_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    pub effective_state: Option<String>,
    pub applicable: bool,
    pub selected: bool,
    pub materialized: bool,
    pub reviewed_vendor_hashes: BTreeMap<String, String>,
    pub current_vendor_hashes: BTreeMap<String, String>,
    pub reviewed_payload_hashes: BTreeMap<String, String>,
    pub current_payload_hashes: BTreeMap<String, String>,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluationEvidence {
    pub schema_version: u8,
    pub store: String,
    pub purpose: String,
    pub manifest_schema_version: u8,
    pub manifest_id: String,
    pub include_mode: String,
    pub registry_schema_version: u8,
    pub theme_identity: ThemeIdentity,
    pub review_intent: Option<String>,
    pub selected_files: Vec<String>,
    pub excluded_files: Vec<String>,
    pub scope_excluded_files: Vec<String>,
    pub patches: Vec<PatchEvidence>,
    pub findings: Vec<Finding>,
    pub deliverable: bool,
    pub materialized_root_hash_algorithm: String,
    pub materialized_root_sha256: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct OverlayGovernance {
    pub schema_version: u8,
    pub status: String,
    pub materialization_allowed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evaluation: Option<EvaluationEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CheckEvidence {
    pub store: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shopify_store: Option<String>,
    pub overlay_jsons: usize,
    pub source_root: String,
    pub store_root: String,
    pub registry_stores: usize,
    pub store_status: RolloutStatus,
    pub theme_identity: ThemeIdentity,
    pub allowed_root_dirs: Vec<String>,
    pub overlay_governance: OverlayGovernance,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PreReportEvidence {
    pub store: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shopify_store: Option<String>,
    pub overlay_jsons: usize,
    pub source_root: String,
    pub store_root: String,
    pub registry_stores: usize,
    pub store_status: String,
    pub theme_identity: ThemeIdentity,
    pub allowed_root_dirs: Option<Vec<String>>,
    pub overlay_governance: OverlayGovernance,
}

pub fn pre_report_evidence() -> PreReportEvidence {
    PreReportEvidence::default()
}

pub fn to_pretty_json<T>(evidence: &T) -> Result<String, serde_json::Error>
where
    T: Serialize + ?Sized,
{
    let mut json = serde_json::to_string_pretty(evidence)?;
    json.push('\n');
    Ok(json)
}

pub fn evaluation_to_compact_json(
    evidence: &EvaluationEvidence,
) -> Result<String, serde_json::Error> {
    let mut normalized = evidence.clone();
    normalized.selected_files.sort();
    normalized.excluded_files.sort();
    normalized.scope_excluded_files.sort();
    normalized
        .patches
        .sort_by(|left, right| left.patch_id.cmp(&right.patch_id));
    for patch in &mut normalized.patches {
        canonicalize_findings(&mut patch.findings);
    }
    canonicalize_findings(&mut normalized.findings);

    let mut json = serde_json::to_string(&normalized)?;
    json.push('\n');
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> ThemeIdentity {
        ThemeIdentity {
            name: "Neutral Theme".to_owned(),
            author: "Example Author".to_owned(),
            version: "1.2.3".to_owned(),
            source_path: "src/config/settings_schema.json".to_owned(),
            source_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_owned(),
        }
    }

    fn common(governance: OverlayGovernance) -> CheckEvidence {
        CheckEvidence {
            store: "alpha-store".to_owned(),
            shopify_store: Some("example.myshopify.com".to_owned()),
            overlay_jsons: 1,
            source_root: "/project/src".to_owned(),
            store_root: "/project/stores/alpha-store".to_owned(),
            registry_stores: 2,
            store_status: RolloutStatus::BaselineImported,
            theme_identity: identity(),
            allowed_root_dirs: vec![
                "assets",
                "blocks",
                "config",
                "layout",
                "locales",
                "sections",
                "snippets",
                "templates",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            overlay_governance: governance,
        }
    }

    #[test]
    fn serializes_literal_generalized_zero_pre_report() {
        let json = to_pretty_json(&pre_report_evidence()).expect("serialize zero pre-report");

        assert_eq!(
            json,
            r#"{
  "store": "",
  "overlay_jsons": 0,
  "source_root": "",
  "store_root": "",
  "registry_stores": 0,
  "store_status": "",
  "theme_identity": {
    "name": "",
    "author": "",
    "version": "",
    "sourcePath": "",
    "sourceSha256": ""
  },
  "allowed_root_dirs": null,
  "overlay_governance": {
    "schema_version": 0,
    "status": "",
    "materialization_allowed": false
  }
}
"#
        );
    }

    #[test]
    fn finding_decoder_defaults_omitted_optional_path_to_empty() {
        let finding: Finding = serde_json::from_str(
            r#"{"severity":"warning","code":"neutral_warning","message":"synthetic context"}"#,
        )
        .expect("decode finding whose optional path is omitted");

        assert_eq!(finding.path, "");
        assert_eq!(finding.severity, "warning");
    }

    #[test]
    fn serializes_complete_ready_preflight_without_owners_or_repository_hygiene() {
        let report = common(OverlayGovernance {
            schema_version: 1,
            status: "ready".to_owned(),
            materialization_allowed: true,
            evaluation: Some(EvaluationEvidence {
                schema_version: 2,
                store: "alpha-store".to_owned(),
                purpose: "check".to_owned(),
                manifest_schema_version: 2,
                manifest_id: "neutral-overlay".to_owned(),
                include_mode: "all".to_owned(),
                registry_schema_version: 2,
                theme_identity: identity(),
                review_intent: None,
                selected_files: vec!["assets/additive.js".to_owned()],
                excluded_files: Vec::new(),
                scope_excluded_files: Vec::new(),
                patches: Vec::new(),
                findings: Vec::new(),
                deliverable: false,
                materialized_root_hash_algorithm: "theme-tree-sha256-v2".to_owned(),
                materialized_root_sha256: None,
            }),
            error_code: None,
        });

        let json = to_pretty_json(&report).expect("serialize ready report");
        assert_eq!(
            json,
            "{\n  \"store\": \"alpha-store\",\n  \"shopify_store\": \"example.myshopify.com\",\n  \"overlay_jsons\": 1,\n  \"source_root\": \"/project/src\",\n  \"store_root\": \"/project/stores/alpha-store\",\n  \"registry_stores\": 2,\n  \"store_status\": \"baseline-imported\",\n  \"theme_identity\": {\n    \"name\": \"Neutral Theme\",\n    \"author\": \"Example Author\",\n    \"version\": \"1.2.3\",\n    \"sourcePath\": \"src/config/settings_schema.json\",\n    \"sourceSha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n  },\n  \"allowed_root_dirs\": [\n    \"assets\",\n    \"blocks\",\n    \"config\",\n    \"layout\",\n    \"locales\",\n    \"sections\",\n    \"snippets\",\n    \"templates\"\n  ],\n  \"overlay_governance\": {\n    \"schema_version\": 1,\n    \"status\": \"ready\",\n    \"materialization_allowed\": true,\n    \"evaluation\": {\n      \"schemaVersion\": 2,\n      \"store\": \"alpha-store\",\n      \"purpose\": \"check\",\n      \"manifestSchemaVersion\": 2,\n      \"manifestId\": \"neutral-overlay\",\n      \"includeMode\": \"all\",\n      \"registrySchemaVersion\": 2,\n      \"themeIdentity\": {\n        \"name\": \"Neutral Theme\",\n        \"author\": \"Example Author\",\n        \"version\": \"1.2.3\",\n        \"sourcePath\": \"src/config/settings_schema.json\",\n        \"sourceSha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n      },\n      \"reviewIntent\": null,\n      \"selectedFiles\": [\n        \"assets/additive.js\"\n      ],\n      \"excludedFiles\": [],\n      \"scopeExcludedFiles\": [],\n      \"patches\": [],\n      \"findings\": [],\n      \"deliverable\": false,\n      \"materializedRootHashAlgorithm\": \"theme-tree-sha256-v2\",\n      \"materializedRootSha256\": null\n    }\n  }\n}\n"
        );
        assert!(!json.contains("owners"));
        assert!(!json.contains("repository_hygiene"));
    }

    #[test]
    fn serializes_literal_git_unavailable_partial_report() {
        let json = to_pretty_json(&common(OverlayGovernance {
            schema_version: 1,
            status: "blocked".to_owned(),
            materialization_allowed: false,
            evaluation: None,
            error_code: Some("patch-evaluator-unavailable".to_owned()),
        }))
        .expect("serialize partial report");

        assert_eq!(
            json,
            r#"{
  "store": "alpha-store",
  "shopify_store": "example.myshopify.com",
  "overlay_jsons": 1,
  "source_root": "/project/src",
  "store_root": "/project/stores/alpha-store",
  "registry_stores": 2,
  "store_status": "baseline-imported",
  "theme_identity": {
    "name": "Neutral Theme",
    "author": "Example Author",
    "version": "1.2.3",
    "sourcePath": "src/config/settings_schema.json",
    "sourceSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  },
  "allowed_root_dirs": [
    "assets",
    "blocks",
    "config",
    "layout",
    "locales",
    "sections",
    "snippets",
    "templates"
  ],
  "overlay_governance": {
    "schema_version": 1,
    "status": "blocked",
    "materialization_allowed": false,
    "error_code": "patch-evaluator-unavailable"
  }
}
"#
        );
        assert!(!json.contains("\"evaluation\""));
        assert!(!json.contains("owners"));
        assert!(!json.contains("repository_hygiene"));
    }

    #[test]
    fn serializes_literal_governance_blocked_report_with_findings_and_cleared_hash() {
        let report = common(OverlayGovernance {
            schema_version: 1,
            status: "blocked".to_owned(),
            materialization_allowed: false,
            evaluation: Some(EvaluationEvidence {
                schema_version: 2,
                store: "alpha-store".to_owned(),
                purpose: "check".to_owned(),
                manifest_schema_version: 2,
                manifest_id: "neutral-overlay".to_owned(),
                include_mode: "selected".to_owned(),
                registry_schema_version: 2,
                theme_identity: identity(),
                review_intent: None,
                selected_files: vec!["assets/additive.js".to_owned()],
                excluded_files: vec!["assets/excluded.js".to_owned()],
                scope_excluded_files: Vec::new(),
                patches: Vec::new(),
                findings: vec![Finding {
                    severity: "error".to_owned(),
                    code: "overlay_json_invalid".to_owned(),
                    path: "assets/additive.js".to_owned(),
                    message: "managed additive JSON payload is not strict JSON".to_owned(),
                }],
                deliverable: false,
                materialized_root_hash_algorithm: "theme-tree-sha256-v2".to_owned(),
                materialized_root_sha256: None,
            }),
            error_code: Some("overlay-governance-blocked".to_owned()),
        });

        let json = to_pretty_json(&report).expect("serialize governance-blocked report");
        assert_eq!(
            json,
            r#"{
  "store": "alpha-store",
  "shopify_store": "example.myshopify.com",
  "overlay_jsons": 1,
  "source_root": "/project/src",
  "store_root": "/project/stores/alpha-store",
  "registry_stores": 2,
  "store_status": "baseline-imported",
  "theme_identity": {
    "name": "Neutral Theme",
    "author": "Example Author",
    "version": "1.2.3",
    "sourcePath": "src/config/settings_schema.json",
    "sourceSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  },
  "allowed_root_dirs": [
    "assets",
    "blocks",
    "config",
    "layout",
    "locales",
    "sections",
    "snippets",
    "templates"
  ],
  "overlay_governance": {
    "schema_version": 1,
    "status": "blocked",
    "materialization_allowed": false,
    "evaluation": {
      "schemaVersion": 2,
      "store": "alpha-store",
      "purpose": "check",
      "manifestSchemaVersion": 2,
      "manifestId": "neutral-overlay",
      "includeMode": "selected",
      "registrySchemaVersion": 2,
      "themeIdentity": {
        "name": "Neutral Theme",
        "author": "Example Author",
        "version": "1.2.3",
        "sourcePath": "src/config/settings_schema.json",
        "sourceSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
      },
      "reviewIntent": null,
      "selectedFiles": [
        "assets/additive.js"
      ],
      "excludedFiles": [
        "assets/excluded.js"
      ],
      "scopeExcludedFiles": [],
      "patches": [],
      "findings": [
        {
          "severity": "error",
          "code": "overlay_json_invalid",
          "path": "assets/additive.js",
          "message": "managed additive JSON payload is not strict JSON"
        }
      ],
      "deliverable": false,
      "materializedRootHashAlgorithm": "theme-tree-sha256-v2",
      "materializedRootSha256": null
    },
    "error_code": "overlay-governance-blocked"
  }
}
"#
        );
        assert!(!json.contains("owners"));
        assert!(!json.contains("repository_hygiene"));
    }

    #[test]
    fn evaluation_wire_is_schema_two_in_typed_order_with_compact_final_lf() {
        let patch = PatchEvidence {
            patch_id: "foundation-review".to_owned(),
            declared_state: "active".to_owned(),
            placement: Some("overlay-replacement".to_owned()),
            effective_state: Some("ready".to_owned()),
            applicable: true,
            selected: true,
            materialized: true,
            reviewed_vendor_hashes: BTreeMap::from([(
                "sections/foundation.liquid".to_owned(),
                "vendor-reviewed".to_owned(),
            )]),
            current_vendor_hashes: BTreeMap::from([(
                "sections/foundation.liquid".to_owned(),
                "vendor-current".to_owned(),
            )]),
            reviewed_payload_hashes: BTreeMap::from([(
                "sections/foundation.liquid".to_owned(),
                "payload-reviewed".to_owned(),
            )]),
            current_payload_hashes: BTreeMap::from([(
                "sections/foundation.liquid".to_owned(),
                "payload-current".to_owned(),
            )]),
            findings: Vec::new(),
        };
        let evaluation = EvaluationEvidence {
            schema_version: 2,
            store: "alpha-store".to_owned(),
            purpose: "build".to_owned(),
            manifest_schema_version: 2,
            manifest_id: "neutral-overlay".to_owned(),
            include_mode: "all".to_owned(),
            registry_schema_version: 2,
            theme_identity: identity(),
            review_intent: None,
            selected_files: vec!["sections/foundation.liquid".to_owned()],
            excluded_files: Vec::new(),
            scope_excluded_files: Vec::new(),
            patches: vec![patch],
            findings: vec![Finding {
                severity: "error".to_owned(),
                code: "global_failure".to_owned(),
                path: String::new(),
                message: "global failure".to_owned(),
            }],
            deliverable: true,
            materialized_root_hash_algorithm: "theme-tree-sha256-v2".to_owned(),
            materialized_root_sha256: Some("root-sha".to_owned()),
        };

        let json = evaluation_to_compact_json(&evaluation).expect("serialize evaluation");

        assert_eq!(
            json,
            concat!(
                "{\"schemaVersion\":2,\"store\":\"alpha-store\",\"purpose\":\"build\",",
                "\"manifestSchemaVersion\":2,\"manifestId\":\"neutral-overlay\",",
                "\"includeMode\":\"all\",\"registrySchemaVersion\":2,",
                "\"themeIdentity\":{\"name\":\"Neutral Theme\",\"author\":\"Example Author\",",
                "\"version\":\"1.2.3\",\"sourcePath\":\"src/config/settings_schema.json\",",
                "\"sourceSha256\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"},",
                "\"reviewIntent\":null,\"selectedFiles\":[\"sections/foundation.liquid\"],",
                "\"excludedFiles\":[],\"scopeExcludedFiles\":[],\"patches\":[{",
                "\"patchId\":\"foundation-review\",\"declaredState\":\"active\",",
                "\"placement\":\"overlay-replacement\",\"effectiveState\":\"ready\",",
                "\"applicable\":true,\"selected\":true,\"materialized\":true,",
                "\"reviewedVendorHashes\":{\"sections/foundation.liquid\":\"vendor-reviewed\"},",
                "\"currentVendorHashes\":{\"sections/foundation.liquid\":\"vendor-current\"},",
                "\"reviewedPayloadHashes\":{\"sections/foundation.liquid\":\"payload-reviewed\"},",
                "\"currentPayloadHashes\":{\"sections/foundation.liquid\":\"payload-current\"},",
                "\"findings\":[]}],\"findings\":[{\"severity\":\"error\",",
                "\"code\":\"global_failure\",\"message\":\"global failure\"}],",
                "\"deliverable\":true,\"materializedRootHashAlgorithm\":",
                "\"theme-tree-sha256-v2\",\"materializedRootSha256\":\"root-sha\"}\n"
            )
        );
    }

    #[test]
    fn compact_evaluation_canonicalizes_caller_order_without_mutating_input() {
        let patch = |patch_id: &str, findings: Vec<Finding>| PatchEvidence {
            patch_id: patch_id.to_owned(),
            declared_state: "active".to_owned(),
            placement: Some("overlay-replacement".to_owned()),
            effective_state: Some("ready".to_owned()),
            applicable: true,
            selected: true,
            materialized: false,
            reviewed_vendor_hashes: BTreeMap::new(),
            current_vendor_hashes: BTreeMap::new(),
            reviewed_payload_hashes: BTreeMap::new(),
            current_payload_hashes: BTreeMap::new(),
            findings,
        };
        let review_invalid = Finding {
            severity: "error".to_owned(),
            code: "review_evidence_invalid".to_owned(),
            path: String::new(),
            message: "review evidence invalid".to_owned(),
        };
        let vendor_missing = Finding {
            severity: "warning".to_owned(),
            code: "vendor_path_missing".to_owned(),
            path: "templates/a.json".to_owned(),
            message: "current vendor path is missing".to_owned(),
        };
        let vendor_missing_near = Finding {
            message: "near duplicate retained".to_owned(),
            ..vendor_missing.clone()
        };
        let vendor_locator = Finding {
            severity: "error".to_owned(),
            code: "vendor_locator_invalid".to_owned(),
            path: "templates/b.json".to_owned(),
            message: "vendor locator invalid".to_owned(),
        };
        let payload_locator = Finding {
            severity: "error".to_owned(),
            code: "payload_locator_invalid".to_owned(),
            path: "templates/b.json".to_owned(),
            message: "payload locator invalid".to_owned(),
        };
        let vendor_drift = Finding {
            severity: "warning".to_owned(),
            code: "vendor_content_drift".to_owned(),
            path: "templates/b.json".to_owned(),
            message: "vendor drift".to_owned(),
        };
        let invalid_json = Finding {
            severity: "error".to_owned(),
            code: "overlay_json_invalid".to_owned(),
            path: "templates/a.json".to_owned(),
            message: "a invalid JSON".to_owned(),
        };
        let invalid_json_near = Finding {
            message: "b invalid JSON".to_owned(),
            ..invalid_json.clone()
        };

        let left = EvaluationEvidence {
            schema_version: 2,
            store: "alpha-store".to_owned(),
            purpose: "build".to_owned(),
            manifest_schema_version: 2,
            manifest_id: "neutral-overlay".to_owned(),
            include_mode: "all".to_owned(),
            registry_schema_version: 2,
            theme_identity: identity(),
            review_intent: None,
            selected_files: vec![
                "sections/z.liquid".to_owned(),
                "assets/a.js".to_owned(),
                "assets/a.js".to_owned(),
            ],
            excluded_files: vec!["snippets/z.liquid".to_owned(), "assets/b.js".to_owned()],
            scope_excluded_files: vec!["templates/z.json".to_owned(), "locales/en.json".to_owned()],
            patches: vec![
                patch(
                    "b-patch",
                    vec![payload_locator.clone(), vendor_locator.clone()],
                ),
                patch(
                    "a-patch",
                    vec![
                        vendor_missing_near.clone(),
                        vendor_missing.clone(),
                        review_invalid.clone(),
                        vendor_missing.clone(),
                    ],
                ),
            ],
            findings: vec![
                invalid_json_near.clone(),
                invalid_json.clone(),
                vendor_drift.clone(),
                invalid_json.clone(),
            ],
            deliverable: false,
            materialized_root_hash_algorithm: "theme-tree-sha256-v2".to_owned(),
            materialized_root_sha256: None,
        };
        let right = EvaluationEvidence {
            selected_files: vec![
                "assets/a.js".to_owned(),
                "sections/z.liquid".to_owned(),
                "assets/a.js".to_owned(),
            ],
            excluded_files: vec!["assets/b.js".to_owned(), "snippets/z.liquid".to_owned()],
            scope_excluded_files: vec!["locales/en.json".to_owned(), "templates/z.json".to_owned()],
            patches: vec![
                patch(
                    "a-patch",
                    vec![
                        review_invalid,
                        vendor_missing.clone(),
                        vendor_missing_near,
                        vendor_missing,
                    ],
                ),
                patch("b-patch", vec![vendor_locator, payload_locator]),
            ],
            findings: vec![
                invalid_json.clone(),
                vendor_drift,
                invalid_json,
                invalid_json_near,
            ],
            ..left.clone()
        };
        let left_before = left.clone();
        let right_before = right.clone();

        let left_json = evaluation_to_compact_json(&left).expect("serialize left evaluation");
        let right_json = evaluation_to_compact_json(&right).expect("serialize right evaluation");

        assert_eq!(left_json, right_json);
        assert_eq!(
            left_json,
            concat!(
                "{\"schemaVersion\":2,\"store\":\"alpha-store\",\"purpose\":\"build\",",
                "\"manifestSchemaVersion\":2,\"manifestId\":\"neutral-overlay\",",
                "\"includeMode\":\"all\",\"registrySchemaVersion\":2,",
                "\"themeIdentity\":{\"name\":\"Neutral Theme\",\"author\":\"Example Author\",",
                "\"version\":\"1.2.3\",\"sourcePath\":\"src/config/settings_schema.json\",",
                "\"sourceSha256\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"},",
                "\"reviewIntent\":null,\"selectedFiles\":[\"assets/a.js\",\"assets/a.js\",",
                "\"sections/z.liquid\"],\"excludedFiles\":[\"assets/b.js\",\"snippets/z.liquid\"],",
                "\"scopeExcludedFiles\":[\"locales/en.json\",\"templates/z.json\"],\"patches\":[{",
                "\"patchId\":\"a-patch\",\"declaredState\":\"active\",",
                "\"placement\":\"overlay-replacement\",\"effectiveState\":\"ready\",",
                "\"applicable\":true,\"selected\":true,\"materialized\":false,",
                "\"reviewedVendorHashes\":{},\"currentVendorHashes\":{},",
                "\"reviewedPayloadHashes\":{},\"currentPayloadHashes\":{},\"findings\":[{",
                "\"severity\":\"error\",\"code\":\"review_evidence_invalid\",",
                "\"message\":\"review evidence invalid\"},{\"severity\":\"warning\",",
                "\"code\":\"vendor_path_missing\",\"path\":\"templates/a.json\",",
                "\"message\":\"current vendor path is missing\"},{\"severity\":\"warning\",",
                "\"code\":\"vendor_path_missing\",\"path\":\"templates/a.json\",",
                "\"message\":\"near duplicate retained\"}]},{\"patchId\":\"b-patch\",",
                "\"declaredState\":\"active\",\"placement\":\"overlay-replacement\",",
                "\"effectiveState\":\"ready\",\"applicable\":true,\"selected\":true,",
                "\"materialized\":false,\"reviewedVendorHashes\":{},\"currentVendorHashes\":{},",
                "\"reviewedPayloadHashes\":{},\"currentPayloadHashes\":{},\"findings\":[{",
                "\"severity\":\"error\",\"code\":\"vendor_locator_invalid\",",
                "\"path\":\"templates/b.json\",\"message\":\"vendor locator invalid\"},{",
                "\"severity\":\"error\",\"code\":\"payload_locator_invalid\",",
                "\"path\":\"templates/b.json\",\"message\":\"payload locator invalid\"}]}],",
                "\"findings\":[{\"severity\":\"warning\",\"code\":\"vendor_content_drift\",",
                "\"path\":\"templates/b.json\",\"message\":\"vendor drift\"},{",
                "\"severity\":\"error\",\"code\":\"overlay_json_invalid\",",
                "\"path\":\"templates/a.json\",\"message\":\"a invalid JSON\"},{",
                "\"severity\":\"error\",\"code\":\"overlay_json_invalid\",",
                "\"path\":\"templates/a.json\",\"message\":\"b invalid JSON\"}],",
                "\"deliverable\":false,\"materializedRootHashAlgorithm\":",
                "\"theme-tree-sha256-v2\",\"materializedRootSha256\":null}\n"
            )
        );
        assert_eq!(left_json.bytes().filter(|byte| *byte == b'\n').count(), 1);
        assert_eq!(left_json.as_bytes().last(), Some(&b'\n'));
        assert_eq!(left, left_before);
        assert_eq!(right, right_before);
    }
}
