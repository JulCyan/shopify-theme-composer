//! Reusable typed boundary for the audited local `dev` workflow.

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::path::PathBuf;
use std::str::FromStr;

use clap::{ArgAction, Args, Parser};
use serde::Serialize;

use crate::composition::materialize::{MaterializationError, MaterializationOutcome};
use crate::composition::plan::MaterializedOwner;
use crate::composition::plan::{CompositionPlan, PreflightStatus};
use crate::evidence::EvaluationEvidence;

#[cfg(unix)]
mod hydration_root;
#[cfg(unix)]
mod lifecycle;
#[cfg(unix)]
mod orchestrate;
#[cfg(unix)]
mod prepare;
#[cfg(unix)]
mod supervisor;
#[cfg(unix)]
mod theme_toml;
#[cfg(unix)]
mod watch;
#[cfg(unix)]
mod worktree_port;
#[cfg(unix)]
mod worktree_state;

#[cfg(unix)]
pub(crate) use lifecycle::run as run_dev_lifecycle;
#[cfg(unix)]
pub(crate) use orchestrate::run as orchestrate_dev;
#[cfg(unix)]
pub use prepare::{plan_runtime_hydration, prepare};
#[cfg(unix)]
pub use theme_toml::{ThemeEnvironment, upsert_theme_environment};
#[cfg(unix)]
pub use worktree_state::{
    WORKTREE_STATE_RELATIVE_PATH, WorktreeState, load_or_create_worktree_state,
    parse_worktree_state, render_worktree_state, write_worktree_state,
};

const DEFAULT_PORT: u16 = 9292;
const DEFAULT_LIVE_RELOAD: &str = "hot-reload";

/// A signed nanosecond duration parsed with Go `time.ParseDuration` syntax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GoDuration(i64);

impl GoDuration {
    pub const fn from_nanos(nanoseconds: i64) -> Self {
        Self(nanoseconds)
    }

    pub const fn as_nanos(self) -> i64 {
        self.0
    }
}

impl fmt::Display for GoDuration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}ns", self.0)
    }
}

