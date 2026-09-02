//! Go-compatible deploy-family option parsing and pre-registry normalization.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};

use super::unicode15::trim_space;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeployOptionError {
    context: String,
}

impl DeployOptionError {
    pub(crate) fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }
}

impl fmt::Display for DeployOptionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for DeployOptionError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceClass {
    Dev,
    Main,
    Config,
    Release,
}

impl SourceClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Main => "main",
            Self::Config => "config",
            Self::Release => "release",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FeatureSlugSource {
    DefaultFeatureSlug,
    SourceBranch,
    ExplicitFeatureSlug,
}

impl FeatureSlugSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DefaultFeatureSlug => "default-feature-slug",
            Self::SourceBranch => "source-branch",
            Self::ExplicitFeatureSlug => "explicit-feature-slug",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedDeployArguments {
    pub root: PathBuf,
    pub store: String,
    pub source_class: String,
    pub feature_slug: String,
    pub deploy_branch: String,
    pub dist: PathBuf,
    pub connected_root: PathBuf,
    pub theme_check_mode: String,
    pub theme_check_config: String,
    pub target_theme_id: String,
    pub target_theme_name: String,
    pub target_connected_branch: String,
    pub ops_purpose: String,
    pub confirm_live: String,
    pub run_id: String,
    pub dry_run: bool,
    pub yes: bool,
    pub json: bool,
    theme_check_mode_visited: bool,
}

impl Default for ParsedDeployArguments {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            store: String::new(),
            source_class: String::new(),
            feature_slug: String::new(),
            deploy_branch: String::new(),
            dist: PathBuf::new(),
            connected_root: PathBuf::new(),
            theme_check_mode: String::new(),
            theme_check_config: String::new(),
            target_theme_id: String::new(),
            target_theme_name: String::new(),
            target_connected_branch: String::new(),
            ops_purpose: String::new(),
            confirm_live: String::new(),
            run_id: String::new(),
            dry_run: false,
            yes: false,
            json: false,
            theme_check_mode_visited: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreRegistryDeployOptions {
    pub root: PathBuf,
    pub store: String,
    pub source_class: SourceClass,
    pub feature_slug: String,
    pub deploy_branch: String,
    pub dist: PathBuf,
    pub connected_root: PathBuf,
    pub theme_check_mode: String,
    pub theme_check_config: PathBuf,
    pub target_theme_id: String,
    pub target_theme_name: String,
    pub target_connected_branch: String,
    pub ops_purpose: String,
    pub confirm_live: String,
    pub run_id: String,
    pub dry_run: bool,
    pub yes: bool,
    pub json: bool,
    pub effective_dry_run: bool,
    pub theme_check_mode_explicit: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceScope {
    pub source_class: SourceClass,
    pub feature_slug: String,
    pub feature_slug_source: FeatureSlugSource,
    pub expected_source_branch: String,
    pub deploy_branch: String,
}

pub(crate) enum ParsedFlagToken {
    Stop,
    Flag {
        name: String,
        inline_value: Option<OsString>,
    },
}

pub fn parse_deploy_arguments(
    arguments: Vec<OsString>,
) -> Result<ParsedDeployArguments, DeployOptionError> {
    let arguments = arguments
        .into_iter()
        .filter(|argument| argument != OsStr::new("--"))
        .collect::<Vec<_>>();
    let mode_occurrences = arguments
        .iter()
        .filter(|argument| is_exact_flag(argument, "theme-check-mode"))
        .count();
    if mode_occurrences > 1 {
        return Err(DeployOptionError::new(
            "--theme-check-mode must be provided at most once",
        ));
    }

    let mut parsed = ParsedDeployArguments::default();
    let mut index = 0usize;
    while index < arguments.len() {
        let token = parse_flag_token(&arguments[index])?;
        let ParsedFlagToken::Flag { name, inline_value } = token else {
            break;
        };
        index += 1;
        match name.as_str() {
            "root" => {
                parsed.root =
                    PathBuf::from(scalar_value(&arguments, &mut index, inline_value, "root")?)
            }
            "store" => {
                parsed.store = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "store")?,
                    "store",
                )?
            }
            "source-class" => {
                parsed.source_class = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "source-class")?,
                    "source-class",
                )?
            }
            "feature-slug" => {
                parsed.feature_slug = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "feature-slug")?,
                    "feature-slug",
                )?
            }
            "deploy-branch" => {
                parsed.deploy_branch = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "deploy-branch")?,
                    "deploy-branch",
                )?
            }
            "dist" => {
                parsed.dist =
                    PathBuf::from(scalar_value(&arguments, &mut index, inline_value, "dist")?)
            }
            "connected-root" => {
                parsed.connected_root = PathBuf::from(scalar_value(
                    &arguments,
                    &mut index,
                    inline_value,
                    "connected-root",
                )?)
            }
            "theme-check-mode" => {
                parsed.theme_check_mode = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "theme-check-mode")?,
                    "theme-check-mode",
                )?;
                parsed.theme_check_mode_visited = true;
            }
            "theme-check-config" => {
                parsed.theme_check_config = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "theme-check-config")?,
                    "theme-check-config",
                )?
            }
            "target-theme-id" => {
                parsed.target_theme_id = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "target-theme-id")?,
                    "target-theme-id",
                )?
            }
            "target-theme-name" => {
                parsed.target_theme_name = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "target-theme-name")?,
                    "target-theme-name",
                )?
            }
            "target-connected-branch" => {
                parsed.target_connected_branch = string_value(
                    scalar_value(
                        &arguments,
                        &mut index,
                        inline_value,
                        "target-connected-branch",
                    )?,
                    "target-connected-branch",
                )?
            }
            "ops-purpose" => {
                parsed.ops_purpose = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "ops-purpose")?,
                    "ops-purpose",
                )?
            }
            "confirm-live" => {
                parsed.confirm_live = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "confirm-live")?,
                    "confirm-live",
                )?
            }
            "run-id" => {
                parsed.run_id = string_value(
                    scalar_value(&arguments, &mut index, inline_value, "run-id")?,
                    "run-id",
                )?
            }
            "dry-run" => parsed.dry_run = bool_value(inline_value, "dry-run")?,
            "yes" => parsed.yes = bool_value(inline_value, "yes")?,
            "json" => parsed.json = bool_value(inline_value, "json")?,
            _ => {
                return Err(DeployOptionError::new(format!(
                    "flag provided but not defined: -{name}"
                )));
            }
        }
    }
    Ok(parsed)
}

