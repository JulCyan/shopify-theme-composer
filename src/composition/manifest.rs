//! Overlay manifest 的严格选择边界。

use super::tree::{OverlayInventory, inspect_overlay};
use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IncludeMode {
    All,
    Selected,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OverlayManifest {
    pub version: u8,
    pub id: String,
    pub include_mode: IncludeMode,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub stores: Vec<String>,
    pub all_stores: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PatchRegistry {
    EmptyV2,
    UnsupportedV2,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OverlaySelection {
    pub manifest: OverlayManifest,
    pub patch_registry: PatchRegistry,
    pub selected: Vec<String>,
    pub excluded: Vec<String>,
    pub scope_excluded: Vec<String>,
    pub inventory: Vec<String>,
    pub source_intersection: Vec<String>,
}

#[derive(Debug)]
pub struct ManifestError {
    category: &'static str,
    context: String,
}

impl ManifestError {
    fn new(category: &'static str, context: impl Into<String>) -> Self {
        Self {
            category,
            context: context.into(),
        }
    }

    pub fn category(&self) -> &'static str {
        self.category
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category, self.context)
    }
}

impl std::error::Error for ManifestError {}

pub fn select_overlay(
    overlay_root: &Path,
    target_store: &str,
    source_paths: &[String],
) -> Result<OverlaySelection, ManifestError> {
    let inventory = inspect_overlay(overlay_root).map_err(ManifestError::from_tree)?;
    let manifest = parse_manifest(&inventory.manifest_json)?;
    let patch_registry = parse_patch_registry(&inventory.patches_json)?;
    validate_referenced_payloads(&manifest, &inventory)?;

    let in_scope = manifest.all_stores || manifest.stores.iter().any(|store| store == target_store);
    if !in_scope {
        let payloads = inventory.payloads;
        return Ok(OverlaySelection {
            manifest,
            patch_registry,
            selected: Vec::new(),
            excluded: Vec::new(),
            scope_excluded: payloads.clone(),
            inventory: payloads,
            source_intersection: Vec::new(),
        });
    }

    let includes: BTreeSet<_> = manifest.includes.iter().map(String::as_str).collect();
    let excludes: BTreeSet<_> = manifest.excludes.iter().map(String::as_str).collect();
    let mut selected = Vec::new();
    let mut excluded = Vec::new();
    for path in &inventory.payloads {
        let included = match manifest.include_mode {
            IncludeMode::All => true,
            IncludeMode::Selected => includes.contains(path.as_str()),
        };
        if included && !excludes.contains(path.as_str()) {
            selected.push(path.clone());
        } else {
            excluded.push(path.clone());
        }
    }
    let source_paths: BTreeSet<_> = source_paths.iter().map(String::as_str).collect();
    let source_intersection = selected
        .iter()
        .filter(|path| source_paths.contains(path.as_str()))
        .cloned()
        .collect();

    Ok(OverlaySelection {
        manifest,
        patch_registry,
        selected,
        excluded,
        scope_excluded: Vec::new(),
        inventory: inventory.payloads,
        source_intersection,
    })
}

impl ManifestError {
    fn from_tree(error: super::tree::TreeError) -> Self {
        Self::new(error.category(), error.to_string())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    version: u8,
    id: String,
    #[serde(rename = "includeMode")]
    include_mode: String,
    includes: Vec<String>,
    excludes: Vec<String>,
    stores: Vec<String>,
    #[serde(rename = "allStores")]
    all_stores: bool,
}

fn parse_manifest(bytes: &[u8]) -> Result<OverlayManifest, ManifestError> {
    let raw: RawManifest = serde_json::from_slice(bytes).map_err(|error| {
        ManifestError::new(
            "overlay-manifest-invalid",
            format!("manifest.json: {error}"),
        )
    })?;
    if raw.version != 2 {
        return Err(ManifestError::new(
            "overlay-manifest-invalid",
            format!("manifest.json: unsupported version {}", raw.version),
        ));
    }
    if !is_lower_kebab_case(&raw.id) {
        return Err(ManifestError::new(
            "overlay-manifest-invalid",
            format!("manifest.json: invalid id {}", raw.id),
        ));
    }
    let include_mode = match raw.include_mode.as_str() {
        "all" if raw.includes.is_empty() => IncludeMode::All,
        "all" => {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                "manifest.json: all includeMode requires empty includes",
            ));
        }
        "selected" if !raw.includes.is_empty() => IncludeMode::Selected,
        "selected" => {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                "manifest.json: selected includeMode requires non-empty includes",
            ));
        }
        _ => {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                format!("manifest.json: invalid includeMode {}", raw.include_mode),
            ));
        }
    };
    validate_paths("includes", &raw.includes)?;
    validate_paths("excludes", &raw.excludes)?;
    if raw.all_stores {
        if !raw.stores.is_empty() {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                "manifest.json: allStores requires empty stores",
            ));
        }
    } else {
        if raw.stores.is_empty() {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                "manifest.json: stores is required when allStores is false",
            ));
        }
        let mut stores = BTreeSet::new();
        for store in &raw.stores {
            if store.is_empty() || store.trim() != store || !stores.insert(store) {
                return Err(ManifestError::new(
                    "overlay-manifest-invalid",
                    format!("manifest.json: invalid or duplicate store {store:?}"),
                ));
            }
        }
    }
    Ok(OverlayManifest {
        version: raw.version,
        id: raw.id,
        include_mode,
        includes: raw.includes,
        excludes: raw.excludes,
        stores: raw.stores,
        all_stores: raw.all_stores,
    })
}

