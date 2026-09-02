//! Connected deploy-repository identity and readiness inspection.

use std::ffi::OsString;
use std::fmt;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::unicode15::{trim_space, trim_space_bytes};

const GIT_EXECUTABLE: &str = "git";
const CONNECTED_ROOT_SENTINEL: &str = "<connected-root>";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnectedGitFamily {
    CombinedOutput,
    StdoutOutput,
}

#[derive(Clone)]
pub struct ConnectedProcessContext {
    cancelled: Option<Arc<AtomicBool>>,
}

impl ConnectedProcessContext {
    pub fn background() -> Self {
        Self { cancelled: None }
    }

    pub fn caller() -> Self {
        Self {
            cancelled: Some(Arc::new(AtomicBool::new(false))),
        }
    }

    pub fn cancel(&self) {
        if let Some(cancelled) = self.cancelled.as_ref() {
            cancelled.store(true, Ordering::Release);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
            .as_ref()
            .is_some_and(|cancelled| cancelled.load(Ordering::Acquire))
    }
}

impl fmt::Debug for ConnectedProcessContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectedProcessContext")
            .field("caller_owned", &self.cancelled.is_some())
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl PartialEq for ConnectedProcessContext {
    fn eq(&self, other: &Self) -> bool {
        match (&self.cancelled, &other.cancelled) {
            (None, None) => true,
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            _ => false,
        }
    }
}

impl Eq for ConnectedProcessContext {}

impl Default for ConnectedProcessContext {
    fn default() -> Self {
        Self::background()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectedGitCall {
    pub root: PathBuf,
    pub arguments: Vec<OsString>,
    pub family: ConnectedGitFamily,
    pub context: ConnectedProcessContext,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnectedProcessError {
    Start,
    Exit(Option<i32>),
    Wait,
    Capture,
    TimedOut,
    WaitDelay,
    Cancelled,
    CancelledBeforeSpawn,
}

impl ConnectedProcessError {
    pub const fn process_category(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Exit(_) => "nonzero",
            Self::TimedOut => "timeout",
            Self::Cancelled | Self::CancelledBeforeSpawn => "cancelled",
            Self::Wait | Self::Capture | Self::WaitDelay => "io",
        }
    }

    pub const fn exit_code(self) -> Option<i32> {
        match self {
            Self::Exit(Some(code)) if code > 0 => Some(code),
            _ => None,
        }
    }

    fn safe_message(self) -> String {
        match self {
            Self::Start => "connected-git-start-failed: unable to start Git; verify local Git and retry".to_owned(),
            Self::Exit(Some(code)) if code > 0 => format!(
                "connected-git-exit: Git exited with status {code}; verify local Git and retry"
            ),
            Self::Exit(_) => "connected-git-exit: Git terminated without a positive exit status; verify local Git and retry".to_owned(),
            Self::Wait => "connected-git-wait-failed: unable to reap Git; verify local Git and retry".to_owned(),
            Self::Capture => "connected-git-capture-failed: unable to capture Git output; verify local Git and retry".to_owned(),
            Self::TimedOut => "connected-git-timeout: Git exceeded its caller-owned deadline; verify local Git and retry".to_owned(),
            Self::WaitDelay => "connected-git-wait-delay: Git descendants retained process pipes after exit; verify local Git and retry".to_owned(),
            Self::Cancelled => "connected-git-cancelled: Git was cancelled after spawn; verify local Git and retry".to_owned(),
            Self::CancelledBeforeSpawn => "connected-git-cancelled: Git was cancelled before spawn; verify local Git and retry".to_owned(),
        }
    }
}

pub trait ConnectedGitRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError>;
}

#[derive(Default)]
pub struct SystemConnectedGitRunner;

impl ConnectedGitRunner for SystemConnectedGitRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        run_system_git(call)
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct ConnectedRemoteIdentity {
    pub fetch_url: Vec<u8>,
    pub push_urls: Vec<Vec<u8>>,
}

impl fmt::Debug for ConnectedRemoteIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectedRemoteIdentity")
            .field("fetch_url", &"<redacted>")
            .field(
                "push_urls",
                &format_args!("<redacted:{}>", self.push_urls.len()),
            )
            .finish()
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct ConnectedInspection {
    pub root: PathBuf,
    pub identity: ConnectedRemoteIdentity,
    pub head: String,
}

impl fmt::Debug for ConnectedInspection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectedInspection")
            .field("root", &self.root)
            .field("identity", &self.identity)
            .field("head", &self.head)
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectedError {
    context: String,
    process_category: Option<&'static str>,
    discovered_exit_code: Option<i32>,
}

impl ConnectedError {
    fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            process_category: None,
            discovered_exit_code: None,
        }
    }

