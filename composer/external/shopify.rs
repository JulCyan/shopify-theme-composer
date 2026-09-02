//! Shopify CLI family-specific process adapter.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};

use serde::Deserialize;
use serde_json::Value;

const SHOPIFY_EXECUTABLE: &str = "shopify";
const AGENT_INFO_KEY: &str = "SHOPIFY_CLI_AGENT_INFO";
const AGENT_IDS_KEY: &str = "SHOPIFY_CLI_AGENT_IDS";
const HYDRATION_AGENT_IDS: &str = "s:shopify-theme-composer|r:dev-runtime-hydration";
const HOT_RELOAD_AGENT_IDS: &str = "s:shopify-theme-composer|r:dev-hot-reload";

/// Categorized failure while resolving a Development theme from Shopify output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevelopmentThemeError {
    category: &'static str,
    context: String,
}

impl DevelopmentThemeError {
    fn new(category: &'static str, context: impl Into<String>) -> Self {
        Self {
            category,
            context: context.into(),
        }
    }

    /// Stable machine-readable error category.
    pub fn category(&self) -> &'static str {
        self.category
    }

    /// Human-readable context and next-action information.
    pub fn context(&self) -> &str {
        &self.context
    }
}

impl fmt::Display for DevelopmentThemeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category, self.context)
    }
}

impl std::error::Error for DevelopmentThemeError {}

/// Inputs for the inherited-stdio runtime hydration process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullCommand {
    project_root: PathBuf,
    store: String,
    runtime_root: PathBuf,
}

impl PullCommand {
    pub fn new(
        project_root: impl Into<PathBuf>,
        store: impl Into<String>,
        runtime_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            project_root: project_root.into(),
            store: store.into(),
            runtime_root: runtime_root.into(),
        }
    }
}

/// Inputs for the inherited-stdio long-lived development process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevCommand {
    project_root: PathBuf,
    environment: String,
    theme: DevThemeArgument,
    runtime_root: PathBuf,
    port: u16,
    live_reload: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum DevThemeArgument {
    None,
    ExplicitBeforePath(String),
    ResolvedDevelopmentAtEnd(String),
}

impl DevCommand {
    pub fn new(
        project_root: impl Into<PathBuf>,
        environment: impl Into<String>,
        explicit_theme: Option<String>,
        runtime_root: impl Into<PathBuf>,
        port: u16,
        live_reload: impl Into<String>,
    ) -> Self {
        Self {
            project_root: project_root.into(),
            environment: environment.into(),
            theme: explicit_theme
                .map_or(DevThemeArgument::None, DevThemeArgument::ExplicitBeforePath),
            runtime_root: runtime_root.into(),
            port,
            live_reload: live_reload.into(),
        }
    }

    /// Builds the unique-worktree form whose proven Development ID is appended.
    pub fn for_resolved_development_theme(
        project_root: impl Into<PathBuf>,
        environment: impl Into<String>,
        runtime_root: impl Into<PathBuf>,
        port: u16,
        live_reload: impl Into<String>,
        theme_id: impl Into<String>,
    ) -> Self {
        Self {
            project_root: project_root.into(),
            environment: environment.into(),
            theme: DevThemeArgument::ResolvedDevelopmentAtEnd(theme_id.into()),
            runtime_root: runtime_root.into(),
            port,
            live_reload: live_reload.into(),
        }
    }
}

/// Inputs for the captured-stdout development-theme lookup process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListCommand {
    project_root: PathBuf,
    store: String,
    context: String,
}

impl ListCommand {
    pub fn new(
        project_root: impl Into<PathBuf>,
        store: impl Into<String>,
        context: impl Into<String>,
    ) -> Self {
        Self {
            project_root: project_root.into(),
            store: store.into(),
            context: context.into(),
        }
    }
}

/// Inputs for the captured-stdout development-theme allocation process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushCommand {
    project_root: PathBuf,
    environment: String,
    runtime_root: PathBuf,
    context: String,
}

impl PushCommand {
    pub fn new(
        project_root: impl Into<PathBuf>,
        environment: impl Into<String>,
        runtime_root: impl Into<PathBuf>,
        context: impl Into<String>,
    ) -> Self {
        Self {
            project_root: project_root.into(),
            environment: environment.into(),
            runtime_root: runtime_root.into(),
            context: context.into(),
        }
    }
}

