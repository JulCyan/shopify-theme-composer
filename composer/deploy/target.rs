//! Pure deploy target request and resolution contracts.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read as _;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

use super::runtime::replace_lone_surrogate_escapes;
use super::unicode15::{equal_fold_ascii_key, is_space, simple_lower, simple_upper, trim_space};

const SHOPIFY_EXECUTABLE: &str = "shopify";
const AGENT_INFO_KEY: &str = "SHOPIFY_CLI_AGENT_INFO";
const AGENT_IDS_KEY: &str = "SHOPIFY_CLI_AGENT_IDS";
const DEPLOY_AGENT_IDS: &str = "s:shopify-theme-composer|r:deploy-execution";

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

/// Caller-owned cancellation boundary for short deploy Shopify commands.
///
/// The adapter adds no deadline of its own. A cancelled context remains
/// cancelled and can be shared with later calls that must stop before spawn.
#[derive(Clone)]
pub struct TargetProcessContext {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl TargetProcessContext {
    pub fn background() -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn cancel(&self) {
        let (state, wake) = &*self.inner;
        *state.lock().expect("target context mutex poisoned") = true;
        wake.notify_all();
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        *self.inner.0.lock().expect("target context mutex poisoned")
    }

    pub(crate) fn wait_for_cancellation_timeout(&self, timeout: Duration) -> bool {
        let (state, wake) = &*self.inner;
        let cancelled = state.lock().expect("target context mutex poisoned");
        if *cancelled {
            return true;
        }
        let (cancelled, _) = wake
            .wait_timeout_while(cancelled, timeout, |cancelled| !*cancelled)
            .expect("target context mutex poisoned while waiting");
        *cancelled
    }

    pub(crate) fn wait_for_cancellation(&self, completed: &std::sync::atomic::AtomicBool) -> bool {
        use std::sync::atomic::Ordering;

        let (state, wake) = &*self.inner;
        let mut cancelled = state.lock().expect("target context mutex poisoned");
        while !*cancelled && !completed.load(Ordering::SeqCst) {
            cancelled = wake
                .wait(cancelled)
                .expect("target context mutex poisoned while waiting");
        }
        *cancelled && !completed.load(Ordering::SeqCst)
    }

