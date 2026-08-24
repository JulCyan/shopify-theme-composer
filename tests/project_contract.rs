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

fn assert_registry_error(root: &Path, store: &str, context: &str) {
    let error = resolve_project_store(root, store).expect_err(context);
    assert!(format!("{error:?}").contains("validate store registry"));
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
        "credential-like key is rejected",
    );
}

#[test]
fn rejects_invalid_golden_enabled_and_rollout_contracts() {
    for (name, replacement) in [
        ("no golden", "    golden: true\n"),
        ("disabled golden", "    enabled: false\n    golden: true\n"),
        ("unknown status", "    rolloutStatus: unknown\n"),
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
        assert_registry_error(project.path(), "alpha-store", name);
    }
}

#[test]
fn rejects_unsafe_or_unknown_or_disabled_store_ids() {
    for (requested, registry, name) in [
        (
            "../alpha",
            valid_registry().to_owned(),
            "unsafe requested id",
        ),
        ("missing", valid_registry().to_owned(), "unknown store"),
        (
            "alpha-store",
            valid_registry().replacen("    enabled: true", "    enabled: false", 1),
            "disabled store",
        ),
        (
            "alpha/store",
            valid_registry().replacen("alpha-store", "alpha/store", 2),
            "unsafe configured id",
        ),
    ] {
        let project = project_with_registry(&registry);
        assert_registry_error(project.path(), requested, name);
    }
}

#[test]
fn rejects_noncanonical_source_or_overlay_paths_before_theme_scan() {
    for (registry, name) in [
        (
            valid_registry().replacen("sourcePath: src", "sourcePath: source", 1),
            "source path",
        ),
        (
            valid_registry().replacen(
                "overlayPath: stores/alpha-store",
                "overlayPath: overlays/alpha",
                1,
            ),
            "overlay path",
        ),
    ] {
        let project = project_with_registry(&registry);
        assert_registry_error(project.path(), "alpha-store", name);
    }
}

#[test]
fn rejects_legacy_json_without_current_yaml_before_theme_scan() {
    let project = tempfile::tempdir().expect("create project");
    fs::write(project.path().join("stores.config.json"), "{}").expect("write legacy registry");
    assert_registry_error(
        project.path(),
        "alpha-store",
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
