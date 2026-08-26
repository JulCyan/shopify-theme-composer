use shopify_theme_composer::deploy::target::{
    RequestOptions, ResolutionStatus, Theme, new_requested_target, resolve_branch_theme,
    resolve_listed_theme,
};

fn options(class: &str) -> RequestOptions {
    RequestOptions {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: class.to_owned(),
        deploy_branch: format!("deploy/{class}/store/default"),
        ops_purpose: String::new(),
        target_theme_id: String::new(),
        target_theme_name: String::new(),
        expected_role: String::new(),
        expected_connected_branch: String::new(),
    }
}

fn theme(id: &str, name: &str, role: &str, branch: &str) -> Theme {
    Theme {
        id: id.to_owned(),
        name: name.to_owned(),
        role: role.to_owned(),
        connected_branch: branch.to_owned(),
        processing: false,
        preview_url: String::new(),
        editor_url: String::new(),
    }
}

#[test]
fn requested_target_uses_only_neutral_expected_names_and_field_specific_normalization() {
    for (class, purpose, expected) in [
        (
            "dev",
            "ignored",
            "Shopify Theme Composer Development - Alpha Store",
        ),
        ("main", "ignored", ""),
        (
            "config",
            "",
            "Shopify Theme Composer Operations - Alpha Store",
        ),
        (
            "config",
            "\u{205f}product_pages\u{3000}",
            "Shopify Theme Composer Operations - Product Pages - Alpha Store",
        ),
        (
            "release",
            "summer-sale",
            "Shopify Theme Composer Release - Summer Sale - Alpha Store",
        ),
    ] {
        let mut input = options(class);
        input.source_class = format!("\u{205f}{class}\u{3000}");
        input.ops_purpose = purpose.to_owned();
        input.target_theme_id = "\u{205f}42\u{3000}".to_owned();
        input.target_theme_name = "\u{205f}Preview\u{3000}".to_owned();
        let requested = new_requested_target(input).expect("construct target request");
        assert_eq!(requested.source_class, class);
        assert_eq!(requested.expected_name, expected);
        assert_eq!(requested.target_theme_id, "42");
        assert_eq!(requested.target_theme_name, "Preview");
        assert_eq!(
            requested.expected_connected_branch,
            format!("deploy/{class}/store/default")
        );
    }
}

#[test]
fn constructor_rejects_only_exact_empty_store_authority_and_preserves_branch_role_bytes() {
    for field in ["store", "label", "shopify"] {
        let mut input = options("config");
        match field {
            "store" => input.store.clear(),
            "label" => input.store_label.clear(),
            "shopify" => input.shopify_store.clear(),
            _ => unreachable!(),
        }
        assert!(new_requested_target(input).is_err(), "{field}");
    }

    let mut input = options("config");
    input.store = " ".to_owned();
    input.store_label = " ".to_owned();
    input.shopify_store = " ".to_owned();
    input.expected_role = " Unpublished ".to_owned();
    input.expected_connected_branch = " ".to_owned();
    let requested = new_requested_target(input).expect("exact nonempty values are preserved");
    assert_eq!(requested.store, " ");
    assert_eq!(requested.expected_role, " Unpublished ");
    assert_eq!(requested.expected_connected_branch, " ");
}

