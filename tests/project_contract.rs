use std::{fs, path::Path};

use shopify_theme_composer::project::resolve_project_store;
use tempfile::TempDir;

fn project_with_registry(registry: &str) -> TempDir {
    let project = tempfile::tempdir().expect("create project");
    fs::write(project.path().join("stores-config.yaml"), registry).expect("write registry");
    project
}

fn valid_registry() -> &'static str {
    r#"
meta:
  version: 1
defaults:
  sourcePath: src
  runtimePath: .runtime/theme
  distPath: dist
stores:
  - id: alpha-store
    label: Alpha Store
    shopifyStore: example.myshopify.com
    enabled: true
    golden: true
    overlayPath: stores/alpha-store
    rolloutStatus: baseline-imported
  - id: beta-store
    label: Beta Store
    shopifyStore: example.myshopify.com
    enabled: true
    overlayPath: stores/beta-store
    rolloutStatus: planned
"#
}

fn assert_registry_error(root: &Path, store: &str, expected: &str, context: &str) {
    let error = resolve_project_store(root, store).expect_err(context);
    let rendered = error.to_string();
    assert!(rendered.contains("validate store registry"));
    assert!(rendered.contains(expected), "{rendered}");
}

fn assert_registry_error_with(root: &Path, registry: &str, context: &str) {
    let error = resolve_project_store(root, "alpha-store").expect_err(context);
    let rendered = error.to_string();
    assert!(rendered.contains("validate store registry"));
    assert!(rendered.contains(registry), "{rendered}");
}

#[test]
fn resolves_valid_current_registry_to_canonical_roots() {
    // A resolver that does not parse the registry must not produce a project store.
    let project = project_with_registry(valid_registry());
    let resolved =
        resolve_project_store(project.path(), "alpha-store").expect("valid registry resolves");
    let rendered = format!("{resolved:?}");
    assert!(rendered.contains("alpha-store"));
    assert!(rendered.contains("src"));
    assert!(rendered.contains("stores/alpha-store"));
}

#[test]
fn rejects_duplicate_keys_after_lowercase_normalization() {
    let project =
        project_with_registry(&valid_registry().replacen("meta:", "meta:\n  Version: 1", 1));
    assert_registry_error(
        project.path(),
        "alpha-store",
        "duplicate YAML key",
        "duplicate normalized key is rejected",
    );
}

#[test]
fn rejects_unknown_fields_before_any_theme_scan() {
    let project =
        project_with_registry(&valid_registry().replacen("meta:", "unexpected: true\nmeta:", 1));
    assert_registry_error(
        project.path(),
        "alpha-store",
        "unknown field",
        "unknown root field is rejected",
    );
}

#[test]
fn rejects_multiple_yaml_documents_before_theme_scan() {
    let project =
        project_with_registry(&format!("{}\n---\nmeta:\n  version: 1\n", valid_registry()));
    assert_registry_error(
        project.path(),
        "alpha-store",
        "more than one document",
        "second YAML document is rejected",
    );
}

#[test]
fn rejects_credential_like_keys_before_theme_scan() {
    let project =
        project_with_registry(&valid_registry().replacen("meta:", "apiToken: no\nmeta:", 1));
    assert_registry_error(
        project.path(),
        "alpha-store",
        "credential-like key `apiToken`",
        "credential-like key is rejected",
    );
}

#[test]
fn rejects_invalid_golden_enabled_and_rollout_contracts() {
    for (name, replacement, expected) in [
        (
            "no golden",
            "    golden: true\n",
            "exactly one golden store",
        ),
        (
            "disabled golden",
            "    enabled: false\n    golden: true\n",
            "golden store",
        ),
        (
            "unknown status",
            "    rolloutStatus: unknown\n",
            "rolloutStatus",
        ),
    ] {
        let registry = match name {
            "no golden" => valid_registry().replacen(replacement, "", 1),
            "disabled golden" => {
                valid_registry().replacen("    enabled: true\n    golden: true\n", replacement, 1)
            }
            _ => {
                valid_registry().replacen("    rolloutStatus: baseline-imported\n", replacement, 1)
            }
        };
        let project = project_with_registry(&registry);
        assert_registry_error(project.path(), "alpha-store", expected, name);
    }
}