impl FromStr for GoDuration {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        parse_go_duration(raw).map(Self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevOptions {
    pub root: PathBuf,
    pub store: String,
    pub out: PathBuf,
    pub environment: String,
    pub theme: String,
    pub port: i64,
    pub live_reload: String,
    pub worktree_dev: bool,
    pub watch: bool,
    pub watch_interval: GoDuration,
    pub watch_debounce: GoDuration,
    pub dry_run: bool,
    pub json: bool,
    pub overlay_review_intent: String,
}

impl DevOptions {
    pub fn try_parse_from<I, T>(arguments: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let arguments = arguments
            .into_iter()
            .map(Into::into)
            .collect::<Vec<OsString>>();
        DevOptionParser::try_parse_from(truncate_dev_options_from(arguments, 1))
            .map(|parser| parser.arguments.into())
    }

    pub fn validate_semantics(mut self) -> Result<Self, DevError> {
        if self.store.is_empty() {
            return Err(DevError::new("dev-store-required", "--store is required"));
        }
        if self.json && !self.dry_run {
            return Err(DevError::new(
                "dev-json-requires-dry-run",
                "--json requires --dry-run for dev command",
            ));
        }
        if !self.overlay_review_intent.is_empty() && !self.dry_run {
            return Err(DevError::new(
                "dev-overlay-review-intent-requires-dry-run",
                "--overlay-review-intent requires --dry-run for dev command",
            ));
        }

        let live_reload = self.live_reload.trim();
        self.live_reload = if live_reload.is_empty() {
            DEFAULT_LIVE_RELOAD.to_owned()
        } else if matches!(live_reload, "hot-reload" | "full-page" | "off") {
            live_reload.to_owned()
        } else {
            return Err(DevError::new(
                "dev-live-reload-invalid",
                "--live-reload must be hot-reload, full-page, or off",
            ));
        };
        Ok(self)
    }

    pub fn normal_port(&self) -> Result<u16, DevError> {
        match self.port {
            0 => Ok(DEFAULT_PORT),
            1..=65_535 => u16::try_from(self.port).map_err(|_| {
                DevError::new("dev-port-invalid", "--port must be between 1 and 65535")
            }),
            _ => Err(DevError::new(
                "dev-port-invalid",
                "--port must be between 1 and 65535",
            )),
        }
    }
}

#[derive(Parser)]
#[command(name = "dev", args_override_self = true)]
struct DevOptionParser {
    #[command(flatten)]
    arguments: DevArguments,
}

#[derive(Args, Clone, Debug)]
pub(crate) struct DevArguments {
    /// Project root.
    #[arg(
        long,
        default_value = ".",
        allow_hyphen_values = true,
        overrides_with = "root"
    )]
    root: OsString,
    /// Store id.
    #[arg(long, allow_hyphen_values = true, overrides_with = "store")]
    store: Option<String>,
    /// Local runtime output root.
    #[arg(long, allow_hyphen_values = true, overrides_with = "out")]
    out: Option<OsString>,
    /// Shopify CLI environment.
    #[arg(long, allow_hyphen_values = true, overrides_with = "environment")]
    environment: Option<String>,
    /// Explicit theme id or name.
    #[arg(long, allow_hyphen_values = true, overrides_with = "theme")]
    theme: Option<String>,
    /// Local development port.
    #[arg(
        long,
        default_value = "0",
        allow_hyphen_values = true,
        value_parser = parse_go_int,
        overrides_with = "port"
    )]
    port: i64,
    /// Shopify CLI live reload mode.
    #[arg(
        long,
        default_value = "hot-reload",
        allow_hyphen_values = true,
        overrides_with = "live_reload"
    )]
    live_reload: String,
    /// Allocate a unique Development theme context for this worktree.
    #[arg(
        long,
        action = ArgAction::Set,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        default_value = "false",
        value_parser = parse_go_bool,
        overrides_with = "worktree_dev"
    )]
    worktree_dev: bool,
    /// Watch local inputs after the Shopify child is ready.
    #[arg(
        long,
        action = ArgAction::Set,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        default_value = "true",
        value_parser = parse_go_bool,
        overrides_with = "watch"
    )]
    watch: bool,
    /// Watch polling interval in Go duration syntax.
    #[arg(
        long,
        default_value = "500ms",
        allow_hyphen_values = true,
        overrides_with = "watch_interval"
    )]
    watch_interval: GoDuration,
    /// Watch debounce duration in Go duration syntax.
    #[arg(
        long,
        default_value = "300ms",
        allow_hyphen_values = true,
        overrides_with = "watch_debounce"
    )]
    watch_debounce: GoDuration,
    /// Plan remote actions without executing Shopify CLI.
    #[arg(
        long,
        action = ArgAction::Set,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        default_value = "false",
        value_parser = parse_go_bool,
        overrides_with = "dry_run"
    )]
    dry_run: bool,
    /// Render a dry-run plan as JSON.
    #[arg(
        long,
        action = ArgAction::Set,
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        default_value = "false",
        value_parser = parse_go_bool,
        overrides_with = "json"
    )]
    json: bool,
    /// Local review-only overlay intent.
    #[arg(
        long,
        allow_hyphen_values = true,
        overrides_with = "overlay_review_intent"
    )]
    overlay_review_intent: Option<String>,
}

impl DevArguments {
    pub(crate) fn into_options(self) -> DevOptions {
        self.into()
    }
}

impl From<DevArguments> for DevOptions {
    fn from(arguments: DevArguments) -> Self {
        let DevArguments {
            root,
            store,
            out,
            environment,
            theme,
            port,
            live_reload,
            worktree_dev,
            watch,
            watch_interval,
            watch_debounce,
            dry_run,
            json,
            overlay_review_intent,
        } = arguments;
        Self {
            root: PathBuf::from(root),
            store: store.unwrap_or_default(),
            out: out.map(PathBuf::from).unwrap_or_default(),
            environment: environment.unwrap_or_default(),
            theme: theme.unwrap_or_default(),
            port,
            live_reload,
            worktree_dev,
            watch,
            watch_interval,
            watch_debounce,
            dry_run,
            json,
            overlay_review_intent: overlay_review_intent.unwrap_or_default(),
        }
    }
}