    pub(crate) fn wake_waiters(&self) {
        self.inner.1.notify_all();
    }
}

impl Default for TargetProcessContext {
    fn default() -> Self {
        Self::background()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeListProcessError {
    Start,
    Exit(Option<i32>),
    Cancelled,
    Wait,
    Capture,
}

impl ThemeListProcessError {
    fn safe_message(self) -> String {
        match self {
            Self::Start => "shopify-cli-start-failed: unable to start Shopify CLI; verify Shopify CLI is installed and executable, then retry".to_owned(),
            Self::Exit(Some(code)) if code > 0 => format!(
                "shopify-cli-exit: Shopify CLI exited with status {code}; inspect Shopify CLI locally and retry"
            ),
            Self::Exit(_) => "shopify-cli-exit: Shopify CLI terminated without a positive exit status; inspect Shopify CLI locally and retry".to_owned(),
            Self::Cancelled => "shopify-cli-cancelled: Shopify CLI theme list was cancelled; retry when the caller is ready".to_owned(),
            Self::Wait => "shopify-cli-wait-failed: unable to reap the Shopify CLI child; verify the local process environment and retry".to_owned(),
            Self::Capture => "shopify-cli-capture-failed: unable to capture Shopify CLI output; verify the local process environment and retry".to_owned(),
        }
    }
}

pub trait ThemeListRunner {
    fn run_theme_list(
        &mut self,
        context: &TargetProcessContext,
        shopify_store: &str,
    ) -> Result<Vec<u8>, ThemeListProcessError>;
}

#[derive(Default)]
pub struct SystemThemeListRunner;

impl ThemeListRunner for SystemThemeListRunner {
    fn run_theme_list(
        &mut self,
        context: &TargetProcessContext,
        shopify_store: &str,
    ) -> Result<Vec<u8>, ThemeListProcessError> {
        run_system_theme_list(context, shopify_store)
    }
}

pub fn resolve_shopify_target(
    requested: &RequestedTarget,
    context: &TargetProcessContext,
) -> (Resolution, Option<Target>) {
    resolve_shopify_target_with_runner(requested, context, &mut SystemThemeListRunner)
}

pub fn resolve_shopify_target_with_runner<Runner: ThemeListRunner>(
    requested: &RequestedTarget,
    context: &TargetProcessContext,
    runner: &mut Runner,
) -> (Resolution, Option<Target>) {
    if trim_space(&requested.shopify_store).is_empty() {
        return (
            unresolved(ResolutionStatus::Error, "shopify store is required"),
            None,
        );
    }
    match runner.run_theme_list(context, &requested.shopify_store) {
        Ok(output) => resolve_theme_list_output(requested, &output),
        Err(error) => (
            Resolution {
                status: ResolutionStatus::CliUnavailable,
                binding_matched: false,
                summary: "shopify theme list failed".to_owned(),
                error: Some(error.safe_message()),
            },
            None,
        ),
    }
}

pub fn revalidate_shopify_target(
    requested: &RequestedTarget,
    frozen: &Target,
    context: &TargetProcessContext,
) -> Result<(), TargetError> {
    revalidate_shopify_target_with_runner(requested, frozen, context, &mut SystemThemeListRunner)
}

pub fn revalidate_shopify_target_with_runner<Runner: ThemeListRunner>(
    requested: &RequestedTarget,
    frozen: &Target,
    context: &TargetProcessContext,
    runner: &mut Runner,
) -> Result<(), TargetError> {
    let (resolution, current) = resolve_shopify_target_with_runner(requested, context, runner);
    if resolution.status != ResolutionStatus::Resolved {
        return Err(TargetError::new(format!(
            "Shopify target revalidation failed: {}; verify the target and retry",
            resolution.summary
        )));
    }
    let Some(current) = current else {
        return Err(TargetError::new(
            "Shopify target revalidation failed: resolved target is missing; verify the target and retry",
        ));
    };
    if current.theme_id != frozen.theme_id
        || current.role != frozen.role
        || current.connected_branch != frozen.connected_branch
    {
        return Err(TargetError::new(
            "Shopify target changed after planning; inspect the current target and retry",
        ));
    }
    Ok(())
}

pub fn resolve_theme_list_output(
    requested: &RequestedTarget,
    output: &[u8],
) -> (Resolution, Option<Target>) {
    match parse_theme_list_output(output) {
        Ok(themes) => resolve_listed_theme(requested, &themes),
        Err(_) => (
            Resolution {
                status: ResolutionStatus::Error,
                binding_matched: false,
                summary: "parse shopify theme list failed".to_owned(),
                error: Some(
                    "target-list-decode-invalid: Shopify CLI did not return a valid theme array; verify Shopify CLI JSON output and retry"
                        .to_owned(),
                ),
            },
            None,
        ),
    }
}

pub fn parse_theme_list_output(output: &[u8]) -> Result<Vec<Theme>, TargetError> {
    let start = output
        .iter()
        .position(|byte| *byte == b'[')
        .ok_or_else(|| TargetError::new("theme list array is missing"))?;
    let end = output
        .iter()
        .rposition(|byte| *byte == b']')
        .filter(|end| *end >= start)
        .ok_or_else(|| TargetError::new("theme list array is missing"))?;
    let decoded = go_lossy_utf8(&output[start..=end]);
    let decoded = replace_lone_surrogate_escapes(&decoded);
    let mut deserializer = serde_json::Deserializer::from_str(&decoded);
    let rows = Vec::<Option<ThemeWire>>::deserialize(&mut deserializer)
        .map_err(|_| TargetError::new("decode theme list array"))?;
    deserializer
        .end()
        .map_err(|_| TargetError::new("decode theme list array trailing content"))?;
    rows.into_iter()
        .map(|row| row.unwrap_or_default().into_theme())
        .collect()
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

pub fn is_live_role(role: &str) -> bool {
    let normalized = trim_space(role)
        .chars()
        .map(simple_lower)
        .collect::<String>();
    matches!(normalized.as_str(), "main" | "live")
}

#[derive(Default)]
struct ThemeWire {
    id: Option<Box<RawValue>>,
    name: String,
    role: String,
    processing: bool,
}

impl ThemeWire {
    fn into_theme(self) -> Result<Theme, TargetError> {
        Ok(Theme {
            id: normalize_theme_id(self.id.as_deref())?,
            name: self.name,
            role: self.role,
            connected_branch: String::new(),
            processing: self.processing,
            preview_url: String::new(),
            editor_url: String::new(),
        })
    }
}

impl<'de> Deserialize<'de> for ThemeWire {
    fn deserialize<DeserializerType>(
        deserializer: DeserializerType,
    ) -> Result<Self, DeserializerType::Error>
    where
        DeserializerType: Deserializer<'de>,
    {
        struct ThemeWireVisitor;

        impl<'de> Visitor<'de> for ThemeWireVisitor {
            type Value = ThemeWire;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a Shopify theme object")
            }

            fn visit_map<Access>(self, mut access: Access) -> Result<Self::Value, Access::Error>
            where
                Access: MapAccess<'de>,
            {
                let mut output = ThemeWire::default();
                while let Some(key) = access.next_key::<String>()? {
                    if known_theme_key(&key, "id") {
                        output.id = access.next_value()?;
                    } else if known_theme_key(&key, "name") {
                        if let Some(value) = access.next_value::<Option<String>>()? {
                            output.name = value;
                        }
                    } else if known_theme_key(&key, "role") {
                        if let Some(value) = access.next_value::<Option<String>>()? {
                            output.role = value;
                        }
                    } else if known_theme_key(&key, "processing") {
                        if let Some(value) = access.next_value::<Option<bool>>()? {
                            output.processing = value;
                        }
                    } else {
                        access.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(output)
            }
        }

        deserializer.deserialize_map(ThemeWireVisitor)
    }
}

fn known_theme_key(actual: &str, expected: &str) -> bool {
    actual == expected || equal_fold_ascii_key(actual, expected)
}

fn normalize_theme_id(value: Option<&RawValue>) -> Result<String, TargetError> {
    let Some(value) = value else {
        return Ok("<nil>".to_owned());
    };
    let raw = raw_json_text(value);
    let normalized = if raw.starts_with('"') {
        trim_space(&decode_raw_string(raw)?).to_owned()
    } else if raw.starts_with('-') || raw.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        format_go_fixed_zero(parse_raw_binary64(raw)?)
    } else {
        let mut output = String::new();
        write_go_generic(value, &mut output)?;
        trim_space(&output).to_owned()
    };
    Ok(normalized)
}

fn write_go_generic(value: &RawValue, output: &mut String) -> Result<(), TargetError> {
    let raw = raw_json_text(value);
    match raw.as_bytes().first().copied() {
        Some(b'n') if raw == "null" => output.push_str("<nil>"),
        Some(b't') if raw == "true" => output.push_str("true"),
        Some(b'f') if raw == "false" => output.push_str("false"),
        Some(b'"') => output.push_str(&decode_raw_string(raw)?),
        Some(b'[') => {
            let values = serde_json::from_str::<Vec<Box<RawValue>>>(raw)
                .map_err(|_| TargetError::new("decode theme id array"))?;
            output.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(' ');
                }
                write_go_generic(value, output)?;
            }
            output.push(']');
        }
        Some(b'{') => {
            let values = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(raw)
                .map_err(|_| TargetError::new("decode theme id object"))?;
            output.push_str("map[");
            for (index, (key, value)) in values.iter().enumerate() {
                if index != 0 {
                    output.push(' ');
                }
                output.push_str(key);
                output.push(':');
                write_go_generic(value, output)?;
            }
            output.push(']');
        }
        Some(b'-' | b'0'..=b'9') => {
            output.push_str(&format_go_default_float(parse_raw_binary64(raw)?)?);
        }
        _ => return Err(TargetError::new("decode theme id generic value")),
    }
    Ok(())
}

fn raw_json_text(value: &RawValue) -> &str {
    value
        .get()
        .trim_matches(|character| matches!(character, ' ' | '\t' | '\r' | '\n'))
}

fn decode_raw_string(raw: &str) -> Result<String, TargetError> {
    serde_json::from_str(raw).map_err(|_| TargetError::new("decode theme id string"))
}

fn parse_raw_binary64(raw: &str) -> Result<f64, TargetError> {
    raw.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| TargetError::new("theme id number is outside binary64"))
}

fn format_go_fixed_zero(value: f64) -> String {
    if value == 0.0 && value.is_sign_negative() {
        "-0".to_owned()
    } else {
        format!("{value:.0}")
    }
}

fn format_go_default_float(value: f64) -> Result<String, TargetError> {
    if !value.is_finite() {
        return Err(TargetError::new("theme id number is outside binary64"));
    }
    if value == 0.0 {
        return Ok(value.to_string());
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .ok_or_else(|| TargetError::new("format theme id binary64 exponent"))?;
    let exponent = exponent
        .parse::<i32>()
        .map_err(|_| TargetError::new("format theme id binary64 exponent"))?;
    if !(-4..6).contains(&exponent) {
        return Ok(format!("{mantissa}e{exponent:+03}"));
    }
    let formatted = value.to_string();
    if !formatted.contains(['e', 'E']) {
        return Ok(formatted);
    }
    expand_float_exponent(&formatted)
}

fn expand_float_exponent(value: &str) -> Result<String, TargetError> {
    let (mantissa, exponent) = value
        .split_once(['e', 'E'])
        .ok_or_else(|| TargetError::new("format theme id binary64 exponent"))?;
    let exponent = exponent
        .parse::<i32>()
        .map_err(|_| TargetError::new("format theme id binary64 exponent"))?;
    let negative = mantissa.starts_with('-');
    let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let decimal = unsigned.find('.').unwrap_or(unsigned.len());
    let digits = unsigned.replace('.', "");
    let decimal_position = i64::try_from(decimal)
        .map_err(|_| TargetError::new("format theme id binary64 decimal position"))?
        + i64::from(exponent);
    let mut output = String::new();
    if negative {
        output.push('-');
    }
    if decimal_position <= 0 {
        output.push_str("0.");
        for _ in 0..-decimal_position {
            output.push('0');
        }
        output.push_str(&digits);
    } else {
        let decimal_position = usize::try_from(decimal_position)
            .map_err(|_| TargetError::new("format theme id binary64 decimal position"))?;
        if decimal_position >= digits.len() {
            output.push_str(&digits);
            for _ in digits.len()..decimal_position {
                output.push('0');
            }
        } else {
            output.push_str(&digits[..decimal_position]);
            output.push('.');
            output.push_str(&digits[decimal_position..]);
        }
    }
    Ok(output)
}

fn go_lossy_utf8(bytes: &[u8]) -> String {
    let mut remaining = bytes;
    let mut output = String::new();
    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(valid) => {
                output.push_str(valid);
                break;
            }
            Err(error) => {
                let valid = &remaining[..error.valid_up_to()];
                output.push_str(std::str::from_utf8(valid).expect("verified UTF-8 prefix"));
                output.push('\u{fffd}');
                remaining = &remaining[error.valid_up_to() + 1..];
            }
        }
    }
    output
}

