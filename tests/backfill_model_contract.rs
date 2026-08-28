use shopify_theme_composer::backfill::{
    BACKFILL_CANNOT_CLAIM, BACKFILL_STAGE, CommitChange, PathDecision, PathProvenance, Report,
    SemanticSummary, classify_path,
};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn assert_decision(
    relative: &str,
    expected_path: &str,
    expected_bucket: &str,
    expected_target: &str,
    expected_status: &str,
    expected_reason: &str,
) {
    let decision = classify_path(relative, "stores/alpha-store");
    assert_eq!(decision.path, expected_path, "{relative}");
    assert_eq!(decision.target_bucket, expected_bucket, "{relative}");
    assert_eq!(decision.target_path, expected_target, "{relative}");
    assert_eq!(decision.status, expected_status, "{relative}");
    assert_eq!(decision.reason, expected_reason, "{relative}");
    assert_eq!(decision.semantic, None, "{relative}");
}

#[test]
fn routine_json_and_locale_paths_have_exact_owner_precedence() {
    for (relative, target) in [
        (
            "config/settings_data.json",
            "stores/alpha-store/config/settings_data.json",
        ),
        (
            "sections/header.json",
            "stores/alpha-store/sections/header.json",
        ),
        (
            "templates/index.json",
            "stores/alpha-store/templates/index.json",
        ),
        (
            "templates/custom/product.json",
            "stores/alpha-store/templates/custom/product.json",
        ),
    ] {
        assert_decision(
            relative,
            relative,
            "store_json",
            target,
            "accepted",
            "store json path",
        );
    }

    assert_decision(
        "locales/en.default.json",
        "locales/en.default.json",
        "overlay_json",
        "overlays/locales/en.default.json",
        "accepted",
        "shared overlay locale",
    );

    let beta_locale = classify_path("locales/de.json", "stores/beta-store");
    assert_eq!(beta_locale.target_bucket, "overlay_json");
    assert_eq!(beta_locale.target_path, "overlays/locales/de.json");

    let absolute_store = classify_path("templates/index.json", "/tmp/alpha-store");
    assert_eq!(
        absolute_store.target_path,
        "/tmp/alpha-store/templates/index.json"
    );
    let rooted_parent = classify_path("templates/index.json", "/../tmp/alpha-store");
    assert_eq!(
        rooted_parent.target_path,
        "/tmp/alpha-store/templates/index.json"
    );

    assert_decision(
        "templates/./nested/../index.json",
        "templates/index.json",
        "store_json",
        "stores/alpha-store/templates/index.json",
        "accepted",
        "store json path",
    );
}

#[test]
fn app_code_nonroutine_and_invalid_paths_remain_rejected() {
    for relative in [
        "assets/theme.js",
        "layout/theme.liquid",
        "snippets/card.json",
        "config/settings_schema.json",
        "sections/nested/header.json",
        "locales/nested/en.json",
        "locales/en.default.JSON",
    ] {
        assert_decision(
            relative,
            relative,
            "no_backfill",
            "",
            "rejected",
            "feature_provenance_deferred",
        );
    }

    for relative in [
        "templates/pf-page.json",
        "templates/product.pagefly.json",
        "templates/PAGEFLY-product.json",
        "templates/landing/pagefly-template.json",
        "locales/pagefly-runtime.json",
        "locales/pf-runtime.json",
    ] {
        assert_decision(
            relative,
            relative,
            "no_backfill",
            "",
            "rejected",
            "app_owned_preserve",
        );
    }

    for (relative, cleaned) in [
        ("", ""),
        ("\0", "\0"),
        ("/templates/index.json", "/templates/index.json"),
        (".", "."),
        ("../outside.json", "../outside.json"),
        (
            "templates/../../outside.json",
            "templates/../../outside.json",
        ),
    ] {
        assert_decision(relative, cleaned, "no_backfill", "", "rejected", "rejected");
    }
}