pub(crate) fn truncate_dev_arguments(arguments: Vec<OsString>) -> Vec<OsString> {
    if !arguments.get(1).is_some_and(|argument| argument == "dev") {
        return arguments;
    }
    truncate_dev_options_from(arguments, 2)
}

fn truncate_dev_options_from(mut arguments: Vec<OsString>, mut index: usize) -> Vec<OsString> {
    while index < arguments.len() {
        let argument = arguments[index].to_string_lossy();
        if argument == "--" || argument == "-" || !argument.starts_with('-') {
            arguments.truncate(index);
            break;
        }
        if argument.contains('=') {
            index += 1;
            continue;
        }
        if matches!(
            argument.as_ref(),
            "--root"
                | "--store"
                | "--out"
                | "--environment"
                | "--theme"
                | "--port"
                | "--live-reload"
                | "--watch-interval"
                | "--watch-debounce"
                | "--overlay-review-intent"
        ) {
            index += 2;
        } else {
            index += 1;
        }
    }
    arguments
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlatformSupport {
    Unix,
    Unsupported,
}

impl PlatformSupport {
    pub const fn current() -> Self {
        #[cfg(unix)]
        {
            Self::Unix
        }
        #[cfg(not(unix))]
        {
            Self::Unsupported
        }
    }
}

#[derive(Debug)]
pub struct DevError {
    category: String,
    context: String,
    exit_code: Option<i32>,
    materialization: Option<Box<MaterializationError>>,
}

impl DevError {
    pub fn new(category: impl Into<String>, context: impl Into<String>) -> Self {
        Self {
            category: category.into(),
            context: context.into(),
            exit_code: None,
            materialization: None,
        }
    }

    pub(crate) fn from_materialization(
        category: impl Into<String>,
        context: impl Into<String>,
        error: MaterializationError,
    ) -> Self {
        Self {
            category: category.into(),
            context: context.into(),
            exit_code: None,
            materialization: Some(Box::new(error)),
        }
    }

    pub fn category(&self) -> &str {
        &self.category
    }

    pub fn context(&self) -> &str {
        &self.context
    }

    pub fn materialization_error(&self) -> Option<&MaterializationError> {
        self.materialization.as_deref()
    }

    pub fn exit_code(&self) -> i32 {
        self.exit_code.unwrap_or(1)
    }

    pub(crate) fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = Some(exit_code);
        self
    }

    fn with_context(mut self, context: impl AsRef<str>) -> Self {
        self.context = format!("{}; {}", self.context, context.as_ref());
        self
    }
}

impl fmt::Display for DevError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category, self.context)
    }
}

impl std::error::Error for DevError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.materialization
            .as_deref()
            .map(|error| error as &(dyn std::error::Error + 'static))
    }
}

pub fn run_dev_boundary<T, F>(
    options: DevOptions,
    platform: PlatformSupport,
    handoff: F,
) -> Result<T, DevError>
where
    F: FnOnce(DevOptions) -> Result<T, DevError>,
{
    if platform == PlatformSupport::Unsupported {
        return Err(DevError::new(
            "dev-platform-unsupported",
            "dev runtime orchestration is supported only on Unix",
        ));
    }
    handoff(options.validate_semantics()?)
}