fn validate_paths(field: &str, paths: &[String]) -> Result<(), ManifestError> {
    let mut seen = BTreeSet::new();
    for path in paths {
        if !is_manifest_payload_path(path) {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                format!("manifest.json: invalid {field} path {path:?}"),
            ));
        }
        if !seen.insert(path) {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                format!("manifest.json: duplicate {field} path {path:?}"),
            ));
        }
    }
    Ok(())
}

fn is_manifest_payload_path(path: &str) -> bool {
    super::tree::is_canonical_overlay_payload_path(path)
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

struct RawPatchRegistry {
    version: u8,
    patches: PatchArrayMarker,
}

enum PatchArrayMarker {
    Empty,
    NonEmpty,
}

impl<'de> Deserialize<'de> for PatchArrayMarker {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PatchArrayVisitor;

        impl<'de> Visitor<'de> for PatchArrayVisitor {
            type Value = PatchArrayMarker;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an array of ignored patch entries")
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut nonempty = false;
                while sequence.next_element::<IgnoredAny>()?.is_some() {
                    nonempty = true;
                }
                Ok(if nonempty {
                    PatchArrayMarker::NonEmpty
                } else {
                    PatchArrayMarker::Empty
                })
            }
        }

        deserializer.deserialize_seq(PatchArrayVisitor)
    }
}

enum PatchRegistryField {
    Version,
    Patches,
}

impl<'de> Deserialize<'de> for PatchRegistryField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PatchRegistryFieldVisitor;

        impl Visitor<'_> for PatchRegistryFieldVisitor {
            type Value = PatchRegistryField;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("patch registry field version or patches")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                match value {
                    "version" => Ok(PatchRegistryField::Version),
                    "patches" => Ok(PatchRegistryField::Patches),
                    _ => Err(E::unknown_field(value, &["version", "patches"])),
                }
            }
        }

        deserializer.deserialize_identifier(PatchRegistryFieldVisitor)
    }
}

impl<'de> Deserialize<'de> for RawPatchRegistry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PatchRegistryVisitor;

        impl<'de> Visitor<'de> for PatchRegistryVisitor {
            type Value = RawPatchRegistry;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an exact patch registry object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut version = None;
                let mut patches = None;
                while let Some(field) = map.next_key::<PatchRegistryField>()? {
                    match field {
                        PatchRegistryField::Version => {
                            if version.is_some() {
                                return Err(de::Error::duplicate_field("version"));
                            }
                            version = Some(map.next_value()?);
                        }
                        PatchRegistryField::Patches => {
                            if patches.is_some() {
                                return Err(de::Error::duplicate_field("patches"));
                            }
                            patches = Some(map.next_value()?);
                        }
                    }
                }
                Ok(RawPatchRegistry {
                    version: version.ok_or_else(|| de::Error::missing_field("version"))?,
                    patches: patches.ok_or_else(|| de::Error::missing_field("patches"))?,
                })
            }
        }

        deserializer.deserialize_struct(
            "RawPatchRegistry",
            &["version", "patches"],
            PatchRegistryVisitor,
        )
    }
}

fn parse_patch_registry(bytes: &[u8]) -> Result<PatchRegistry, ManifestError> {
    let raw: RawPatchRegistry = serde_json::from_slice(bytes).map_err(|error| {
        ManifestError::new("patch-registry-invalid", format!("patches.json: {error}"))
    })?;
    if raw.version != 2 {
        return Err(ManifestError::new(
            "patch-registry-invalid",
            format!("patches.json: unsupported version {}", raw.version),
        ));
    }
    match raw.patches {
        PatchArrayMarker::Empty => Ok(PatchRegistry::EmptyV2),
        PatchArrayMarker::NonEmpty => Ok(PatchRegistry::UnsupportedV2),
    }
}