    fn process(action: &str, error: ConnectedProcessError) -> Self {
        Self {
            context: format!("{action}: {}", error.safe_message()),
            process_category: Some(error.process_category()),
            discovered_exit_code: error.exit_code(),
        }
    }

    pub const fn process_category(&self) -> Option<&'static str> {
        self.process_category
    }

    pub const fn exit_code(&self) -> Option<i32> {
        self.discovered_exit_code
    }
}

impl fmt::Display for ConnectedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for ConnectedError {}

#[derive(Clone, Eq, PartialEq)]
pub struct ConnectedIdentityInspection {
    pub root: PathBuf,
    pub identity: ConnectedRemoteIdentity,
}

impl fmt::Debug for ConnectedIdentityInspection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectedIdentityInspection")
            .field("root", &self.root)
            .field("identity", &self.identity)
            .finish()
    }
}

pub fn inspect_initial_connected(
    project_root: &Path,
    connected_root: &Path,
    branch: &str,
) -> Result<ConnectedInspection, ConnectedError> {
    inspect_initial_connected_with_runner(
        project_root,
        connected_root,
        branch,
        &mut SystemConnectedGitRunner,
    )
}

pub fn inspect_initial_connected_with_runner<Runner: ConnectedGitRunner>(
    project_root: &Path,
    connected_root: &Path,
    branch: &str,
    runner: &mut Runner,
) -> Result<ConnectedInspection, ConnectedError> {
    let identity = inspect_connected_identity_with_runner(project_root, connected_root, runner)?;
    let head = inspect_connected_head_at_root_with_runner(&identity.root, branch, runner)?;
    Ok(ConnectedInspection {
        root: identity.root,
        identity: identity.identity,
        head,
    })
}

pub fn inspect_connected_identity(
    project_root: &Path,
    connected_root: &Path,
) -> Result<ConnectedIdentityInspection, ConnectedError> {
    inspect_connected_identity_with_runner(
        project_root,
        connected_root,
        &mut SystemConnectedGitRunner,
    )
}

pub fn inspect_connected_identity_with_runner<Runner: ConnectedGitRunner>(
    project_root: &Path,
    connected_root: &Path,
    runner: &mut Runner,
) -> Result<ConnectedIdentityInspection, ConnectedError> {
    let root = resolve_connected_root(project_root, connected_root)?;
    let identity = inspect_remote_identity(&root, runner)?;
    Ok(ConnectedIdentityInspection { root, identity })
}

pub fn inspect_connected_head(
    project_root: &Path,
    connected_root: &Path,
    branch: &str,
) -> Result<String, ConnectedError> {
    inspect_connected_head_with_runner(
        project_root,
        connected_root,
        branch,
        &mut SystemConnectedGitRunner,
    )
}

pub fn inspect_connected_head_with_runner<Runner: ConnectedGitRunner>(
    project_root: &Path,
    connected_root: &Path,
    branch: &str,
    runner: &mut Runner,
) -> Result<String, ConnectedError> {
    if connected_root.as_os_str().is_empty() {
        return Err(ConnectedError::new(
            "connected-root-required: --connected-root is required to freeze deploy parent",
        ));
    }
    let root = if connected_root.is_absolute() {
        connected_root.to_path_buf()
    } else {
        resolve_execution_root(project_root, connected_root)?
    };
    inspect_connected_head_at_root_with_runner(&root, branch, runner)
}

