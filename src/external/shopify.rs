//! Shopify CLI family-specific process adapter.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};

const SHOPIFY_EXECUTABLE: &str = "shopify";
const AGENT_INFO_KEY: &str = "SHOPIFY_CLI_AGENT_INFO";
const AGENT_IDS_KEY: &str = "SHOPIFY_CLI_AGENT_IDS";
const HYDRATION_AGENT_IDS: &str = "s:shopify-theme-composer|r:dev-runtime-hydration";
const HOT_RELOAD_AGENT_IDS: &str = "s:shopify-theme-composer|r:dev-hot-reload";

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
    explicit_theme: Option<String>,
    runtime_root: PathBuf,
    port: u16,
    live_reload: String,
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
            explicit_theme,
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
    if let Some(theme) = &spec.explicit_theme {
        command.args(["--theme", theme]);
    }
    command
        .arg("--path")
        .arg(&spec.runtime_root)
        .args(["--nodelete", "--theme-editor-sync", "--port"])
        .arg(spec.port.to_string())
        .args(["--live-reload", &spec.live_reload, "--no-color"])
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