fn validate_referenced_payloads(
    manifest: &OverlayManifest,
    inventory: &OverlayInventory,
) -> Result<(), ManifestError> {
    let available: BTreeSet<_> = inventory.payloads.iter().map(String::as_str).collect();
    for path in manifest.includes.iter().chain(&manifest.excludes) {
        if !available.contains(path.as_str()) {
            return Err(ManifestError::new(
                "overlay-manifest-invalid",
                format!("manifest.json: referenced payload {path:?} is missing or non-regular"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn write(root: &Path, path: &str, bytes: &[u8]) {
        let destination = root.join(path);
        fs::create_dir_all(destination.parent().expect("fixture file has parent"))
            .expect("create fixture parent");
        fs::write(destination, bytes).expect("write fixture");
    }

    fn manifest(
        include_mode: &str,
        includes: &str,
        excludes: &str,
        stores: &str,
        all: bool,
    ) -> String {
        format!(
            r#"{{"version":2,"id":"neutral-overlay","includeMode":"{include_mode}","includes":{includes},"excludes":{excludes},"stores":{stores},"allStores":{all}}}"#
        )
    }

    fn overlay(
        manifest_json: &str,
        patches_json: &str,
        payloads: &[(&str, &[u8])],
    ) -> tempfile::TempDir {
        let temp = tempfile::tempdir().expect("create overlay fixture");
        write(temp.path(), "manifest.json", manifest_json.as_bytes());
        write(temp.path(), "patches.json", patches_json.as_bytes());
        for (path, bytes) in payloads {
            write(temp.path(), path, bytes);
        }
        temp
    }

    fn selection(
        overlay_root: &Path,
        target_store: &str,
        source_paths: &[&str],
    ) -> Result<OverlaySelection, ManifestError> {
        let source_paths = source_paths
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<_>>();
        select_overlay(overlay_root, target_store, &source_paths)
    }

    #[test]
    fn all_mode_keeps_managed_additive_and_source_intersection_in_path_inventory() {
        let overlay = overlay(
            &manifest("all", "[]", "[]", "[]", true),
            r#"{"version":2,"patches":[]}"#,
            &[
                ("assets/additive.js", b"additive"),
                ("sections/present.liquid", b"overlay"),
            ],
        );

        let actual = selection(overlay.path(), "alpha-store", &["sections/present.liquid"])
            .expect("select overlay");

        assert_eq!(actual.patch_registry, PatchRegistry::EmptyV2);
        assert_eq!(
            actual.selected,
            vec!["assets/additive.js", "sections/present.liquid"]
        );
        assert_eq!(
            actual.inventory,
            vec!["assets/additive.js", "sections/present.liquid"]
        );
        assert_eq!(actual.source_intersection, vec!["sections/present.liquid"]);
        assert!(actual.excluded.is_empty());
        assert!(actual.scope_excluded.is_empty());
    }

    #[test]
    fn selected_mode_sorts_selected_and_excluded_with_exclude_winning() {
        let overlay = overlay(
            &manifest(
                "selected",
                r#"["sections/a.liquid","assets/c.js"]"#,
                r#"["sections/a.liquid"]"#,
                "[]",
                true,
            ),
            r#"{"version":2,"patches":[]}"#,
            &[
                ("sections/a.liquid", b"a"),
                ("assets/b.js", b"b"),
                ("assets/c.js", b"c"),
            ],
        );

        let actual = selection(overlay.path(), "alpha-store", &["sections/a.liquid"])
            .expect("select overlay");

        assert_eq!(actual.selected, vec!["assets/c.js"]);
        assert_eq!(actual.excluded, vec!["assets/b.js", "sections/a.liquid"]);
        assert_eq!(actual.source_intersection, Vec::<String>::new());
    }

    #[test]
    fn out_of_scope_excludes_every_payload_after_validating_referenced_payloads() {
        let overlay = overlay(
            &manifest(
                "all",
                "[]",
                r#"["assets/skip.js"]"#,
                r#"["beta-store"]"#,
                false,
            ),
            r#"{"version":2,"patches":[]}"#,
            &[("assets/keep.js", b"keep"), ("assets/skip.js", b"skip")],
        );

        let actual = selection(overlay.path(), "alpha-store", &[]).expect("select overlay");

        assert!(actual.selected.is_empty());
        assert!(actual.excluded.is_empty());
        assert_eq!(
            actual.scope_excluded,
            vec!["assets/keep.js", "assets/skip.js"]
        );
        assert_eq!(actual.inventory.len(), 2);
    }

    #[test]
    fn manifest_rejects_non_exact_schema_and_invalid_selection_contracts() {
        for (name, manifest_json, payloads) in [
            ("missing", r#"{"version":2}"#.to_owned(), vec![("assets/a.js", b"a".as_slice())]),
            ("unknown", manifest("all", "[]", "[]", "[]", true).replace('}', ",\"extra\":true}"), vec![("assets/a.js", b"a".as_slice())]),
            ("duplicate", r#"{"version":2,"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#.to_owned(), vec![("assets/a.js", b"a".as_slice())]),
            ("trailing", format!("{} true", manifest("all", "[]", "[]", "[]", true)), vec![("assets/a.js", b"a".as_slice())]),
            ("version", manifest("all", "[]", "[]", "[]", true).replace("\"version\":2", "\"version\":1"), vec![("assets/a.js", b"a".as_slice())]),
            ("id", manifest("all", "[]", "[]", "[]", true).replace("neutral-overlay", "Neutral overlay"), vec![("assets/a.js", b"a".as_slice())]),
            ("all-includes", manifest("all", r#"["assets/a.js"]"#, "[]", "[]", true), vec![("assets/a.js", b"a".as_slice())]),
            ("selected-empty", manifest("selected", "[]", "[]", "[]", true), vec![("assets/a.js", b"a".as_slice())]),
            ("scope", manifest("all", "[]", "[]", r#"["alpha-store"]"#, true), vec![("assets/a.js", b"a".as_slice())]),
            ("store", manifest("all", "[]", "[]", r#"[" alpha-store "]"#, false), vec![("assets/a.js", b"a".as_slice())]),
            ("duplicate-include", manifest("selected", r#"["assets/a.js","assets/a.js"]"#, "[]", "[]", true), vec![("assets/a.js", b"a".as_slice())]),
            ("bad-path", manifest("selected", r#"["assets/.hidden"]"#, "[]", "[]", true), vec![("assets/a.js", b"a".as_slice())]),
            ("missing-payload", manifest("selected", r#"["assets/a.js"]"#, "[]", "[]", true), vec![]),
        ] {
            let overlay = overlay(&manifest_json, r#"{"version":2,"patches":[]}"#, &payloads);
            let error = selection(overlay.path(), "alpha-store", &[])
                .expect_err(name);
            assert_eq!(error.category(), "overlay-manifest-invalid", "{name}: {error}");
        }
    }

    #[test]
    fn patch_registry_is_exact_and_nonempty_entries_stay_an_unsupported_marker() {
        let valid_manifest = manifest("all", "[]", "[]", "[]", true);
        let fixture = overlay(
            &valid_manifest,
            r#"{"version":2,"patches":[{"unfrozen":"entry"},null,9]}"#,
            &[("assets/a.js", b"a")],
        );
        let actual = selection(fixture.path(), "alpha-store", &[]).expect("nonempty marker");
        assert_eq!(actual.patch_registry, PatchRegistry::UnsupportedV2);

        for registry in [
            r#"{"version":1,"patches":[]}"#,
            r#"{"version":2,"patches":null}"#,
            r#"{"version":2,"patches":[],"extra":true}"#,
            r#"{"version":2,"version":2,"patches":[]}"#,
            r#"{"version":2,"patches":[]} false"#,
        ] {
            let overlay = overlay(&valid_manifest, registry, &[("assets/a.js", b"a")]);
            let error =
                selection(overlay.path(), "alpha-store", &[]).expect_err("invalid registry");
            assert_eq!(error.category(), "patch-registry-invalid", "{error}");
        }
    }

    #[test]
    fn patch_registry_marks_arbitrary_entries_without_value_materialization() {
        let fixture = overlay(
            &manifest("all", "[]", "[]", "[]", true),
            r#"{"version":2,"patches":[true,{"unknown":[null,{"nested":"value"}]},["array",7]]}"#,
            &[("assets/a.js", b"a")],
        );
        let actual = selection(fixture.path(), "alpha-store", &[]).expect("unsupported marker");
        assert_eq!(actual.patch_registry, PatchRegistry::UnsupportedV2);
        let prohibited = ["Vec<", "serde_json::", "Value>"].concat();
        assert!(
            !include_str!("manifest.rs").contains(&prohibited),
            "nonempty patch entries must be ignored instead of materialized"
        );
    }

    #[test]
    fn controls_must_be_regular_files_and_never_become_payloads() {
        let root = tempfile::tempdir().expect("create overlay fixture");
        write(
            root.path(),
            "manifest.json",
            manifest("all", "[]", "[]", "[]", true).as_bytes(),
        );
        fs::create_dir(root.path().join("patches.json")).expect("create invalid control directory");
        let error = selection(root.path(), "alpha-store", &[]).expect_err("control directory");
        assert_eq!(error.category(), "overlay-layer-invalid", "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn control_file_symlinks_are_rejected() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().expect("create overlay fixture");
        let target = tempfile::tempdir().expect("create control target");
        write(
            target.path(),
            "patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        write(
            root.path(),
            "manifest.json",
            manifest("all", "[]", "[]", "[]", true).as_bytes(),
        );
        symlink(
            target.path().join("patches.json"),
            root.path().join("patches.json"),
        )
        .expect("create control symlink");
        let error = selection(root.path(), "alpha-store", &[]).expect_err("control symlink");
        assert_eq!(error.category(), "overlay-layer-invalid", "{error}");
    }
}