fn inspect_connected_head_at_root_with_runner<Runner: ConnectedGitRunner>(
    root: &Path,
    branch: &str,
    runner: &mut Runner,
) -> Result<String, ConnectedError> {
    inspect_readiness(root, branch, runner)?;
    let head = run_trimmed_bytes(
        runner,
        root,
        ConnectedGitFamily::StdoutOutput,
        &["rev-parse", "HEAD"],
        "inspect connected repository head",
    )?;
    if !is_full_lowercase_sha(&head) {
        return Err(ConnectedError::new(
            "connected-head-invalid: connected repository HEAD is not a full lowercase commit; verify the connected repository and retry",
        ));
    }
    Ok(String::from_utf8(head).expect("validated commit identity is ASCII"))
}

pub fn validate_connected_execution(
    project_root: &Path,
    connected_root: &Path,
    branch: &str,
    frozen_identity: &ConnectedRemoteIdentity,
) -> Result<(), ConnectedError> {
    validate_connected_execution_with_runner(
        project_root,
        connected_root,
        branch,
        frozen_identity,
        &mut SystemConnectedGitRunner,
    )
}

pub fn validate_connected_execution_with_runner<Runner: ConnectedGitRunner>(
    project_root: &Path,
    connected_root: &Path,
    branch: &str,
    frozen_identity: &ConnectedRemoteIdentity,
    runner: &mut Runner,
) -> Result<(), ConnectedError> {
    let root_text = connected_root.to_string_lossy();
    if connected_root.as_os_str().is_empty() || root_text == CONNECTED_ROOT_SENTINEL {
        return Err(ConnectedError::new(
            "connected-root-required: --connected-root is required for deploy execution",
        ));
    }
    let root = if connected_root.is_absolute() {
        connected_root.to_path_buf()
    } else {
        resolve_execution_root(project_root, connected_root)?
    };
    let metadata = std::fs::metadata(&root).map_err(|_| {
        ConnectedError::new(
            "connected-root-inaccessible: connected root is not accessible; verify the local path and retry",
        )
    })?;
    if !metadata.is_dir() {
        return Err(ConnectedError::new(
            "connected-root-not-directory: connected root is not a directory; verify the local path and retry",
        ));
    }
    if branch.is_empty() {
        return Err(ConnectedError::new(
            "deploy-branch-required: deploy branch is required for connected repository validation",
        ));
    }
    inspect_readiness(&root, branch, runner)?;
    if trim_space_bytes(&frozen_identity.fetch_url).is_empty() {
        return Err(ConnectedError::new(
            "connected-origin-required: connected repository origin identity is required before deploy execution",
        ));
    }
    let current = inspect_remote_identity(&root, runner)?;
    if current != *frozen_identity {
        return Err(ConnectedError::new(
            "connected-origin-changed: connected repository origin identity changed after planning; verify origin and retry",
        ));
    }
    Ok(())
}

fn resolve_connected_root(
    project_root: &Path,
    connected_root: &Path,
) -> Result<PathBuf, ConnectedError> {
    let connected_text = connected_root.to_string_lossy();
    if trim_space(&connected_text).is_empty() || connected_text == CONNECTED_ROOT_SENTINEL {
        return Err(ConnectedError::new(
            "connected-root-required: --connected-root is required to freeze repository identity",
        ));
    }
    if connected_root.is_absolute() {
        return Ok(connected_root.to_path_buf());
    }
    let project_root = if project_root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        project_root
    };
    let project_root = std::path::absolute(project_root).map_err(|_| {
        ConnectedError::new(
            "project-root-resolution-failed: unable to resolve project root; verify the local path and retry",
        )
    })?;
    Ok(clean_path(&project_root.join(connected_root)))
}

fn resolve_execution_root(
    project_root: &Path,
    connected_root: &Path,
) -> Result<PathBuf, ConnectedError> {
    let project_root = if project_root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        project_root
    };
    let project_root = std::path::absolute(project_root).map_err(|_| {
        ConnectedError::new(
            "project-root-resolution-failed: unable to resolve project root; verify the local path and retry",
        )
    })?;
    Ok(clean_path(&project_root.join(connected_root)))
}

