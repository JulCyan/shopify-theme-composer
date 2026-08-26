//! Pure deploy target request and resolution contracts.

use std::fmt;

use serde::Serialize;

use super::unicode15::{is_space, simple_lower, simple_upper, trim_space};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetError {
    context: String,
}

impl TargetError {
    fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }
}

impl fmt::Display for TargetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for TargetError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestOptions {
    pub store: String,
    pub store_label: String,
    pub shopify_store: String,
    pub source_class: String,
    pub deploy_branch: String,
    pub ops_purpose: String,
    pub target_theme_id: String,
    pub target_theme_name: String,
    pub expected_role: String,
    pub expected_connected_branch: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RequestedTarget {
    pub store: String,
    pub store_label: String,
    pub shopify_store: String,
    pub source_class: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expected_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_theme_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_theme_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expected_role: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expected_connected_branch: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionStatus {
    Resolved,
    TargetMissing,
    ConnectorMissing,
    RoleMismatch,
    BindingMismatch,
    CliUnavailable,
    Ambiguous,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Resolution {
    pub status: ResolutionStatus,
    pub binding_matched: bool,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub role: String,
    pub connected_branch: String,
    pub processing: bool,
    pub preview_url: String,
    pub editor_url: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Target {
    pub store: String,
    pub store_label: String,
    pub shopify_store: String,
    pub theme_id: String,
    pub theme_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expected_name: String,
    pub role: String,
    pub connected_branch: String,
    pub binding_matched: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub preview_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub editor_url: String,
}

pub fn new_requested_target(options: RequestOptions) -> Result<RequestedTarget, TargetError> {
    if options.store.is_empty() {
        return Err(TargetError::new("store id is required"));
    }
    if options.store_label.is_empty() {
        return Err(TargetError::new("store label is required"));
    }
    if options.shopify_store.is_empty() {
        return Err(TargetError::new("shopify store is required"));
    }
    let source_class = trim_space(&options.source_class);
    if !matches!(source_class, "dev" | "main" | "config" | "release") {
        return Err(TargetError::new(
            "source class must be dev, main, config, or release",
        ));
    }
    let expected_connected_branch = if options.expected_connected_branch.is_empty() {
        options.deploy_branch
    } else {
        options.expected_connected_branch
    };
    Ok(RequestedTarget {
        store: options.store,
        store_label: options.store_label.clone(),
        shopify_store: options.shopify_store,
        source_class: source_class.to_owned(),
        expected_name: expected_name(source_class, &options.store_label, &options.ops_purpose),
        target_theme_id: trim_space(&options.target_theme_id).to_owned(),
        target_theme_name: trim_space(&options.target_theme_name).to_owned(),
        expected_role: options.expected_role,
        expected_connected_branch,
    })
}

pub fn resolve_listed_theme(
    requested: &RequestedTarget,
    themes: &[Theme],
) -> (Resolution, Option<Target>) {
    let matches = matching_themes(requested, themes, false);
    let Some(theme) = unique_match(matches) else {
        return count_resolution(requested, themes, false);
    };
    if theme.processing {
        return (
            unresolved(ResolutionStatus::Error, "target theme is still processing"),
            None,
        );
    }
    if requested.source_class == "dev" && is_live_role(&theme.role) {
        return (
            unresolved(
                ResolutionStatus::RoleMismatch,
                "dev source cannot target Live",
            ),
            None,
        );
    }
    if trim_space(&requested.expected_connected_branch).is_empty() {
        return (
            unresolved(
                ResolutionStatus::ConnectorMissing,
                "target theme has no declared connected branch",
            ),
            None,
        );
    }
    if !requested.expected_role.is_empty() && theme.role != requested.expected_role {
        return (
            unresolved(
                ResolutionStatus::RoleMismatch,
                "target role does not match the expected role",
            ),
            None,
        );
    }
    let target = target_from_theme(
        requested,
        theme,
        requested.expected_connected_branch.clone(),
        false,
    );
    (
        Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: false,
            summary:
                "target resolved from Shopify theme list; connected branch declared from request"
                    .to_owned(),
            error: None,
        },
        Some(target),
    )
}

pub fn resolve_branch_theme(
    requested: &RequestedTarget,
    themes: &[Theme],
) -> (Resolution, Option<Target>) {
    let matches = matching_themes(requested, themes, true);
    if matches.is_empty() {
        return (
            unresolved(
                ResolutionStatus::TargetMissing,
                "target theme was not found",
            ),
            None,
        );
    }
    if matches.len() > 1 {
        return (
            unresolved(
                ResolutionStatus::Ambiguous,
                "target theme matched multiple themes",
            ),
            None,
        );
    }
    let theme = matches[0];
    if trim_space(&theme.connected_branch).is_empty() {
        return (
            unresolved(
                ResolutionStatus::ConnectorMissing,
                "target theme has no connected branch",
            ),
            None,
        );
    }
    if requested.source_class == "dev" && is_live_role(&theme.role) {
        return (
            unresolved(
                ResolutionStatus::RoleMismatch,
                "dev source cannot target Live",
            ),
            None,
        );
    }
    if !requested.expected_role.is_empty() && theme.role != requested.expected_role {
        return (
            unresolved(
                ResolutionStatus::RoleMismatch,
                "target role does not match the expected role",
            ),
            None,
        );
    }
    if !requested.expected_connected_branch.is_empty()
        && theme.connected_branch != requested.expected_connected_branch
    {
        return (
            unresolved(
                ResolutionStatus::BindingMismatch,
                "target connected branch does not match the expected branch",
            ),
            None,
        );
    }
    let target = target_from_theme(requested, theme, theme.connected_branch.clone(), true);
    (
        Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: true,
            summary: "target resolved".to_owned(),
            error: None,
        },
        Some(target),
    )
}

fn unique_match(matches: Vec<&Theme>) -> Option<&Theme> {
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

fn count_resolution(
    requested: &RequestedTarget,
    themes: &[Theme],
    allow_role: bool,
) -> (Resolution, Option<Target>) {
    if matching_themes(requested, themes, allow_role).is_empty() {
        (
            unresolved(
                ResolutionStatus::TargetMissing,
                "target theme was not found",
            ),
            None,
        )
    } else {
        (
            unresolved(
                ResolutionStatus::Ambiguous,
                "target theme matched multiple themes",
            ),
            None,
        )
    }
}

fn matching_themes<'a>(
    requested: &RequestedTarget,
    themes: &'a [Theme],
    allow_role: bool,
) -> Vec<&'a Theme> {
    themes
        .iter()
        .filter(|theme| {
            if !requested.target_theme_id.is_empty() {
                theme.id == requested.target_theme_id
            } else if !requested.target_theme_name.is_empty() {
                theme.name == requested.target_theme_name
            } else if !requested.expected_name.is_empty() {
                theme.name == requested.expected_name
            } else {
                allow_role
                    && !requested.expected_role.is_empty()
                    && theme.role == requested.expected_role
            }
        })
        .collect()
}

fn target_from_theme(
    requested: &RequestedTarget,
    theme: &Theme,
    connected_branch: String,
    binding_matched: bool,
) -> Target {
    Target {
        store: requested.store.clone(),
        store_label: requested.store_label.clone(),
        shopify_store: requested.shopify_store.clone(),
        theme_id: theme.id.clone(),
        theme_name: theme.name.clone(),
        expected_name: requested.expected_name.clone(),
        role: theme.role.clone(),
        connected_branch,
        binding_matched,
        preview_url: if theme.preview_url.is_empty() {
            format!(
                "https://{}?preview_theme_id={}",
                requested.shopify_store, theme.id
            )
        } else {
            theme.preview_url.clone()
        },
        editor_url: if theme.editor_url.is_empty() {
            format!(
                "https://{}/admin/themes/{}/editor",
                requested.shopify_store, theme.id
            )
        } else {
            theme.editor_url.clone()
        },
    }
}

fn unresolved(status: ResolutionStatus, summary: &str) -> Resolution {
    Resolution {
        status,
        binding_matched: false,
        summary: summary.to_owned(),
        error: None,
    }
}

fn expected_name(source_class: &str, label: &str, purpose: &str) -> String {
    match source_class {
        "dev" => format!("Shopify Theme Composer Development - {label}"),
        "main" => String::new(),
        "config" => expected_scoped_name("Shopify Theme Composer Operations", label, purpose),
        "release" => expected_scoped_name("Shopify Theme Composer Release", label, purpose),
        _ => String::new(),
    }
}

fn expected_scoped_name(prefix: &str, label: &str, purpose: &str) -> String {
    let purpose = title_words(purpose);
    if purpose.is_empty() {
        format!("{prefix} - {label}")
    } else {
        format!("{prefix} - {purpose} - {label}")
    }
}

fn title_words(value: &str) -> String {
    trim_space(value)
        .split(|character| character == '-' || character == '_' || is_space(character))
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut lowered = part.chars().map(simple_lower);
            let Some(first) = lowered.next() else {
                return String::new();
            };
            std::iter::once(simple_upper(first))
                .chain(lowered)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_live_role(role: &str) -> bool {
    let normalized = trim_space(role)
        .chars()
        .map(simple_lower)
        .collect::<String>();
    matches!(normalized.as_str(), "main" | "live")
}