#[test]
fn listed_selector_precedence_is_id_then_explicit_name_then_expected_name_without_role_fallback() {
    let mut input = options("config");
    input.ops_purpose = "catalog".to_owned();
    input.target_theme_id = "42".to_owned();
    input.target_theme_name = "Explicit Preview".to_owned();
    input.expected_role = "unpublished".to_owned();
    input.expected_connected_branch = "deploy/connector/store/catalog".to_owned();
    let mut requested = new_requested_target(input).expect("construct request");
    let themes = vec![
        theme("42", "ID Match", "unpublished", ""),
        theme("43", "Explicit Preview", "unpublished", ""),
        theme("44", &requested.expected_name, "unpublished", ""),
        theme("45", "Role Only", "unpublished", ""),
    ];

    let (resolution, target) = resolve_listed_theme(&requested, &themes);
    assert_eq!(resolution.status, ResolutionStatus::Resolved);
    assert_eq!(target.expect("resolved ID target").theme_id, "42");

    requested.target_theme_id.clear();
    assert_eq!(
        resolve_listed_theme(&requested, &themes)
            .1
            .expect("resolved explicit name")
            .theme_id,
        "43"
    );
    requested.target_theme_name.clear();
    assert_eq!(
        resolve_listed_theme(&requested, &themes)
            .1
            .expect("resolved expected name")
            .theme_id,
        "44"
    );
    requested.expected_name.clear();
    assert_eq!(
        resolve_listed_theme(&requested, &themes).0.status,
        ResolutionStatus::TargetMissing,
        "list path never selects by role alone"
    );
}

#[test]
fn list_and_branch_bearing_resolvers_keep_their_distinct_gate_order() {
    let mut dev = options("dev");
    dev.target_theme_id = "42".to_owned();
    dev.expected_connected_branch = " ".to_owned();
    let dev = new_requested_target(dev).expect("construct dev request");
    let live_blank = [theme("42", "Live", " MAIN ", " ")];
    assert_eq!(
        resolve_listed_theme(&dev, &live_blank).0.status,
        ResolutionStatus::RoleMismatch
    );
    assert_eq!(
        resolve_branch_theme(&dev, &live_blank).0.status,
        ResolutionStatus::ConnectorMissing
    );

    let mut nonlive = options("config");
    nonlive.target_theme_id = "43".to_owned();
    nonlive.expected_role = "expected-role".to_owned();
    nonlive.expected_connected_branch = " ".to_owned();
    let nonlive = new_requested_target(nonlive).expect("construct nonlive request");
    let wrong_role_blank = [theme("43", "Preview", "other-role", " ")];
    assert_eq!(
        resolve_listed_theme(&nonlive, &wrong_role_blank).0.status,
        ResolutionStatus::ConnectorMissing
    );
}

#[test]
fn listed_resolution_uses_declared_branch_without_claiming_binding_and_builds_exact_urls() {
    let mut input = options("release");
    input.target_theme_id = "42/unsafe?raw".to_owned();
    input.expected_connected_branch = "deploy/connector/store/release".to_owned();
    let requested = new_requested_target(input).expect("construct request");
    let listed = [theme("42/unsafe?raw", "Release", "unpublished", "")];

    let (resolution, target) = resolve_listed_theme(&requested, &listed);
    let target = target.expect("resolve listed target");
    assert_eq!(resolution.status, ResolutionStatus::Resolved);
    assert!(!resolution.binding_matched);
    assert!(!target.binding_matched);
    assert_eq!(target.connected_branch, "deploy/connector/store/release");
    assert_eq!(
        target.preview_url,
        "https://example.myshopify.com?preview_theme_id=42/unsafe?raw"
    );
    assert_eq!(
        target.editor_url,
        "https://example.myshopify.com/admin/themes/42/unsafe?raw/editor"
    );

    let branch_bearing = [theme(
        "42/unsafe?raw",
        "Release",
        "unpublished",
        "deploy/connector/store/release",
    )];
    let (pure_resolution, pure_target) = resolve_branch_theme(&requested, &branch_bearing);
    assert!(pure_resolution.binding_matched);
    assert!(pure_target.expect("pure target").binding_matched);
}

#[test]
fn resolution_json_is_closed_ordered_and_false_binding_is_never_omitted() {
    let mut input = options("main");
    input.target_theme_id = "missing".to_owned();
    let requested = new_requested_target(input).expect("construct request");
    let (resolution, _) = resolve_listed_theme(&requested, &[]);
    assert_eq!(
        serde_json::to_string_pretty(&resolution).expect("render resolution"),
        concat!(
            "{\n",
            "  \"status\": \"target-missing\",\n",
            "  \"binding_matched\": false,\n",
            "  \"summary\": \"target theme was not found\"\n",
            "}"
        )
    );
}