fn inspect_remote_identity<Runner: ConnectedGitRunner>(
    root: &Path,
    runner: &mut Runner,
) -> Result<ConnectedRemoteIdentity, ConnectedError> {
    let fetch_url = run_trimmed_bytes(
        runner,
        root,
        ConnectedGitFamily::CombinedOutput,
        &["remote", "get-url", "origin"],
        "inspect connected repository origin identity",
    )?;
    if fetch_url.is_empty() || contains_identity_control(&fetch_url) {
        return Err(ConnectedError::new(
            "connected-origin-malformed: connected repository origin identity is empty or malformed; verify the origin configuration and retry",
        ));
    }

    let push_output = run_trimmed_bytes(
        runner,
        root,
        ConnectedGitFamily::CombinedOutput,
        &["remote", "get-url", "--push", "--all", "origin"],
        "inspect connected repository push identities",
    )?;
    let push_urls = push_output
        .split(|byte| *byte == b'\n')
        .map(|value| trim_space_bytes(value).to_vec())
        .collect::<Vec<_>>();
    if push_urls
        .iter()
        .any(|value| value.is_empty() || contains_identity_control(value))
    {
        return Err(ConnectedError::new(
            "connected-push-malformed: connected repository push identity is empty or malformed; verify the origin configuration and retry",
        ));
    }
    if push_urls.len() != 1 || push_urls[0] != fetch_url {
        return Err(ConnectedError::new(
            "connected-origin-mismatch: origin requires exactly one push URL identical to its fetch URL; verify the origin configuration and retry",
        ));
    }
    Ok(ConnectedRemoteIdentity {
        fetch_url,
        push_urls,
    })
}

fn inspect_readiness<Runner: ConnectedGitRunner>(
    root: &Path,
    branch: &str,
    runner: &mut Runner,
) -> Result<(), ConnectedError> {
    let current = run_trimmed_bytes(
        runner,
        root,
        ConnectedGitFamily::CombinedOutput,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        "inspect connected repository branch",
    )?;
    if current != branch.as_bytes() {
        return Err(ConnectedError::new(
            "connected-branch-mismatch: connected repository is not on the deploy branch; switch to the declared branch and retry",
        ));
    }

    let status = run_trimmed_bytes(
        runner,
        root,
        ConnectedGitFamily::CombinedOutput,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored=matching",
        ],
        "inspect connected repository status",
    )?;
    if status
        .split(|byte| *byte == b'\n')
        .any(|line| !line.is_empty() && !line.starts_with(b"!! .shopify/"))
    {
        return Err(ConnectedError::new(
            "connected-root-dirty: connected repository must be clean before deploy execution; preserve or remove local changes and retry",
        ));
    }
    Ok(())
}

fn run_trimmed_bytes<Runner: ConnectedGitRunner>(
    runner: &mut Runner,
    root: &Path,
    family: ConnectedGitFamily,
    arguments: &[&str],
    action: &str,
) -> Result<Vec<u8>, ConnectedError> {
    let call = ConnectedGitCall {
        root: root.to_path_buf(),
        arguments: arguments.iter().map(OsString::from).collect(),
        family,
        context: ConnectedProcessContext::background(),
    };
    let output = runner
        .run(call)
        .map_err(|error| ConnectedError::process(action, error))?;
    Ok(trim_space_bytes(&output).to_vec())
}

fn contains_identity_control(value: &[u8]) -> bool {
    value.iter().any(|byte| matches!(byte, b'\r' | b'\n' | 0))
}

fn is_full_lowercase_sha(value: &[u8]) -> bool {
    value.len() == 40
        && value
            .iter()
            .copied()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn clean_path(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => clean.push(prefix.as_os_str()),
            Component::RootDir => clean.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !clean.pop() && !path.is_absolute() {
                    clean.push("..");
                }
            }
            Component::Normal(value) => clean.push(value),
        }
    }
    clean
}

fn git_command(call: &ConnectedGitCall) -> Command {
    let mut command = Command::new(GIT_EXECUTABLE);
    command
        .arg("-C")
        .arg(&call.root)
        .args(&call.arguments)
        .stdin(Stdio::null());
    command
}