/// Runs `theme pull` with all three standard streams inherited and waits.
pub fn run_pull(spec: &PullCommand) -> io::Result<ExitStatus> {
    let mut command = command(&spec.project_root, HYDRATION_AGENT_IDS);
    command
        .args(["theme", "pull", "--store"])
        .arg(&spec.store)
        .arg("--path")
        .arg(&spec.runtime_root)
        .arg("--no-color")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
}

/// Spawns `theme dev` with all three standard streams inherited.
///
/// Supervision, signal forwarding, waiting, and termination belong to the
/// caller rather than this family adapter.
pub fn spawn_dev(spec: &DevCommand) -> io::Result<Child> {
    let mut command = command(&spec.project_root, HOT_RELOAD_AGENT_IDS);
    command
        .args(["theme", "dev", "--environment"])
        .arg(&spec.environment);
    if let DevThemeArgument::ExplicitBeforePath(theme) = &spec.theme {
        command.args(["--theme", theme]);
    }
    command
        .arg("--path")
        .arg(&spec.runtime_root)
        .args(["--nodelete", "--theme-editor-sync", "--port"])
        .arg(spec.port.to_string())
        .args(["--live-reload", &spec.live_reload, "--no-color"]);
    if let DevThemeArgument::ResolvedDevelopmentAtEnd(theme) = &spec.theme {
        command.args(["--theme", theme]);
    }
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
}

/// Runs `theme list`, inheriting stdin/stderr while capturing stdout.
pub fn run_list(spec: &ListCommand) -> io::Result<Output> {
    let mut command = command(&spec.project_root, HOT_RELOAD_AGENT_IDS);
    command
        .args(["theme", "list", "--store"])
        .arg(&spec.store)
        .args(["--role", "development", "--name"])
        .arg(&spec.context)
        .args(["--json", "--no-color"]);
    run_captured_stdout(&mut command)
}

/// Runs `theme push`, inheriting stdin/stderr while capturing stdout.
pub fn run_push(spec: &PushCommand) -> io::Result<Output> {
    let mut command = command(&spec.project_root, HOT_RELOAD_AGENT_IDS);
    command
        .args(["theme", "push", "--environment"])
        .arg(&spec.environment)
        .arg("--path")
        .arg(&spec.runtime_root)
        .args(["--development", "--development-context"])
        .arg(&spec.context)
        .args(["--nodelete", "--json", "--no-color"]);
    run_captured_stdout(&mut command)
}

/// Resolves exactly one matching Development theme from a completed list call.
///
/// The child status is authoritative before stdout is parsed. A successful
/// response accepts one typed JSON value without requiring end-of-input.
pub fn resolve_existing_development_theme(
    output: &Output,
    development_context: &str,
) -> Result<Option<String>, DevelopmentThemeError> {
    if !output.status.success() {
        return Err(DevelopmentThemeError::new(
            "development-theme-list-failed",
            format!(
                "Shopify Development theme lookup for {development_context:?} returned {}; retry the lookup after checking Shopify CLI output",
                status_description(output.status)
            ),
        ));
    }

    parse_development_theme_list(&output.stdout, development_context)
}

/// Resolves the Development theme allocated by a completed bootstrap call.
///
/// A proven allocation is returned even when the nonessential seed upload
/// exits unsuccessfully. If allocation cannot be proven, the child status is
/// authoritative before the parse failure.
pub fn resolve_allocated_development_theme(
    output: &Output,
    development_context: &str,
) -> Result<String, DevelopmentThemeError> {
    match parse_allocated_development_theme(&output.stdout, development_context) {
        Ok(theme_id) => Ok(theme_id),
        Err(_) if !output.status.success() => Err(DevelopmentThemeError::new(
            "development-theme-bootstrap-failed",
            format!(
                "Shopify Development theme bootstrap for {development_context:?} returned {}; inspect Shopify CLI output before retrying",
                status_description(output.status)
            ),
        )),
        Err(error) => Err(error),
    }
}

#[derive(Deserialize)]
struct ListedTheme {
    #[serde(default)]
    id: Value,
    #[serde(default, deserialize_with = "deserialize_nullable_string")]
    name: String,
    #[serde(default, deserialize_with = "deserialize_nullable_string")]
    role: String,
}