pub fn validate_pre_registry(
    parsed: ParsedDeployArguments,
) -> Result<PreRegistryDeployOptions, DeployOptionError> {
    if parsed.store.is_empty() {
        return Err(DeployOptionError::new("--store is required"));
    }
    let source_class = match trim_space(&parsed.source_class) {
        "dev" => SourceClass::Dev,
        "main" => SourceClass::Main,
        "config" => SourceClass::Config,
        "release" => SourceClass::Release,
        _ => {
            return Err(DeployOptionError::new(
                "source class must be dev, main, config, or release",
            ));
        }
    };
    let trimmed_mode = trim_space(&parsed.theme_check_mode);
    if parsed.theme_check_mode_visited && trimmed_mode.is_empty() {
        return Err(DeployOptionError::new(
            "--theme-check-mode cannot be empty when explicitly provided",
        ));
    }
    let theme_check_mode = if trimmed_mode.is_empty() {
        "none".to_owned()
    } else {
        trimmed_mode.to_owned()
    };
    let effective_dry_run = parsed.dry_run || !parsed.yes;
    Ok(PreRegistryDeployOptions {
        root: parsed.root,
        store: parsed.store,
        source_class,
        feature_slug: trim_space(&parsed.feature_slug).to_owned(),
        deploy_branch: trim_space(&parsed.deploy_branch).to_owned(),
        dist: parsed.dist,
        connected_root: parsed.connected_root,
        theme_check_mode,
        theme_check_config: PathBuf::from(trim_space(&parsed.theme_check_config)),
        target_theme_id: trim_space(&parsed.target_theme_id).to_owned(),
        target_theme_name: trim_space(&parsed.target_theme_name).to_owned(),
        target_connected_branch: trim_space(&parsed.target_connected_branch).to_owned(),
        ops_purpose: parsed.ops_purpose,
        confirm_live: trim_space(&parsed.confirm_live).to_owned(),
        run_id: trim_space(&parsed.run_id).to_owned(),
        dry_run: parsed.dry_run,
        yes: parsed.yes,
        json: parsed.json,
        effective_dry_run,
        theme_check_mode_explicit: parsed.theme_check_mode_visited,
    })
}