fn theme_list_command(shopify_store: &str) -> Command {
    let mut command = deploy_shopify_command();
    command
        .args(["theme", "list", "--store"])
        .arg(shopify_store)
        .arg("--json");
    command
}

pub(crate) fn deploy_shopify_command() -> Command {
    let mut command = Command::new(SHOPIFY_EXECUTABLE);
    command
        .env(AGENT_INFO_KEY, deploy_agent_info())
        .env(AGENT_IDS_KEY, DEPLOY_AGENT_IDS)
        .stdin(Stdio::null());
    command
}

fn deploy_agent_info() -> String {
    format!(
        "n:shopify-theme-composer|v:{}|p:none|m:none",
        env!("CARGO_PKG_VERSION")
    )
}

#[cfg(unix)]
fn run_system_theme_list(
    context: &TargetProcessContext,
    shopify_store: &str,
) -> Result<Vec<u8>, ThemeListProcessError> {
    run_system_shopify_combined(context, theme_list_command(shopify_store))
}

#[cfg(unix)]
pub(crate) fn run_system_shopify_combined(
    context: &TargetProcessContext,
    mut command: Command,
) -> Result<Vec<u8>, ThemeListProcessError> {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    use rustix::process::{Pid, Signal, kill_process};

    if context.is_cancelled() {
        return Err(ThemeListProcessError::Cancelled);
    }

    let (mut reader, stdout_writer) =
        UnixStream::pair().map_err(|_| ThemeListProcessError::Capture)?;
    let stderr_writer = stdout_writer
        .try_clone()
        .map_err(|_| ThemeListProcessError::Capture)?;
    command
        .stdout(Stdio::from(OwnedFd::from(stdout_writer)))
        .stderr(Stdio::from(OwnedFd::from(stderr_writer)));
    let mut child = command.spawn().map_err(|_| ThemeListProcessError::Start)?;
    drop(command);
    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ThemeListProcessError::Start);
    };

    let reader = std::thread::spawn(move || {
        let mut captured = Vec::new();
        reader.read_to_end(&mut captured).map(|_| captured)
    });

    enum Event {
        Completed(Result<ExitStatus, ()>),
        Cancelled,
    }

    let (events, selected) = mpsc::channel();
    let wait_events = events.clone();
    let waiter = std::thread::spawn(move || {
        let result = child.wait().map_err(|_| ());
        let _ = wait_events.send(Event::Completed(result));
    });
    let completed = Arc::new(AtomicBool::new(false));
    let cancel_completed = Arc::clone(&completed);
    let cancel_context = context.clone();
    let cancellation = std::thread::spawn(move || {
        if cancel_context.wait_for_cancellation(&cancel_completed) {
            let _ = events.send(Event::Cancelled);
        }
    });

    let first = selected.recv().map_err(|_| ThemeListProcessError::Wait)?;
    let (status, cancelled) = match first {
        Event::Completed(status) => (status, false),
        Event::Cancelled => {
            let _ = kill_process(pid, Signal::KILL);
            let status = loop {
                if let Event::Completed(status) =
                    selected.recv().map_err(|_| ThemeListProcessError::Wait)?
                {
                    break status;
                }
            };
            (status, true)
        }
    };
    completed.store(true, Ordering::SeqCst);
    context.wake_waiters();
    waiter.join().map_err(|_| ThemeListProcessError::Wait)?;
    cancellation
        .join()
        .map_err(|_| ThemeListProcessError::Wait)?;
    let captured = reader
        .join()
        .map_err(|_| ThemeListProcessError::Capture)?
        .map_err(|_| ThemeListProcessError::Capture)?;
    let status = status.map_err(|()| ThemeListProcessError::Wait)?;
    if cancelled {
        return Err(ThemeListProcessError::Cancelled);
    }
    if status.success() {
        Ok(captured)
    } else {
        Err(ThemeListProcessError::Exit(
            status.code().filter(|code| *code > 0),
        ))
    }
}

