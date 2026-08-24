//! 项目级多店铺 registry 合同。

use std::{
    collections::{HashMap, HashSet},
    fmt, fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

pub const REGISTRY_FILE: &str = "stores-config.yaml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectError {
    message: String,
}

impl ProjectError {
    fn registry(message: impl Into<String>) -> Self {
        Self {
            message: format!("validate store registry: {}", message.into()),
        }
    }
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ProjectError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegistryMeta {
    pub version: u64,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegistryDefaults {
    pub source_path: String,
    pub runtime_path: String,
    pub dist_path: String,
    pub worktree_dev: Option<WorktreeDev>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeDev {
    pub slot_count: u16,
    pub base_port: u16,
    pub theme_name_pattern: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RolloutStatus {
    BaselineImported,
    Planned,
    Blocked,
    Retired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoreConfig {
    pub id: String,
    pub label: String,
    pub shopify_store: String,
    pub enabled: bool,
    pub golden: Option<bool>,
    pub overlay_path: String,
    pub rollout_status: Option<RolloutStatus>,
    pub live_url: Option<String>,
    pub worktree_dev: Option<WorktreeDev>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoreRegistry {
    pub meta: RegistryMeta,
    pub defaults: RegistryDefaults,
    pub stores: Vec<StoreConfig>,
    pub archived: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct ProjectStore {
    pub project_root: PathBuf,
    pub source_root: PathBuf,
    pub store_root: PathBuf,
    pub runtime_base: PathBuf,
    pub dist_base: PathBuf,
    pub registry_store_count: usize,
    pub store: StoreConfig,
}

pub fn resolve_project_store(root: &Path, store: &str) -> Result<ProjectStore, ProjectError> {
    validate_safe_id(store, "requested store id")?;
    let registry_path = root.join(REGISTRY_FILE);
    let yaml = fs::read_to_string(&registry_path).map_err(|error| {
        ProjectError::registry(format!(
            "missing {REGISTRY_FILE} at {} ({error})",
            registry_path.display()
        ))
    })?;
    scan_yaml_keys(&yaml)?;
    let registry: StoreRegistry = serde_yaml_ng::from_str(&yaml)
        .map_err(|error| ProjectError::registry(format!("parse {REGISTRY_FILE}: {error}")))?;
    validate_registry(&registry)?;
    let selected = registry
        .stores
        .iter()
        .find(|entry| entry.id == store)
        .cloned()
        .ok_or_else(|| {
            ProjectError::registry(format!("requested store `{store}` does not exist"))
        })?;
    if !selected.enabled {
        return Err(ProjectError::registry(format!(
            "requested store `{store}` is disabled"
        )));
    }
    Ok(ProjectStore {
        project_root: root.to_path_buf(),
        source_root: root.join("src"),
        store_root: root.join("stores").join(store),
        runtime_base: root.join(&registry.defaults.runtime_path),
        dist_base: root.join(&registry.defaults.dist_path),
        registry_store_count: registry.stores.len(),
        store: selected,
    })
}

fn validate_registry(registry: &StoreRegistry) -> Result<(), ProjectError> {
    if registry.meta.version == 0 {
        return Err(ProjectError::registry(
            "meta.version must be greater than zero",
        ));
    }
    validate_non_empty(&registry.defaults.source_path, "defaults.sourcePath")?;
    validate_non_empty(&registry.defaults.runtime_path, "defaults.runtimePath")?;
    validate_non_empty(&registry.defaults.dist_path, "defaults.distPath")?;
    if registry.defaults.source_path != "src" {
        return Err(ProjectError::registry("defaults.sourcePath must be `src`"));
    }
    validate_worktree(
        registry.defaults.worktree_dev.as_ref(),
        "defaults.worktreeDev",
    )?;
    if registry.stores.is_empty() {
        return Err(ProjectError::registry(
            "stores must contain at least one store",
        ));
    }
    let mut ids = HashSet::new();
    let mut golden_count = 0;
    for entry in &registry.stores {
        validate_safe_id(&entry.id, "stores[].id")?;
        if !ids.insert(entry.id.as_str()) {
            return Err(ProjectError::registry(format!(
                "duplicate store id `{}`",
                entry.id
            )));
        }
        validate_non_empty(&entry.label, "stores[].label")?;
        validate_non_empty(&entry.shopify_store, "stores[].shopifyStore")?;
        if entry.shopify_store.chars().any(char::is_whitespace) {
            return Err(ProjectError::registry(format!(
                "stores[{}].shopifyStore must not contain whitespace",
                entry.id
            )));
        }
        let canonical_overlay = format!("stores/{}", entry.id);
        if entry.overlay_path != canonical_overlay {
            return Err(ProjectError::registry(format!(
                "stores[{}].overlayPath must be `{canonical_overlay}`",
                entry.id
            )));
        }
        if entry.golden == Some(true) {
            if !entry.enabled {
                return Err(ProjectError::registry(format!(
                    "golden store `{}` must be enabled",
                    entry.id
                )));
            }
            golden_count += 1;
        }
        validate_worktree(entry.worktree_dev.as_ref(), "stores[].worktreeDev")?;
    }
    if golden_count != 1 {
        return Err(ProjectError::registry(format!(
            "exactly one golden store is required (found {golden_count})"
        )));
    }
    if let Some(archived) = &registry.archived {
        let mut archived_ids = HashSet::new();
        for id in archived {
            validate_safe_id(id, "archived[]")?;
            if !archived_ids.insert(id.as_str()) {
                return Err(ProjectError::registry(format!(
                    "duplicate archived id `{id}`"
                )));
            }
            if ids.contains(id.as_str()) {
                return Err(ProjectError::registry(format!(
                    "store `{id}` cannot also be archived"
                )));
            }
        }
    }
    Ok(())
}

fn validate_non_empty(value: &str, path: &str) -> Result<(), ProjectError> {
    if value.is_empty() {
        return Err(ProjectError::registry(format!("{path} must not be empty")));
    }
    Ok(())
}

fn validate_safe_id(value: &str, path: &str) -> Result<(), ProjectError> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(ProjectError::registry(format!(
            "{path} must be a safe ASCII segment"
        )));
    }
    Ok(())
}

fn validate_worktree(value: Option<&WorktreeDev>, path: &str) -> Result<(), ProjectError> {
    let Some(value) = value else {
        return Ok(());
    };
    if value.slot_count == 0 {
        return Err(ProjectError::registry(format!(
            "{path}.slotCount must be greater than zero"
        )));
    }
    let last_port = u32::from(value.base_port) + u32::from(value.slot_count) - 1;
    if value.base_port != 0 && last_port > 65_535 {
        return Err(ProjectError::registry(format!(
            "{path} port range exceeds 65535"
        )));
    }
    if is_credential_like(&value.theme_name_pattern) {
        return Err(ProjectError::registry(format!(
            "{path}.themeNamePattern must not be credential-like"
        )));
    }
    Ok(())
}

fn scan_yaml_keys(yaml: &str) -> Result<(), ProjectError> {
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml)
        .map_err(|error| ProjectError::registry(format!("parse {REGISTRY_FILE}: {error}")))?;
    scan_value_keys(&value, "root")?;
    scan_normalized_line_keys(yaml)
}

fn scan_value_keys(value: &serde_yaml_ng::Value, path: &str) -> Result<(), ProjectError> {
    match value {
        serde_yaml_ng::Value::Mapping(mapping) => {
            for (key, child) in mapping {
                let key = key.as_str().ok_or_else(|| {
                    ProjectError::registry(format!("non-string mapping key at {path}"))
                })?;
                if is_credential_like(key) {
                    return Err(ProjectError::registry(format!(
                        "credential-like key `{key}` at {path}"
                    )));
                }
                scan_value_keys(child, &format!("{path}.{key}"))?;
            }
        }
        serde_yaml_ng::Value::Sequence(items) => {
            for (index, child) in items.iter().enumerate() {
                scan_value_keys(child, &format!("{path}[{index}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn scan_normalized_line_keys(yaml: &str) -> Result<(), ProjectError> {
    let mut scopes: HashMap<(usize, usize), HashSet<String>> = HashMap::new();
    let mut list_generations: Vec<(usize, usize)> = Vec::new();
    let mut list_counts: HashMap<usize, usize> = HashMap::new();
    for line in yaml.lines() {
        let content = line.trim_start();
        if content.is_empty()
            || content.starts_with('#')
            || content.starts_with("---")
            || content.starts_with("...")
        {
            continue;
        }
        let indent = line.len() - content.len();
        let (key_indent, mapping) = if let Some(rest) = content.strip_prefix("- ") {
            list_generations.retain(|(level, _)| *level < indent);
            let next = list_counts
                .entry(indent)
                .and_modify(|count| *count += 1)
                .or_insert(1);
            list_generations.push((indent, *next));
            (indent + 1, rest)
        } else {
            list_generations.retain(|(level, _)| *level < indent);
            (indent, content)
        };
        let Some((raw_key, _)) = mapping.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().trim_matches(['\'', '"']);
        if key.is_empty() || key.contains(['{', '}', '[', ']']) {
            continue;
        }
        let generation = list_generations
            .iter()
            .filter(|(level, _)| *level < key_indent)
            .fold(0usize, |value, (_, item)| {
                value.wrapping_mul(31).wrapping_add(*item)
            });
        let seen = scopes.entry((key_indent, generation)).or_default();
        if !seen.insert(key.to_ascii_lowercase()) {
            return Err(ProjectError::registry(format!(
                "duplicate YAML key `{key}` after lowercase normalization"
            )));
        }
    }
    Ok(())
}

fn is_credential_like(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "cookie",
        "credential",
        "accesstoken",
        "themeaccess",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::resolve_project_store;
    use std::fs;
    use tempfile::TempDir;

    fn project(registry: &str) -> TempDir {
        let root = tempfile::tempdir().expect("create registry root");
        fs::write(root.path().join("stores-config.yaml"), registry).expect("write registry");
        root
    }

    fn valid() -> &'static str {
        "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/theme\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n  - id: beta-store\n    label: Beta Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    overlayPath: stores/beta-store\n    rolloutStatus: planned\n"
    }

    #[test]
    fn resolves_only_the_current_canonical_registry_contract() {
        let root = project(valid());
        let resolved =
            resolve_project_store(root.path(), "alpha-store").expect("resolve current registry");
        assert_eq!(resolved.source_root, root.path().join("src"));
        assert_eq!(resolved.store_root, root.path().join("stores/alpha-store"));
        assert_eq!(resolved.registry_store_count, 2);
        assert_eq!(resolved.store.id, "alpha-store");
    }

    #[test]
    fn rejects_structural_and_sensitive_registry_bypasses_before_resolution() {
        let cases = [
            (
                valid().replacen("meta:", "meta:\n  Version: 1", 1),
                "duplicate normalized key",
            ),
            (
                valid().replacen("meta:", "unknown: true\nmeta:", 1),
                "unknown field",
            ),
            (
                format!("{}---\nmeta:\n  version: 1\n", valid()),
                "multiple documents",
            ),
            (
                valid().replacen("meta:", "apiToken: no\nmeta:", 1),
                "credential-like key",
            ),
            (
                valid().replacen("    golden: true\n", "", 1),
                "missing golden",
            ),
            (
                valid().replacen("baseline-imported", "unexpected", 1),
                "rollout status",
            ),
            (
                valid().replacen("sourcePath: src", "sourcePath: elsewhere", 1),
                "source bypass",
            ),
            (
                valid().replacen("stores/alpha-store", "overlays/alpha", 1),
                "overlay bypass",
            ),
        ];
        for (registry, name) in cases {
            let root = project(&registry);
            let error = resolve_project_store(root.path(), "alpha-store").expect_err(name);
            assert!(error.to_string().contains("validate store registry"));
        }
        let root = tempfile::tempdir().expect("create legacy root");
        fs::write(root.path().join("stores.config.json"), "{}").expect("write legacy registry");
        assert!(resolve_project_store(root.path(), "alpha-store").is_err());
    }
}