#[test]
fn full_report_serialization_has_exact_typed_order_and_omission() {
    let semantic = SemanticSummary {
        path: "templates/index.json".to_owned(),
        kind: "json".to_owned(),
        comparison: "three-way".to_owned(),
        write_action: "written".to_owned(),
        json_pointers: vec!["/sections/main/settings/heading".to_owned()],
        semantic_equal: false,
        changed: true,
        summary: "candidate JSON changes were planned".to_owned(),
        error: String::new(),
    };
    let accepted = PathDecision {
        path: "templates/index.json".to_owned(),
        target_bucket: "store_json".to_owned(),
        target_path: "stores/alpha-store/templates/index.json".to_owned(),
        status: "accepted".to_owned(),
        reason: "store json path".to_owned(),
        semantic: Some(semantic.clone()),
    };
    let rejected = PathDecision {
        path: "assets/theme.js".to_owned(),
        target_bucket: "no_backfill".to_owned(),
        target_path: String::new(),
        status: "rejected".to_owned(),
        reason: "feature_provenance_deferred".to_owned(),
        semantic: None,
    };
    let report = Report {
        stage: BACKFILL_STAGE.to_owned(),
        store: "alpha-store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_branch: "main".to_owned(),
        source_commit: SHA_A.to_owned(),
        cursor_ref: "base".to_owned(),
        cursor_commit: SHA_B.to_owned(),
        deploy_ref: "deploy".to_owned(),
        commit_range: "base..deploy".to_owned(),
        head_commit: SHA_C.to_owned(),
        apply: false,
        remote_write: false,
        accepted_paths: Some(vec![accepted]),
        rejected_paths: Some(vec![rejected]),
        semantic_diff_summary: Some(vec![semantic]),
        path_provenance: vec![PathProvenance {
            path: "templates/index.json".to_owned(),
            first_operational_base: SHA_B.to_owned(),
            semantic_base: SHA_B.to_owned(),
            latest_kind: "operational".to_owned(),
            retained_operational: true,
            changes: vec![CommitChange {
                commit: SHA_C.to_owned(),
                parent: SHA_B.to_owned(),
                kind: "operational".to_owned(),
            }],
        }],
        artifact_excluded_paths: vec!["layout/theme.liquid".to_owned()],
        cannot_claim: BACKFILL_CANNOT_CLAIM
            .into_iter()
            .map(str::to_owned)
            .collect(),
    };

    assert_eq!(
        serde_json::to_string_pretty(&report).expect("serialize report"),
        concat!(
            "{\n",
            "  \"stage\": \"Shopify Theme Composer local backfill plan\",\n",
            "  \"store\": \"alpha-store\",\n",
            "  \"shopify_store\": \"example.myshopify.com\",\n",
            "  \"source_branch\": \"main\",\n",
            "  \"source_commit\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\n",
            "  \"cursor_ref\": \"base\",\n",
            "  \"cursor_commit\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\n",
            "  \"deploy_ref\": \"deploy\",\n",
            "  \"commit_range\": \"base..deploy\",\n",
            "  \"head_commit\": \"cccccccccccccccccccccccccccccccccccccccc\",\n",
            "  \"apply\": false,\n",
            "  \"remote_write\": false,\n",
            "  \"accepted_paths\": [\n",
            "    {\n",
            "      \"path\": \"templates/index.json\",\n",
            "      \"target_bucket\": \"store_json\",\n",
            "      \"target_path\": \"stores/alpha-store/templates/index.json\",\n",
            "      \"status\": \"accepted\",\n",
            "      \"reason\": \"store json path\",\n",
            "      \"semantic\": {\n",
            "        \"path\": \"templates/index.json\",\n",
            "        \"kind\": \"json\",\n",
            "        \"comparison\": \"three-way\",\n",
            "        \"write_action\": \"written\",\n",
            "        \"json_pointers\": [\n",
            "          \"/sections/main/settings/heading\"\n",
            "        ],\n",
            "        \"semantic_equal\": false,\n",
            "        \"changed\": true,\n",
            "        \"summary\": \"candidate JSON changes were planned\"\n",
            "      }\n",
            "    }\n",
            "  ],\n",
            "  \"rejected_paths\": [\n",
            "    {\n",
            "      \"path\": \"assets/theme.js\",\n",
            "      \"target_bucket\": \"no_backfill\",\n",
            "      \"status\": \"rejected\",\n",
            "      \"reason\": \"feature_provenance_deferred\"\n",
            "    }\n",
            "  ],\n",
            "  \"semantic_diff_summary\": [\n",
            "    {\n",
            "      \"path\": \"templates/index.json\",\n",
            "      \"kind\": \"json\",\n",
            "      \"comparison\": \"three-way\",\n",
            "      \"write_action\": \"written\",\n",
            "      \"json_pointers\": [\n",
            "        \"/sections/main/settings/heading\"\n",
            "      ],\n",
            "      \"semantic_equal\": false,\n",
            "      \"changed\": true,\n",
            "      \"summary\": \"candidate JSON changes were planned\"\n",
            "    }\n",
            "  ],\n",
            "  \"path_provenance\": [\n",
            "    {\n",
            "      \"path\": \"templates/index.json\",\n",
            "      \"first_operational_base\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\n",
            "      \"semantic_base\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\n",
            "      \"latest_kind\": \"operational\",\n",
            "      \"retained_operational\": true,\n",
            "      \"changes\": [\n",
            "        {\n",
            "          \"commit\": \"cccccccccccccccccccccccccccccccccccccccc\",\n",
            "          \"parent\": \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\n",
            "          \"kind\": \"operational\"\n",
            "        }\n",
            "      ]\n",
            "    }\n",
            "  ],\n",
            "  \"artifact_excluded_paths\": [\n",
            "    \"layout/theme.liquid\"\n",
            "  ],\n",
            "  \"cannot_claim\": [\n",
            "    \"Backfill automation does not push or open a PR\",\n",
            "    \"Backfill cursor is not advanced\",\n",
            "    \"Deploy branch is not updated\",\n",
            "    \"Live theme is not changed\",\n",
            "    \"Remote theme changes outside the declared commit range are not processed\",\n",
            "    \"all configured store rollouts have not been completed\"\n",
            "  ]\n",
            "}"
        )
    );
}