#[test]
fn rejects_unsafe_or_unknown_or_disabled_store_ids() {
    for (requested, registry, expected, name) in [
        (
            "../alpha",
            valid_registry().to_owned(),
            "requested store id",
            "unsafe requested id",
        ),
        (
            "missing",
            valid_registry().to_owned(),
            "does not exist",
            "unknown store",
        ),
        (
            "beta-store",
            valid_registry().replacen(
                "  - id: beta-store\n    label: Beta Store\n    shopifyStore: example.myshopify.com\n    enabled: true",
                "  - id: beta-store\n    label: Beta Store\n    shopifyStore: example.myshopify.com\n    enabled: false",
                1,
            ),
            "is disabled",
            "disabled store",
        ),
        (
            "alpha-store",
            valid_registry().replacen("alpha-store", "alpha/store", 1),
            "stores[].id",
            "unsafe configured id",
        ),
    ] {
        let project = project_with_registry(&registry);
        assert_registry_error(project.path(), requested, expected, name);
    }
}

#[test]
fn rejects_noncanonical_source_or_overlay_paths_before_theme_scan() {
    for (registry, expected, name) in [
        (
            valid_registry().replacen("sourcePath: src", "sourcePath: source", 1),
            "defaults.sourcePath",
            "source path",
        ),
        (
            valid_registry().replacen(
                "overlayPath: stores/alpha-store",
                "overlayPath: overlays/alpha",
                1,
            ),
            "overlayPath",
            "overlay path",
        ),
    ] {
        let project = project_with_registry(&registry);
        assert_registry_error(project.path(), "alpha-store", expected, name);
    }
}

#[test]
fn rejects_legacy_json_without_current_yaml_before_theme_scan() {
    let project = tempfile::tempdir().expect("create project");
    fs::write(project.path().join("stores.config.json"), "{}").expect("write legacy registry");
    assert_registry_error(
        project.path(),
        "alpha-store",
        "missing stores-config.yaml",
        "legacy registry does not form a compatibility path",
    );
}

#[test]
fn neutral_fixture_resolves_before_any_theme_scan() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project");
    let resolved =
        resolve_project_store(&fixture, "alpha-store").expect("fixture registry resolves");

    assert_eq!(resolved.registry_store_count, 2);
    assert_eq!(resolved.store.shopify_store, "example.myshopify.com");
    assert_eq!(resolved.source_root, fixture.join("src"));
    assert_eq!(resolved.store_root, fixture.join("stores/alpha-store"));
}

#[test]
fn archived_stores_are_exact_objects_and_only_active_collisions_fail() {
    let archived = valid_registry().replacen(
        "stores:\n",
        "archived:\n  - id: retired-store\n    label: Retired Store\n    reason: retired\nstores:\n",
        1,
    );
    let project = project_with_registry(&archived);
    resolve_project_store(project.path(), "alpha-store").expect("valid archived object");

    let unknown = archived.replacen(
        "    reason: retired",
        "    reason: retired\n    extra: no",
        1,
    );
    let project = project_with_registry(&unknown);
    assert_registry_error_with(project.path(), "unknown field", "archived unknown field");

    let collision = archived.replacen("retired-store", "alpha-store", 1);
    let project = project_with_registry(&collision);
    assert_registry_error_with(
        project.path(),
        "cannot also be archived",
        "active archived collision",
    );
}

#[test]
fn yaml_key_scan_handles_nested_flow_quoted_and_block_scalars() {
    let nested = valid_registry().replacen(
        "meta:\n  version: 1",
        "meta:\n  version: 1\n  nested:\n    Key: one\n    key: two",
        1,
    );
    let project = project_with_registry(&nested);
    assert_registry_error_with(
        project.path(),
        "duplicate YAML key `key`",
        "nested duplicate",
    );

    let flow = valid_registry().replacen(
        "meta:\n  version: 1",
        "meta: {version: 1, Key: one, key: two}",
        1,
    );
    let project = project_with_registry(&flow);
    assert_registry_error_with(project.path(), "duplicate YAML key `key`", "flow duplicate");

    let quoted = valid_registry().replacen(
        "meta:\n  version: 1",
        "meta:\n  version: 1\n  'Key': one\n  \"key\": two",
        1,
    );
    let project = project_with_registry(&quoted);
    assert_registry_error_with(
        project.path(),
        "duplicate YAML key `key`",
        "quoted duplicate",
    );

    let scalar = valid_registry().replacen(
        "label: Alpha Store",
        "label: |-\n      Meta:\n      meta:",
        1,
    );
    let project = project_with_registry(&scalar);
    resolve_project_store(project.path(), "alpha-store")
        .expect("block scalar text is not mapping keys");
}

#[test]
fn rollout_status_is_required_and_only_allows_the_four_contract_values() {
    let missing = valid_registry().replacen("    rolloutStatus: planned\n", "", 1);
    let project = project_with_registry(&missing);
    assert_registry_error_with(project.path(), "rolloutStatus", "missing rollout status");

    for status in ["baseline-imported", "planned", "blocked", "retired"] {
        let registry = valid_registry().replacen("planned", status, 1);
        let project = project_with_registry(&registry);
        resolve_project_store(project.path(), "alpha-store").expect(status);
    }
    let project = project_with_registry(&valid_registry().replacen("planned", "unknown", 1));
    assert_registry_error_with(project.path(), "rolloutStatus", "unknown rollout status");
}