#[cfg(test)]
mod target_list_tests {
    use super::format_go_default_float;

    #[test]
    fn generic_binary64_format_uses_the_frozen_go_default_thresholds() {
        let cases = [
            (0x8000_0000_0000_0000, "-0"),
            (0x3ee4_f8b5_88e3_68f1, "1e-05"),
            (0x3f1a_36e2_eb1c_432d, "0.0001"),
            (0x3eb0_c6f7_a0b5_ed8d, "1e-06"),
            (0x40f8_6a00_0000_0000, "100000"),
            (0x412e_8480_0000_0000, "1e+06"),
            (0x4132_4f80_0000_0000, "1.2e+06"),
            (0x4415_af1d_78b5_8c40, "1e+20"),
            (0x0000_0000_0000_0001, "5e-324"),
            (0x7fef_ffff_ffff_ffff, "1.7976931348623157e+308"),
        ];
        for (bits, expected) in cases {
            assert_eq!(
                format_go_default_float(f64::from_bits(bits)).expect("finite binary64"),
                expected,
                "bits={bits:016x}"
            );
        }
    }
}

#[cfg(not(unix))]
fn run_system_theme_list(
    context: &TargetProcessContext,
    shopify_store: &str,
) -> Result<Vec<u8>, ThemeListProcessError> {
    run_system_shopify_combined(context, theme_list_command(shopify_store))
}

#[cfg(not(unix))]
pub(crate) fn run_system_shopify_combined(
    context: &TargetProcessContext,
    mut command: Command,
) -> Result<Vec<u8>, ThemeListProcessError> {
    if context.is_cancelled() {
        return Err(ThemeListProcessError::Cancelled);
    }
    let output = command.output().map_err(|_| ThemeListProcessError::Start)?;
    let mut captured = output.stdout;
    captured.extend_from_slice(&output.stderr);
    if output.status.success() {
        Ok(captured)
    } else {
        Err(ThemeListProcessError::Exit(
            output.status.code().filter(|code| *code > 0),
        ))
    }
}
