//! Backfill 的纯所有权模型与机器可读报告合同。

use serde::Serialize;

pub const BACKFILL_STAGE: &str = "Shopify Theme Composer local backfill plan";

pub const BACKFILL_CANNOT_CLAIM: [&str; 6] = [
    "Backfill automation does not push or open a PR",
    "Backfill cursor is not advanced",
    "Deploy branch is not updated",
    "Live theme is not changed",
    "Remote theme changes outside the declared commit range are not processed",
    "all configured store rollouts have not been completed",
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CommitChange {
    pub commit: String,
    pub parent: String,
    pub kind: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PathProvenance {
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub first_operational_base: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub semantic_base: String,
    pub latest_kind: String,
    #[serde(skip_serializing_if = "is_false")]
    pub retained_operational: bool,
    pub changes: Vec<CommitChange>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PathDecision {
    pub path: String,
    pub target_bucket: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_path: String,
    pub status: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticSummary>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SemanticSummary {
    pub path: String,
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub comparison: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub write_action: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub json_pointers: Vec<String>,
    pub semantic_equal: bool,
    pub changed: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Report {
    pub stage: String,
    pub store: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub shopify_store: String,
    pub source_branch: String,
    pub source_commit: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_ref: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cursor_commit: String,
    pub deploy_ref: String,
    pub commit_range: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub head_commit: String,
    pub apply: bool,
    pub remote_write: bool,
    pub accepted_paths: Option<Vec<PathDecision>>,
    pub rejected_paths: Option<Vec<PathDecision>>,
    pub semantic_diff_summary: Option<Vec<SemanticSummary>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub path_provenance: Vec<PathProvenance>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifact_excluded_paths: Vec<String>,
    pub cannot_claim: Vec<String>,
}

pub fn classify_path(relative_path: &str, store_overlay_path: &str) -> PathDecision {
    let Some(clean) = clean_theme_path(relative_path) else {
        return rejected(relative_path.to_owned(), "rejected");
    };

    if is_app_owned_path(&clean) {
        return rejected(clean, "app_owned_preserve");
    }
    if is_direct_child_with_suffix(&clean, "locales", ".json") {
        let target = join_slash("overlays", &clean);
        return accepted(clean, "overlay_json", target, "shared overlay locale");
    }
    if is_store_owned_json_path(&clean) {
        let target = join_slash(store_overlay_path, &clean);
        return accepted(clean, "store_json", target, "store json path");
    }
    rejected(clean, "feature_provenance_deferred")
}

fn accepted(path: String, bucket: &str, target: String, reason: &str) -> PathDecision {
    PathDecision {
        path,
        target_bucket: bucket.to_owned(),
        target_path: target,
        status: "accepted".to_owned(),
        reason: reason.to_owned(),
        semantic: None,
    }
}

fn rejected(path: String, reason: &str) -> PathDecision {
    PathDecision {
        path,
        target_bucket: "no_backfill".to_owned(),
        target_path: String::new(),
        status: "rejected".to_owned(),
        reason: reason.to_owned(),
        semantic: None,
    }
}

fn clean_theme_path(relative_path: &str) -> Option<String> {
    if relative_path.is_empty() || relative_path.contains('\0') || relative_path.starts_with('/') {
        return None;
    }

    let clean = clean_slash_path(relative_path);
    if clean == "." || clean == ".." || clean.starts_with("../") {
        None
    } else {
        Some(clean)
    }
}

fn clean_slash_path(path: &str) -> String {
    let rooted = path.starts_with('/');
    let mut components = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." if components.last().is_some_and(|last| *last != "..") => {
                components.pop();
            }
            ".." if rooted => {}
            ".." => components.push(component),
            _ => components.push(component),
        }
    }
    if components.is_empty() && rooted {
        "/".to_owned()
    } else if components.is_empty() {
        ".".to_owned()
    } else if rooted {
        format!("/{}", components.join("/"))
    } else {
        components.join("/")
    }
}

fn join_slash(prefix: &str, suffix: &str) -> String {
    if prefix.is_empty() {
        clean_slash_path(suffix)
    } else {
        clean_slash_path(&format!("{prefix}/{suffix}"))
    }
}

fn is_store_owned_json_path(clean: &str) -> bool {
    clean == "config/settings_data.json"
        || is_direct_child_with_suffix(clean, "sections", ".json")
        || (clean.starts_with("templates/") && clean.ends_with(".json"))
}

fn is_direct_child_with_suffix(clean: &str, directory: &str, suffix: &str) -> bool {
    let Some(rest) = clean
        .strip_prefix(directory)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/') && rest.ends_with(suffix)
}

fn is_app_owned_path(clean: &str) -> bool {
    let lower_clean = clean.to_lowercase();
    let lower_base = lower_clean.rsplit('/').next().unwrap_or(&lower_clean);
    lower_base.starts_with("pf-")
        || lower_base.starts_with("pagefly-")
        || lower_base.starts_with("pagefly.")
        || lower_base.contains(".pf-")
        || lower_base.contains(".pagefly.")
        || lower_base.contains(".pagefly-")
        || lower_clean.contains("/pf-")
        || lower_clean.contains("/pagefly-")
        || lower_clean.contains("/pagefly.")
}

const fn is_false(value: &bool) -> bool {
    !*value
}