#[test]
fn empty_report_preserves_required_null_arrays_and_omits_optional_evidence() {
    let report = Report {
        stage: BACKFILL_STAGE.to_owned(),
        store: "alpha-store".to_owned(),
        shopify_store: String::new(),
        source_branch: "main".to_owned(),
        source_commit: SHA_A.to_owned(),
        cursor_ref: String::new(),
        cursor_commit: String::new(),
        deploy_ref: "HEAD".to_owned(),
        commit_range: "HEAD..HEAD".to_owned(),
        head_commit: String::new(),
        apply: false,
        remote_write: false,
        accepted_paths: None,
        rejected_paths: None,
        semantic_diff_summary: None,
        path_provenance: Vec::new(),
        artifact_excluded_paths: Vec::new(),
        cannot_claim: BACKFILL_CANNOT_CLAIM
            .into_iter()
            .map(str::to_owned)
            .collect(),
    };
    let value = serde_json::to_value(report).expect("serialize empty report");
    let object = value.as_object().expect("report object");

    assert_eq!(object.get("accepted_paths"), Some(&serde_json::Value::Null));
    assert_eq!(object.get("rejected_paths"), Some(&serde_json::Value::Null));
    assert_eq!(
        object.get("semantic_diff_summary"),
        Some(&serde_json::Value::Null)
    );
    for omitted in [
        "shopify_store",
        "cursor_ref",
        "cursor_commit",
        "head_commit",
        "path_provenance",
        "artifact_excluded_paths",
    ] {
        assert!(!object.contains_key(omitted), "{omitted}");
    }
}