#[test]
fn worktree_defaults_and_validation_follow_the_registry_contract() {
    let defaulted = valid_registry().replacen(
        "defaults:\n",
        "defaults:\n  worktreeDev:\n    slotCount: 2\n",
        1,
    );
    let project = project_with_registry(&defaulted);
    resolve_project_store(project.path(), "alpha-store").expect("worktree defaults accepted");

    let overflow = defaulted.replacen("slotCount: 2", "slotCount: 2\n    basePort: 65535", 1);
    let project = project_with_registry(&overflow);
    assert_registry_error_with(project.path(), "port range", "worktree port overflow");

    let credential = defaulted.replacen(
        "slotCount: 2",
        "slotCount: 2\n    themeNamePattern: apiToken",
        1,
    );
    let project = project_with_registry(&credential);
    assert_registry_error_with(
        project.path(),
        "themeNamePattern",
        "credential-like theme pattern",
    );
}

#[test]
fn effective_worktree_base_uses_builtin_then_positive_default_then_store_override() {
    let builtin = project_with_registry(valid_registry());
    assert_eq!(
        resolve_project_store(builtin.path(), "alpha-store")
            .expect("builtin worktree base")
            .worktree_base_port,
        9_296
    );

    let with_default = valid_registry().replacen(
        "defaults:\n",
        "defaults:\n  worktreeDev:\n    slotCount: 1\n    basePort: 9300\n",
        1,
    );
    let defaulted = project_with_registry(&with_default);
    assert_eq!(
        resolve_project_store(defaulted.path(), "alpha-store")
            .expect("registry default worktree base")
            .worktree_base_port,
        9_300
    );

    let overridden = with_default.replacen(
        "    rolloutStatus: baseline-imported\n",
        "    rolloutStatus: baseline-imported\n    worktreeDev:\n      slotCount: 1\n      basePort: 9400\n",
        1,
    );
    let store = project_with_registry(&overridden);
    assert_eq!(
        resolve_project_store(store.path(), "alpha-store")
            .expect("store worktree base override")
            .worktree_base_port,
        9_400
    );

    let zero_default = with_default.replacen("basePort: 9300", "basePort: 0", 1);
    let zero = project_with_registry(&zero_default);
    assert_eq!(
        resolve_project_store(zero.path(), "alpha-store")
            .expect("zero default does not override builtin")
            .worktree_base_port,
        9_296
    );
}

#[test]
fn canonical_paths_are_lexically_cleaned_and_alternatives_fail_before_theme_scan() {
    let cleaned = valid_registry()
        .replacen("sourcePath: src", "sourcePath: ./src", 1)
        .replacen(
            "overlayPath: stores/alpha-store",
            "overlayPath: stores/./alpha-store",
            1,
        );
    let project = project_with_registry(&cleaned);
    let resolved =
        resolve_project_store(project.path(), "alpha-store").expect("lexically clean paths");
    assert_eq!(resolved.source_root, project.path().join("src"));
    assert_eq!(
        resolved.store_root,
        project.path().join("stores/alpha-store")
    );

    for (registry, context) in [
        (
            valid_registry().replacen("sourcePath: src", "sourcePath: ../src", 1),
            "defaults.sourcePath",
        ),
        (
            valid_registry().replacen(
                "overlayPath: stores/alpha-store",
                "overlayPath: /tmp/alpha-store",
                1,
            ),
            "overlayPath",
        ),
    ] {
        let project = project_with_registry(&registry);
        assert_registry_error_with(project.path(), context, "noncanonical resolved path");
    }
}

#[test]
fn fixture_manifest_is_exact_v2_wire_and_has_neutral_additive_payload() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project");
    let manifest =
        fs::read_to_string(fixture.join("overlays/manifest.json")).expect("read fixture manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("strict fixture JSON");
    let object = value.as_object().expect("manifest object");
    assert_eq!(object.len(), 7);
    assert_eq!(object.get("version"), Some(&serde_json::json!(2)));
    assert_eq!(
        object.get("id"),
        Some(&serde_json::json!("fixture-overlay"))
    );
    assert_eq!(object.get("includeMode"), Some(&serde_json::json!("all")));
    assert_eq!(object.get("includes"), Some(&serde_json::json!([])));
    assert_eq!(object.get("excludes"), Some(&serde_json::json!([])));
    assert_eq!(object.get("stores"), Some(&serde_json::json!([])));
    assert_eq!(object.get("allStores"), Some(&serde_json::json!(true)));
    assert!(fixture.join("overlays/snippets/fixture.liquid").is_file());
}