pub fn resolve_source_scope(
    options: &PreRegistryDeployOptions,
    selected_store_id: &str,
    current_branch: Option<&str>,
) -> Result<SourceScope, DeployOptionError> {
    let (feature_slug, feature_slug_source, expected_source_branch) = match options.source_class {
        SourceClass::Dev | SourceClass::Main => {
            if !options.feature_slug.is_empty() && options.feature_slug != "default" {
                return Err(DeployOptionError::new(format!(
                    "{} source requires feature slug default",
                    options.source_class.as_str()
                )));
            }
            (
                "default".to_owned(),
                FeatureSlugSource::DefaultFeatureSlug,
                options.source_class.as_str().to_owned(),
            )
        }
        SourceClass::Config | SourceClass::Release if options.feature_slug.is_empty() => {
            let branch = current_branch.ok_or_else(|| {
                DeployOptionError::new(format!(
                    "{} deploy requires a current source branch or explicit --feature-slug",
                    options.source_class.as_str()
                ))
            })?;
            let slug = derive_scoped_feature_slug(options.source_class, branch)?;
            (
                slug.clone(),
                FeatureSlugSource::SourceBranch,
                format!("{}/{}", options.source_class.as_str(), slug),
            )
        }
        SourceClass::Config | SourceClass::Release => (
            options.feature_slug.clone(),
            FeatureSlugSource::ExplicitFeatureSlug,
            format!("{}/{}", options.source_class.as_str(), options.feature_slug),
        ),
    };
    let store_code = selected_store_id
        .rsplit('-')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if store_code.is_empty() {
        return Err(DeployOptionError::new(
            "selected store does not have a deploy store code",
        ));
    }
    let deploy_branch = if options.deploy_branch.is_empty() {
        format!(
            "deploy/{}/{store_code}/{feature_slug}",
            options.source_class.as_str()
        )
    } else {
        options.deploy_branch.clone()
    };
    validate_deploy_branch(&deploy_branch, &store_code)?;
    Ok(SourceScope {
        source_class: options.source_class,
        feature_slug,
        feature_slug_source,
        expected_source_branch,
        deploy_branch,
    })
}

