//! Stable machine evidence wire contract。

use crate::project::RolloutStatus;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeIdentity {
    pub name: String,
    pub author: String,
    pub version: String,
    pub source_path: String,
    pub source_sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Finding {
    pub severity: String,
    pub code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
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

#[derive(Clone, Debug, PartialEq, Serialize)]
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
    let mut json = serde_json::to_string(evidence)?;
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
    fn serializes_complete_ready_preflight_without_owners_or_repository_hygiene() {
        let report = common(OverlayGovernance {
            schema_version: 1,
            status: "ready".to_owned(),
            materialization_allowed: true,
            evaluation: Some(EvaluationEvidence {
                schema_version: 1,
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
            "{\n  \"store\": \"alpha-store\",\n  \"shopify_store\": \"example.myshopify.com\",\n  \"overlay_jsons\": 1,\n  \"source_root\": \"/project/src\",\n  \"store_root\": \"/project/stores/alpha-store\",\n  \"registry_stores\": 2,\n  \"store_status\": \"baseline-imported\",\n  \"theme_identity\": {\n    \"name\": \"Neutral Theme\",\n    \"author\": \"Example Author\",\n    \"version\": \"1.2.3\",\n    \"sourcePath\": \"src/config/settings_schema.json\",\n    \"sourceSha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n  },\n  \"allowed_root_dirs\": [\n    \"assets\",\n    \"blocks\",\n    \"config\",\n    \"layout\",\n    \"locales\",\n    \"sections\",\n    \"snippets\",\n    \"templates\"\n  ],\n  \"overlay_governance\": {\n    \"schema_version\": 1,\n    \"status\": \"ready\",\n    \"materialization_allowed\": true,\n    \"evaluation\": {\n      \"schemaVersion\": 1,\n      \"store\": \"alpha-store\",\n      \"purpose\": \"check\",\n      \"manifestSchemaVersion\": 2,\n      \"manifestId\": \"neutral-overlay\",\n      \"includeMode\": \"all\",\n      \"registrySchemaVersion\": 2,\n      \"themeIdentity\": {\n        \"name\": \"Neutral Theme\",\n        \"author\": \"Example Author\",\n        \"version\": \"1.2.3\",\n        \"sourcePath\": \"src/config/settings_schema.json\",\n        \"sourceSha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\n      },\n      \"reviewIntent\": null,\n      \"selectedFiles\": [\n        \"assets/additive.js\"\n      ],\n      \"excludedFiles\": [],\n      \"scopeExcludedFiles\": [],\n      \"patches\": [],\n      \"findings\": [],\n      \"deliverable\": false,\n      \"materializedRootHashAlgorithm\": \"theme-tree-sha256-v2\",\n      \"materializedRootSha256\": null\n    }\n  }\n}\n"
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
                schema_version: 1,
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
      "schemaVersion": 1,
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
    fn evaluation_wire_is_schema_one_in_typed_order_with_compact_final_lf() {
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
            schema_version: 1,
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
                "{\"schemaVersion\":1,\"store\":\"alpha-store\",\"purpose\":\"build\",",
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
}