#[derive(Deserialize)]
struct BootstrapResponse {
    #[serde(default)]
    theme: Option<AllocatedTheme>,
}

#[derive(Deserialize)]
struct AllocatedTheme {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    role: String,
}

fn parse_development_theme_list(
    bytes: &[u8],
    development_context: &str,
) -> Result<Option<String>, DevelopmentThemeError> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let themes = Option::<Vec<Option<ListedTheme>>>::deserialize(&mut deserializer).map_err(
        |error| {
            DevelopmentThemeError::new(
                "development-theme-list-invalid",
                format!(
                    "Shopify Development theme list for {development_context:?} was not valid JSON: {error}; inspect Shopify CLI output before retrying"
                ),
            )
        },
    )?;

    let mut match_id = None;
    for theme in themes.unwrap_or_default().into_iter().flatten() {
        if theme.name != development_context {
            continue;
        }
        if theme.role != "development" {
            return Err(DevelopmentThemeError::new(
                "development-theme-list-invalid",
                format!(
                    "Shopify theme {development_context:?} did not have the exact development role; verify the Development theme before continuing"
                ),
            ));
        }
        let theme_id = decimal_theme_id(&theme.id).ok_or_else(|| {
            DevelopmentThemeError::new(
                "development-theme-list-invalid",
                format!(
                    "Shopify theme {development_context:?} did not contain a nonempty decimal ID; inspect Shopify CLI output before continuing"
                ),
            )
        })?;
        if match_id.is_some() {
            return Err(DevelopmentThemeError::new(
                "development-theme-list-duplicate",
                format!(
                    "more than one Development theme matched {development_context:?}; resolve the duplicate before continuing"
                ),
            ));
        }
        match_id = Some(theme_id);
    }

    Ok(match_id)
}

fn deserialize_nullable_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Option::unwrap_or_default)
}

fn parse_allocated_development_theme(
    bytes: &[u8],
    development_context: &str,
) -> Result<String, DevelopmentThemeError> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let response = BootstrapResponse::deserialize(&mut deserializer).map_err(|error| {
        DevelopmentThemeError::new(
            "development-theme-bootstrap-invalid",
            format!(
                "Shopify Development theme bootstrap for {development_context:?} did not return valid JSON: {error}; inspect Shopify CLI output before retrying"
            ),
        )
    })?;
    let theme = response.theme.ok_or_else(|| {
        DevelopmentThemeError::new(
            "development-theme-bootstrap-invalid",
            format!(
                "Shopify Development theme bootstrap for {development_context:?} did not return a theme; inspect Shopify CLI output before retrying"
            ),
        )
    })?;
    if theme.role != "development" {
        return Err(DevelopmentThemeError::new(
            "development-theme-bootstrap-invalid",
            format!(
                "Shopify Development theme bootstrap for {development_context:?} returned a non-development role; verify the Development theme before continuing"
            ),
        ));
    }

    decimal_theme_id(&theme.id).ok_or_else(|| {
        DevelopmentThemeError::new(
            "development-theme-bootstrap-invalid",
            format!(
                "Shopify Development theme bootstrap for {development_context:?} did not return a nonempty decimal ID; inspect Shopify CLI output before continuing"
            ),
        )
    })
}

fn decimal_theme_id(value: &Value) -> Option<String> {
    let candidate = match value {
        Value::Number(number) => number.to_string(),
        Value::String(string) => string.trim().to_owned(),
        _ => return None,
    };

    (!candidate.is_empty() && candidate.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some(candidate)
}

fn status_description(status: ExitStatus) -> String {
    status.code().map_or_else(
        || "termination without an exit code".to_owned(),
        |code| format!("status {code}"),
    )
}

fn command(project_root: &Path, agent_ids: &str) -> Command {
    let mut command = Command::new(SHOPIFY_EXECUTABLE);
    command
        .current_dir(project_root)
        .env(AGENT_INFO_KEY, agent_info())
        .env(AGENT_IDS_KEY, agent_ids);
    command
}

fn agent_info() -> String {
    format!(
        "n:shopify-theme-composer|v:{}|p:none|m:none",
        env!("CARGO_PKG_VERSION")
    )
}

fn run_captured_stdout(command: &mut Command) -> io::Result<Output> {
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?
        .wait_with_output()
}