pub fn derive_scoped_feature_slug_with_git(
    root: &std::path::Path,
    source_class: SourceClass,
    git: impl AsRef<OsStr>,
) -> Result<String, DeployOptionError> {
    if matches!(source_class, SourceClass::Dev | SourceClass::Main) {
        return Err(DeployOptionError::new(
            "only config or release sources derive a scoped feature slug",
        ));
    }
    let result = Command::new(git.as_ref())
        .arg("-C")
        .arg(root)
        .args(["branch", "--show-current"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| preliminary_branch_error(source_class))?;
    if !result.status.success() {
        return Err(preliminary_branch_error(source_class));
    }
    let branch = String::from_utf8_lossy(&result.stdout);
    derive_scoped_feature_slug(source_class, &branch)
}

fn derive_scoped_feature_slug(
    source_class: SourceClass,
    branch: &str,
) -> Result<String, DeployOptionError> {
    let branch = trim_space(branch);
    let prefix = format!("{}/", source_class.as_str());
    let Some(suffix) = branch.strip_prefix(&prefix) else {
        return Err(DeployOptionError::new(format!(
            "{} deploy requires current branch {}<slug> or explicit --feature-slug",
            source_class.as_str(),
            prefix
        )));
    };
    let slug = suffix.trim_matches('/');
    if !is_safe_derived_slug(slug) {
        return Err(DeployOptionError::new(format!(
            "{} deploy requires a safe {}<slug> branch",
            source_class.as_str(),
            prefix
        )));
    }
    Ok(slug.to_owned())
}

fn preliminary_branch_error(source_class: SourceClass) -> DeployOptionError {
    DeployOptionError::new(format!(
        "{} deploy requires --feature-slug when current Git branch cannot be detected",
        source_class.as_str()
    ))
}

fn is_safe_derived_slug(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.chars().any(|character| {
            matches!(
                character,
                '/' | '\\' | ' ' | ':' | '~' | '^' | '?' | '*' | '[' | ']' | '\0'
            )
        })
}

fn validate_deploy_branch(value: &str, expected_store_code: &str) -> Result<(), DeployOptionError> {
    let parts = value.split('/').collect::<Vec<_>>();
    if parts.len() != 4
        || parts[0] != "deploy"
        || !parts[1..].iter().all(|part| is_strict_branch_segment(part))
        || parts[2] != expected_store_code
    {
        return Err(DeployOptionError::new(
            "deploy branch must match deploy/<namespace>/<store-code>/<branch-slug>",
        ));
    }
    Ok(())
}

fn is_strict_branch_segment(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(crate) fn scalar_value(
    arguments: &[OsString],
    index: &mut usize,
    inline_value: Option<OsString>,
    name: &str,
) -> Result<OsString, DeployOptionError> {
    if let Some(value) = inline_value {
        return Ok(value);
    }
    let value = arguments
        .get(*index)
        .cloned()
        .ok_or_else(|| DeployOptionError::new(format!("flag needs an argument: -{name}")))?;
    *index += 1;
    Ok(value)
}

pub(crate) fn string_value(value: OsString, name: &str) -> Result<String, DeployOptionError> {
    value
        .into_string()
        .map_err(|_| DeployOptionError::new(format!("-{name} value is not valid UTF-8")))
}

pub(crate) fn bool_value(value: Option<OsString>, name: &str) -> Result<bool, DeployOptionError> {
    match value {
        None => Ok(true),
        Some(value) => {
            let value = string_value(value, name)?;
            match value.as_str() {
                "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
                "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
                _ => Err(DeployOptionError::new(format!(
                    "invalid value {value:?} for flag -{name}"
                ))),
            }
        }
    }
}

#[cfg(unix)]
pub(crate) fn parse_flag_token(argument: &OsStr) -> Result<ParsedFlagToken, DeployOptionError> {
    let bytes = argument.as_bytes();
    if bytes == b"-" || !bytes.starts_with(b"-") {
        return Ok(ParsedFlagToken::Stop);
    }
    let dash_count = if bytes.starts_with(b"--") { 2 } else { 1 };
    let option = &bytes[dash_count..];
    let (name, value) = match option.iter().position(|byte| *byte == b'=') {
        Some(separator) => (
            &option[..separator],
            Some(OsString::from_vec(option[separator + 1..].to_vec())),
        ),
        None => (option, None),
    };
    let name = std::str::from_utf8(name)
        .map_err(|_| DeployOptionError::new("flag name is not valid UTF-8"))?;
    if name.is_empty() {
        return Err(DeployOptionError::new("bad flag syntax"));
    }
    Ok(ParsedFlagToken::Flag {
        name: name.to_owned(),
        inline_value: value,
    })
}

#[cfg(not(unix))]
pub(crate) fn parse_flag_token(argument: &OsStr) -> Result<ParsedFlagToken, DeployOptionError> {
    let argument = argument
        .to_str()
        .ok_or_else(|| DeployOptionError::new("flag is not valid UTF-8"))?;
    if argument == "-" || !argument.starts_with('-') {
        return Ok(ParsedFlagToken::Stop);
    }
    let option = argument
        .strip_prefix("--")
        .or_else(|| argument.strip_prefix('-'))
        .ok_or_else(|| DeployOptionError::new("bad flag syntax"))?;
    let (name, value) = option
        .split_once('=')
        .map_or((option, None), |(name, value)| {
            (name, Some(OsString::from(value)))
        });
    if name.is_empty() {
        return Err(DeployOptionError::new("bad flag syntax"));
    }
    Ok(ParsedFlagToken::Flag {
        name: name.to_owned(),
        inline_value: value,
    })
}

fn is_exact_flag(argument: &OsStr, expected: &str) -> bool {
    parse_flag_token(argument)
        .is_ok_and(|token| matches!(token, ParsedFlagToken::Flag { name, .. } if name == expected))
}