#[cfg(unix)]
fn run_system_git(call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    if call.context.is_cancelled() {
        return Err(ConnectedProcessError::CancelledBeforeSpawn);
    }

    match call.family {
        ConnectedGitFamily::CombinedOutput => {
            let (mut reader, stdout_writer) =
                UnixStream::pair().map_err(|_| ConnectedProcessError::Capture)?;
            let stderr_writer = stdout_writer
                .try_clone()
                .map_err(|_| ConnectedProcessError::Capture)?;
            let mut command = git_command(&call);
            command
                .stdout(Stdio::from(OwnedFd::from(stdout_writer)))
                .stderr(Stdio::from(OwnedFd::from(stderr_writer)));
            let mut child = command.spawn().map_err(|_| ConnectedProcessError::Start)?;
            drop(command);
            let capture = std::thread::spawn(move || {
                let mut captured = Vec::new();
                reader.read_to_end(&mut captured).map(|_| captured)
            });
            let (status, cancelled) = wait_for_connected_child(&mut child, &call.context)?;
            let captured = capture
                .join()
                .map_err(|_| ConnectedProcessError::Capture)?
                .map_err(|_| ConnectedProcessError::Capture)?;
            if cancelled {
                return Err(ConnectedProcessError::Cancelled);
            }
            if status.success() {
                Ok(captured)
            } else {
                Err(ConnectedProcessError::Exit(
                    status.code().filter(|code| *code > 0),
                ))
            }
        }
        ConnectedGitFamily::StdoutOutput => {
            let mut command = git_command(&call);
            command.stdout(Stdio::piped()).stderr(Stdio::null());
            let mut child = command.spawn().map_err(|_| ConnectedProcessError::Start)?;
            drop(command);
            let mut stdout = child.stdout.take().ok_or(ConnectedProcessError::Capture)?;
            let capture = std::thread::spawn(move || {
                let mut captured = Vec::new();
                stdout.read_to_end(&mut captured).map(|_| captured)
            });
            let (status, cancelled) = wait_for_connected_child(&mut child, &call.context)?;
            let captured = capture
                .join()
                .map_err(|_| ConnectedProcessError::Capture)?
                .map_err(|_| ConnectedProcessError::Capture)?;
            if cancelled {
                return Err(ConnectedProcessError::Cancelled);
            }
            if status.success() {
                Ok(captured)
            } else {
                Err(ConnectedProcessError::Exit(
                    status.code().filter(|code| *code > 0),
                ))
            }
        }
    }
}

#[cfg(unix)]
fn wait_for_connected_child(
    child: &mut std::process::Child,
    context: &ConnectedProcessContext,
) -> Result<(std::process::ExitStatus, bool), ConnectedProcessError> {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    use rustix::process::{Pid, Signal, kill_process};

    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ConnectedProcessError::Start);
    };
    let (completed, watchdog) = mpsc::channel();
    let context = context.clone();
    let cancellation = std::thread::spawn(move || {
        loop {
            if context.is_cancelled() {
                let _ = kill_process(pid, Signal::KILL);
                return true;
            }
            match watchdog.recv_timeout(Duration::from_millis(10)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return false,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    });
    let status = child.wait().map_err(|_| ConnectedProcessError::Wait);
    let _ = completed.send(());
    let cancelled = cancellation
        .join()
        .map_err(|_| ConnectedProcessError::Wait)?;
    status.map(|status| (status, cancelled))
}

#[cfg(not(unix))]
fn run_system_git(call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
    if call.context.is_cancelled() {
        return Err(ConnectedProcessError::CancelledBeforeSpawn);
    }
    let family = call.family;
    let mut command = git_command(&call);
    let output = match family {
        ConnectedGitFamily::CombinedOutput => command.output(),
        ConnectedGitFamily::StdoutOutput => command.stderr(Stdio::null()).output(),
    }
    .map_err(|_| ConnectedProcessError::Start)?;
    if !output.status.success() {
        return Err(ConnectedProcessError::Exit(
            output.status.code().filter(|code| *code > 0),
        ));
    }
    match family {
        ConnectedGitFamily::CombinedOutput => {
            let mut captured = output.stdout;
            captured.extend(output.stderr);
            Ok(captured)
        }
        ConnectedGitFamily::StdoutOutput => Ok(output.stdout),
    }
}