pub fn run_prepare_phase_validation<T, F>(
    options: &DevOptions,
    materialize: F,
) -> Result<T, DevError>
where
    F: FnOnce() -> Result<T, DevError>,
{
    if options.worktree_dev && !options.theme.is_empty() {
        return Err(DevError::new(
            "dev-worktree-theme-conflict",
            "--worktree-dev cannot be combined with --theme",
        ));
    }
    let result = materialize()?;
    if options.worktree_dev && !options.environment.is_empty() {
        return Err(DevError::new(
            "dev-worktree-environment-conflict",
            "--worktree-dev cannot be combined with --environment",
        ));
    }
    Ok(result)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HydrationPlan {
    required: bool,
    command: Vec<String>,
    remote_read: bool,
}

impl HydrationPlan {
    pub fn required(shopify_store: &str, runtime_root: PathBuf, remote_read: bool) -> Self {
        Self {
            required: true,
            command: vec![
                "theme".to_owned(),
                "pull".to_owned(),
                "--store".to_owned(),
                shopify_store.to_owned(),
                "--path".to_owned(),
                runtime_root.display().to_string(),
                "--no-color".to_owned(),
            ],
            remote_read,
        }
    }

    pub const fn not_required() -> Self {
        Self {
            required: false,
            command: Vec::new(),
            remote_read: false,
        }
    }

    pub const fn is_required(&self) -> bool {
        self.required
    }

    pub fn command(&self) -> &[String] {
        &self.command
    }

    pub const fn remote_read(&self) -> bool {
        self.remote_read
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProvenComposition {
    overlay_status: PreflightStatus,
    deliverable: bool,
    materialized_root_sha256: String,
    overlay_evaluation: EvaluationEvidence,
    owners: Vec<MaterializedOwner>,
    warning: Option<DevWarning>,
}

impl ProvenComposition {
    pub fn new(
        overlay_status: PreflightStatus,
        deliverable: bool,
        materialized_root_sha256: impl Into<String>,
        overlay_evaluation: EvaluationEvidence,
    ) -> Self {
        Self {
            overlay_status,
            deliverable,
            materialized_root_sha256: materialized_root_sha256.into(),
            overlay_evaluation,
            owners: Vec::new(),
            warning: None,
        }
    }

    pub fn from_composition(plan: &CompositionPlan) -> Self {
        Self {
            overlay_status: plan.preflight_status(),
            deliverable: plan.expected_evaluation().deliverable,
            materialized_root_sha256: plan.root_sha256().to_owned(),
            overlay_evaluation: plan.expected_evaluation().clone(),
            owners: plan.owners().to_vec(),
            warning: None,
        }
    }

    fn from_materialization(
        plan: &CompositionPlan,
        outcome: &MaterializationOutcome,
        warning: Option<DevWarning>,
    ) -> Self {
        let mut overlay_evaluation = plan.expected_evaluation().clone();
        overlay_evaluation.materialized_root_sha256 = Some(outcome.root_sha256().to_owned());
        Self {
            overlay_status: plan.preflight_status(),
            deliverable: outcome.deliverable(),
            materialized_root_sha256: outcome.root_sha256().to_owned(),
            overlay_evaluation,
            owners: outcome.owners().to_vec(),
            warning,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevWarning {
    category: String,
    context: String,
    guidance: String,
    recovery_paths: Vec<PathBuf>,
    committed_outcome: MaterializationOutcome,
}

impl DevWarning {
    pub(crate) fn published_cleanup(
        outcome: MaterializationOutcome,
        context: String,
        guidance: String,
        recovery_paths: Vec<PathBuf>,
    ) -> Self {
        Self {
            category: "dev-runtime-published-cleanup".to_owned(),
            context,
            guidance,
            recovery_paths,
            committed_outcome: outcome,
        }
    }

    pub fn category(&self) -> &str {
        &self.category
    }

    pub fn context(&self) -> &str {
        &self.context
    }

    pub fn guidance(&self) -> &str {
        &self.guidance
    }

    pub fn recovery_paths(&self) -> &[PathBuf] {
        &self.recovery_paths
    }

    pub const fn committed_outcome(&self) -> &MaterializationOutcome {
        &self.committed_outcome
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DevPlanInput {
    pub options: DevOptions,
    pub shopify_store: String,
    pub runtime_root: PathBuf,
    pub environment: String,
    pub port: u16,
    pub toml_path: PathBuf,
    pub development_theme_command: Vec<String>,
    pub development_context: Option<String>,
    pub worktree_identity: Option<String>,
    pub hydration: HydrationPlan,
    pub composition: ProvenComposition,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DevPlan {
    store: String,
    shopify_store: String,
    runtime_root: PathBuf,
    environment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    port: u16,
    host: String,
    live_reload: String,
    toml_path: PathBuf,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    development_theme_command: Vec<String>,
    command: Vec<String>,
    remote_write: bool,
    overlays: bool,
    overlay_status: String,
    deliverable: bool,
    materialized_root_sha256: String,
    overlay_evaluation: EvaluationEvidence,
    worktree_dev: bool,
    admin_json_protected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    development_context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    worktree_identity: Option<String>,
    theme_role: String,
    theme_editor_sync: bool,
    runtime_json_sync: bool,
    runtime_hydration_required: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    runtime_hydration_command: Vec<String>,
    runtime_hydration_remote_read: bool,
    #[serde(skip)]
    runtime_owners: Vec<MaterializedOwner>,
    #[serde(skip)]
    warning: Option<DevWarning>,
}

impl DevPlan {
    pub fn from_input(input: DevPlanInput) -> Self {
        let DevPlanInput {
            options,
            shopify_store,
            runtime_root,
            environment,
            port,
            toml_path,
            development_theme_command,
            development_context,
            worktree_identity,
            hydration,
            composition,
        } = input;
        let theme = (!options.theme.is_empty()).then_some(options.theme);
        let theme_role = if theme.is_some() {
            "explicit"
        } else {
            "development"
        };
        let mut command = vec![
            "theme".to_owned(),
            "dev".to_owned(),
            "--environment".to_owned(),
            environment.clone(),
        ];
        if let Some(theme) = &theme {
            command.extend(["--theme".to_owned(), theme.clone()]);
        }
        command.extend([
            "--path".to_owned(),
            runtime_root.display().to_string(),
            "--nodelete".to_owned(),
            "--theme-editor-sync".to_owned(),
            "--port".to_owned(),
            port.to_string(),
            "--live-reload".to_owned(),
            options.live_reload.clone(),
            "--no-color".to_owned(),
        ]);

        Self {
            store: options.store,
            shopify_store,
            runtime_root,
            environment,
            theme,
            port,
            host: "127.0.0.1".to_owned(),
            live_reload: options.live_reload,
            toml_path,
            development_theme_command,
            command,
            remote_write: !options.dry_run,
            overlays: true,
            overlay_status: composition.overlay_status.as_str().to_owned(),
            deliverable: composition.deliverable,
            materialized_root_sha256: composition.materialized_root_sha256,
            overlay_evaluation: composition.overlay_evaluation,
            worktree_dev: options.worktree_dev,
            admin_json_protected: false,
            development_context: development_context.filter(|value| !value.is_empty()),
            worktree_identity: worktree_identity.filter(|value| !value.is_empty()),
            theme_role: theme_role.to_owned(),
            theme_editor_sync: true,
            runtime_json_sync: true,
            runtime_hydration_required: hydration.required,
            runtime_hydration_command: hydration.command,
            runtime_hydration_remote_read: hydration.remote_read,
            runtime_owners: composition.owners,
            warning: composition.warning,
        }
    }

    fn retain_initial_hydration(&mut self, hydration: &HydrationPlan) {
        self.runtime_hydration_required = hydration.is_required();
        self.runtime_hydration_command = hydration.command().to_vec();
        self.runtime_hydration_remote_read = hydration.remote_read();
    }

    pub fn overlay_status(&self) -> &str {
        &self.overlay_status
    }

    pub const fn deliverable(&self) -> bool {
        self.deliverable
    }

    pub fn overlay_evaluation(&self) -> &EvaluationEvidence {
        &self.overlay_evaluation
    }

    pub const fn runtime_json_sync(&self) -> bool {
        self.runtime_json_sync
    }

    pub fn runtime_owners(&self) -> &[MaterializedOwner] {
        &self.runtime_owners
    }

    pub const fn warning(&self) -> Option<&DevWarning> {
        self.warning.as_ref()
    }
}

pub fn render_dev_plan_json(plan: &DevPlan) -> Result<String, serde_json::Error> {
    let mut json = escape_go_json_html(serde_json::to_string_pretty(plan)?);
    json.push('\n');
    Ok(json)
}

fn escape_go_json_html(json: String) -> String {
    let mut escaped = String::with_capacity(json.len());
    for character in json.chars() {
        match character {
            '&' => escaped.push_str("\\u0026"),
            '<' => escaped.push_str("\\u003c"),
            '>' => escaped.push_str("\\u003e"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            _ => escaped.push(character),
        }
    }
    escaped
}

pub fn render_dev_plan_human(plan: &DevPlan) -> String {
    use std::fmt::Write as _;

    let mut output = String::new();
    writeln!(
        output,
        "dev plan for {}: runtime={} environment={} overlays={} remote_write={}",
        plan.store,
        plan.runtime_root.display(),
        plan.environment,
        plan.overlays,
        plan.remote_write
    )
    .expect("writing to String cannot fail");
    if !plan.runtime_hydration_command.is_empty() {
        writeln!(
            output,
            "runtime hydration: shopify {}",
            plan.runtime_hydration_command.join(" ")
        )
        .expect("writing to String cannot fail");
    }
    if !plan.development_theme_command.is_empty() {
        writeln!(
            output,
            "development theme: shopify {}",
            plan.development_theme_command.join(" ")
        )
        .expect("writing to String cannot fail");
    }
    writeln!(output, "command: shopify {}", plan.command.join(" "))
        .expect("writing to String cannot fail");
    output
}

pub(crate) fn render_dev_live_declaration(plan: &DevPlan, watch: bool) -> String {
    use std::fmt::Write as _;

    let mut output = String::new();
    writeln!(
        output,
        "dev plan for {}: runtime={} environment={} overlays={} remote_write={}",
        plan.store,
        plan.runtime_root.display(),
        plan.environment,
        plan.overlays,
        plan.remote_write
    )
    .expect("writing to String cannot fail");
    let theme = if plan.development_theme_command.is_empty() {
        plan.theme.as_deref().unwrap_or_default()
    } else {
        "pending-context-allocation"
    };
    writeln!(
        output,
        "dev target: store={} role={} environment={} context={} worktree={} theme={} port={} remote_write=true publish=false nodelete=true theme_editor_sync={} runtime_json_sync={}",
        plan.store,
        plan.theme_role,
        plan.environment,
        plan.development_context.as_deref().unwrap_or_default(),
        plan.worktree_identity.as_deref().unwrap_or_default(),
        theme,
        plan.port,
        plan.theme_editor_sync,
        plan.runtime_json_sync && watch,
    )
    .expect("writing to String cannot fail");
    output
}

#[derive(Debug)]
pub enum DevOutputError {
    Serialization(String),
    Write(io::Error),
}

impl fmt::Display for DevOutputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Serialization(context) => write!(formatter, "serialize dev plan: {context}"),
            Self::Write(error) => write!(formatter, "write dev plan: {error}"),
        }
    }
}

impl std::error::Error for DevOutputError {}

pub fn write_dev_plan_json_with<W, F>(
    plan: &DevPlan,
    output: &mut W,
    serialize: F,
) -> Result<(), DevOutputError>
where
    W: Write,
    F: FnOnce(&DevPlan) -> Result<String, String>,
{
    let rendered = serialize(plan).map_err(DevOutputError::Serialization)?;
    output
        .write_all(rendered.as_bytes())
        .map_err(DevOutputError::Write)
}

pub fn write_dev_plan_json(plan: &DevPlan, output: &mut impl Write) -> Result<(), DevOutputError> {
    write_dev_plan_json_with(plan, output, |plan| {
        render_dev_plan_json(plan).map_err(|error| error.to_string())
    })
}

fn parse_go_duration(raw: &str) -> Result<i64, String> {
    let (negative, mut rest) = match raw.as_bytes().first() {
        Some(b'-') => (true, &raw[1..]),
        Some(b'+') => (false, &raw[1..]),
        _ => (false, raw),
    };
    if rest == "0" {
        return Ok(0);
    }
    if rest.is_empty() {
        return Err(format!("invalid Go duration {raw:?}"));
    }

    let mut total = 0_u64;
    while !rest.is_empty() {
        let first = rest.as_bytes()[0];
        if first != b'.' && !first.is_ascii_digit() {
            return Err(format!("invalid Go duration {raw:?}"));
        }
        let before_integer = rest.len();
        let (integer, remaining) = leading_duration_integer(rest)
            .ok_or_else(|| format!("Go duration overflows int64: {raw:?}"))?;
        rest = remaining;
        let consumed_integer = before_integer != rest.len();

        let mut fraction = 0_u64;
        let mut scale = 1_f64;
        let mut consumed_fraction = false;
        if rest.starts_with('.') {
            rest = &rest[1..];
            let before_fraction = rest.len();
            (fraction, scale, rest) = leading_duration_fraction(rest);
            consumed_fraction = before_fraction != rest.len();
        }
        if !consumed_integer && !consumed_fraction {
            return Err(format!("invalid Go duration {raw:?}"));
        }

        let unit_end = rest
            .bytes()
            .position(|byte| byte == b'.' || byte.is_ascii_digit())
            .unwrap_or(rest.len());
        if unit_end == 0 {
            return Err(format!("missing unit in Go duration {raw:?}"));
        }
        let (unit_text, remaining) = rest.split_at(unit_end);
        rest = remaining;
        let unit = duration_unit(unit_text)
            .ok_or_else(|| format!("unknown unit in Go duration {raw:?}"))?;
        let limit = 1_u64 << 63;
        if integer > limit / unit {
            return Err(format!("Go duration overflows int64: {raw:?}"));
        }
        let mut component = integer * unit;
        if fraction > 0 {
            component = component
                .checked_add((fraction as f64 * (unit as f64 / scale)) as u64)
                .ok_or_else(|| format!("Go duration overflows int64: {raw:?}"))?;
            if component > limit {
                return Err(format!("Go duration overflows int64: {raw:?}"));
            }
        }
        total = total.wrapping_add(component);
        if total > limit {
            return Err(format!("Go duration overflows int64: {raw:?}"));
        }
    }

    if negative {
        if total == 1_u64 << 63 {
            Ok(i64::MIN)
        } else {
            Ok(-(total as i64))
        }
    } else {
        i64::try_from(total).map_err(|_| format!("Go duration overflows int64: {raw:?}"))
    }
}

fn parse_go_int(raw: &str) -> Result<i64, String> {
    let (negative, unsigned) = match raw.as_bytes().first() {
        Some(b'-') => (true, &raw[1..]),
        Some(b'+') => (false, &raw[1..]),
        _ => (false, raw),
    };
    if unsigned.is_empty() {
        return Err(format!("invalid Go int {raw:?}"));
    }

    let bytes = unsigned.as_bytes();
    let (base, digits) = if bytes[0] == b'0' {
        if bytes.len() >= 3 {
            match bytes[1].to_ascii_lowercase() {
                b'b' => (2_u64, &unsigned[2..]),
                b'o' => (8_u64, &unsigned[2..]),
                b'x' => (16_u64, &unsigned[2..]),
                _ => (8_u64, &unsigned[1..]),
            }
        } else {
            (8_u64, &unsigned[1..])
        }
    } else {
        (10_u64, unsigned)
    };

    let mut magnitude = 0_u64;
    let mut has_underscore = false;
    for byte in digits.bytes() {
        if byte == b'_' {
            has_underscore = true;
            continue;
        }
        let digit = match byte {
            b'0'..=b'9' => u64::from(byte - b'0'),
            b'a'..=b'z' => u64::from(byte - b'a') + 10,
            b'A'..=b'Z' => u64::from(byte - b'A') + 10,
            _ => return Err(format!("invalid Go int {raw:?}")),
        };
        if digit >= base {
            return Err(format!("invalid Go int {raw:?}"));
        }
        magnitude = magnitude
            .checked_mul(base)
            .and_then(|value| value.checked_add(digit))
            .ok_or_else(|| format!("Go int overflows target int: {raw:?}"))?;
    }
    if has_underscore && !go_int_underscore_ok(raw) {
        return Err(format!("invalid Go int {raw:?}"));
    }

    let cutoff = 1_u64 << (isize::BITS - 1);
    if negative {
        if magnitude > cutoff {
            return Err(format!("Go int overflows target int: {raw:?}"));
        }
        if magnitude == 1_u64 << 63 {
            Ok(i64::MIN)
        } else {
            Ok(-(magnitude as i64))
        }
    } else if magnitude >= cutoff {
        Err(format!("Go int overflows target int: {raw:?}"))
    } else {
        Ok(magnitude as i64)
    }
}

fn go_int_underscore_ok(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut index = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let mut previous_was_digit = false;
    let mut hexadecimal = false;

    if bytes.len().saturating_sub(index) >= 2
        && bytes[index] == b'0'
        && matches!(bytes[index + 1].to_ascii_lowercase(), b'b' | b'o' | b'x')
    {
        hexadecimal = bytes[index + 1].eq_ignore_ascii_case(&b'x');
        index += 2;
        previous_was_digit = true;
    }

    let mut previous_was_underscore = false;
    while index < bytes.len() {
        let byte = bytes[index];
        let is_digit = byte.is_ascii_digit()
            || (hexadecimal && matches!(byte.to_ascii_lowercase(), b'a'..=b'f'));
        if is_digit {
            previous_was_digit = true;
            previous_was_underscore = false;
        } else if byte == b'_' {
            if !previous_was_digit {
                return false;
            }
            previous_was_digit = false;
            previous_was_underscore = true;
        } else {
            if previous_was_underscore {
                return false;
            }
            previous_was_digit = false;
        }
        index += 1;
    }
    !previous_was_underscore
}

fn parse_go_bool(raw: &str) -> Result<bool, String> {
    match raw {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
        _ => Err(format!("invalid Go bool {raw:?}")),
    }
}

fn leading_duration_integer(raw: &str) -> Option<(u64, &str)> {
    let mut value = 0_u64;
    let mut consumed = 0;
    for byte in raw.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        if value > (1_u64 << 63) / 10 {
            return None;
        }
        value = value * 10 + u64::from(byte - b'0');
        if value > 1_u64 << 63 {
            return None;
        }
        consumed += 1;
    }
    Some((value, &raw[consumed..]))
}

fn leading_duration_fraction(raw: &str) -> (u64, f64, &str) {
    let mut value = 0_u64;
    let mut scale = 1_f64;
    let mut overflow = false;
    let mut consumed = 0;
    for byte in raw.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        consumed += 1;
        if overflow {
            continue;
        }
        if value > (i64::MAX as u64) / 10 {
            overflow = true;
            continue;
        }
        let next = value * 10 + u64::from(byte - b'0');
        if next > 1_u64 << 63 {
            overflow = true;
            continue;
        }
        value = next;
        scale *= 10_f64;
    }
    (value, scale, &raw[consumed..])
}

fn duration_unit(raw: &str) -> Option<u64> {
    match raw {
        "ns" => Some(1),
        "us" | "µs" | "μs" => Some(1_000),
        "ms" => Some(1_000_000),
        "s" => Some(1_000_000_000),
        "m" => Some(60_000_000_000),
        "h" => Some(3_600_000_000_000),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::plan::tests::review_only_plan_fixture;

    #[test]
    fn proven_composition_clones_task_one_authority_without_dev_normalization() {
        let (_fixture, plan) = review_only_plan_fixture();
        let expected_evaluation = plan.expected_evaluation().clone();

        let proven = ProvenComposition::from_composition(&plan);

        assert_eq!(proven.overlay_status, PreflightStatus::ReviewOnly);
        assert!(!proven.deliverable);
        assert_eq!(proven.materialized_root_sha256, plan.root_sha256());
        assert_eq!(proven.overlay_evaluation, expected_evaluation);
    }
}
