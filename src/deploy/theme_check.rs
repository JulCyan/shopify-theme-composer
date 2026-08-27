//! Frozen Shopify Theme Check input and command contracts.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::composition::tree::{
    ALLOWED_ROOTS, FrozenFile, FrozenTree, TreeKind, freeze_tree, root_hash,
};

use super::lineage::LineageOutcome;
use super::plan::{DEFAULT_THEME_CHECK_CONFIG, Plan};
use super::push::{
    PushGitCall, PushGitEnvironment, PushGitFamily, PushGitKind, PushGitRunner, PushProcessContext,
    PushProcessError, SystemPushGitRunner,
};
use super::readback::{
    FrozenDeployBindingOptions, GovernedReadbackGitRunner, SystemGovernedReadbackGitRunner,
    git_commit_path_bytes_if_exists_with_runner, validate_frozen_deploy_binding_with_runner,
};
use super::target::{TargetProcessContext, deploy_shopify_command};
use super::unicode15::trim_space_bytes;

pub const THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM: &str = "Theme Check config filesystem reads are not regular-file, identity-bound, or internally bounded";
pub const THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM: &str =
    "Theme Check temporary snapshot cleanup outcome is not observable";
pub const THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM: &str =
    "Theme Check executable identity samples do not bind intervening child executions";
pub const THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM: &str =
    "Theme Check JSON child capture has no internal timeout or output bound";
pub const THEME_CHECK_TEXT_OUTPUT_LIMIT: usize = 64 << 20;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeCheckError {
    category: &'static str,
    context: String,
    exit_code: Option<i32>,
}

impl ThemeCheckError {
    pub fn new(category: &'static str, context: impl Into<String>) -> Self {
        Self {
            category,
            context: context.into(),
            exit_code: None,
        }
    }

    pub const fn category(&self) -> &'static str {
        self.category
    }

    pub const fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    fn with_process_failure(mut self, failure: Option<ThemeCheckProcessFailure>) -> Self {
        if let Some(ThemeCheckProcessFailure::Exit(Some(code))) = failure
            && code > 0
        {
            self.exit_code = Some(code);
        }
        self
    }
}

impl fmt::Display for ThemeCheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for ThemeCheckError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeCheckProcessKind {
    Text,
    Json,
    Version,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeCheckProcessSpec {
    pub program: OsString,
    pub arguments: Vec<OsString>,
    pub working_directory: PathBuf,
    pub kind: ThemeCheckProcessKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeCheckProcessFailure {
    Start,
    Exit(Option<i32>),
    Cancelled,
    Wait,
    Capture,
    TextOutputLimit,
    TextRead,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ThemeCheckProcessOutput {
    pub output: Vec<u8>,
    pub failure: Option<ThemeCheckProcessFailure>,
    pub started: bool,
}

impl ThemeCheckProcessOutput {
    pub fn success(output: Vec<u8>) -> Self {
        Self {
            output,
            failure: None,
            started: true,
        }
    }

    pub fn exited(output: Vec<u8>, code: i32) -> Self {
        Self {
            output,
            failure: Some(ThemeCheckProcessFailure::Exit(Some(code))),
            started: true,
        }
    }

    pub fn failed(failure: ThemeCheckProcessFailure, started: bool) -> Self {
        Self {
            output: Vec::new(),
            failure: Some(failure),
            started,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ThemeCheckChildStatus {
    success: bool,
    code: Option<i32>,
}

impl ThemeCheckChildStatus {
    pub const fn success() -> Self {
        Self {
            success: true,
            code: Some(0),
        }
    }

    pub const fn exit(code: i32) -> Self {
        Self {
            success: false,
            code: Some(code),
        }
    }

    pub const fn signaled() -> Self {
        Self {
            success: false,
            code: None,
        }
    }

    fn failure(self) -> Option<ThemeCheckProcessFailure> {
        if self.success {
            None
        } else {
            Some(ThemeCheckProcessFailure::Exit(
                self.code.filter(|code| *code > 0),
            ))
        }
    }
}

pub trait ThemeCheckTextPtyProcess: Read {
    fn kill(&mut self) -> io::Result<()>;
    fn wait(&mut self) -> Result<ThemeCheckChildStatus, ThemeCheckProcessFailure>;
}

pub trait ThemeCheckTextPtyStarter {
    type Process: ThemeCheckTextPtyProcess;

    fn start(
        &mut self,
        context: &TargetProcessContext,
        spec: &ThemeCheckProcessSpec,
    ) -> Result<Self::Process, ThemeCheckProcessFailure>;
}

pub fn run_theme_check_text_with_starter_and_limit<Starter: ThemeCheckTextPtyStarter>(
    context: &TargetProcessContext,
    project_root: &Path,
    command: &[String],
    starter: &mut Starter,
    limit: usize,
) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
    if limit == usize::MAX {
        return Err(ThemeCheckError::new(
            "text-limit",
            "Theme Check text capture limit cannot reserve the overflow sentinel byte",
        ));
    }
    let spec = theme_check_process_spec(project_root, command, ThemeCheckProcessKind::Text)?;
    let mut process = match starter.start(context, &spec) {
        Ok(process) => process,
        Err(failure) => return Ok(ThemeCheckProcessOutput::failed(failure, false)),
    };
    let mut output = Vec::new();
    let read = (&mut process)
        .take((limit + 1) as u64)
        .read_to_end(&mut output);
    if output.len() > limit {
        let _ = process.kill();
        let _ = process.wait();
        return Ok(ThemeCheckProcessOutput::failed(
            ThemeCheckProcessFailure::TextOutputLimit,
            true,
        ));
    }
    if let Err(error) = read
        && error.raw_os_error() != Some(rustix::io::Errno::IO.raw_os_error())
    {
        let _ = process.kill();
        let _ = process.wait();
        return Ok(ThemeCheckProcessOutput::failed(
            ThemeCheckProcessFailure::TextRead,
            true,
        ));
    }
    let failure = match process.wait() {
        Ok(status) => status.failure(),
        Err(failure) => Some(failure),
    };
    Ok(ThemeCheckProcessOutput {
        output,
        failure,
        started: true,
    })
}

#[derive(Default)]
pub struct SystemThemeCheckTextPtyStarter;

#[cfg(unix)]
pub struct SystemThemeCheckTextPtyProcess {
    child: std::process::Child,
    terminal: fs::File,
    context: TargetProcessContext,
    completed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    cancellation: Option<std::thread::JoinHandle<()>>,
    waited: bool,
}

#[cfg(unix)]
impl Read for SystemThemeCheckTextPtyProcess {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.terminal.read(output)
    }
}

#[cfg(unix)]
impl ThemeCheckTextPtyProcess for SystemThemeCheckTextPtyProcess {
    fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }

    fn wait(&mut self) -> Result<ThemeCheckChildStatus, ThemeCheckProcessFailure> {
        use std::sync::atomic::Ordering;

        if self.waited {
            return Err(ThemeCheckProcessFailure::Wait);
        }
        self.waited = true;
        let status = self.child.wait();
        self.completed.store(true, Ordering::SeqCst);
        self.context.wake_waiters();
        if self
            .cancellation
            .take()
            .is_some_and(|waiter| waiter.join().is_err())
        {
            return Err(ThemeCheckProcessFailure::Wait);
        }
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(ThemeCheckProcessFailure::Cancelled);
        }
        status
            .map(theme_check_child_status)
            .map_err(|_| ThemeCheckProcessFailure::Wait)
    }
}

#[cfg(unix)]
impl ThemeCheckTextPtyStarter for SystemThemeCheckTextPtyStarter {
    type Process = SystemThemeCheckTextPtyProcess;

    fn start(
        &mut self,
        context: &TargetProcessContext,
        spec: &ThemeCheckProcessSpec,
    ) -> Result<Self::Process, ThemeCheckProcessFailure> {
        use std::os::unix::process::CommandExt as _;
        use std::process::Stdio;
        use std::sync::atomic::{AtomicBool, Ordering};

        use rustix::process::{Pid, Signal, kill_process};
        use rustix::termios::Winsize;

        if context.is_cancelled() {
            return Err(ThemeCheckProcessFailure::Cancelled);
        }
        let terminal = rustix_openpty::openpty(
            None,
            Some(&Winsize {
                ws_row: 40,
                ws_col: 240,
                ws_xpixel: 0,
                ws_ypixel: 0,
            }),
        )
        .map_err(|_| ThemeCheckProcessFailure::Start)?;
        let child_stdin =
            rustix::io::dup(&terminal.user).map_err(|_| ThemeCheckProcessFailure::Start)?;
        let child_stdout =
            rustix::io::dup(&terminal.user).map_err(|_| ThemeCheckProcessFailure::Start)?;
        let child_stderr =
            rustix::io::dup(&terminal.user).map_err(|_| ThemeCheckProcessFailure::Start)?;
        let controlling_terminal =
            rustix::io::dup(&terminal.user).map_err(|_| ThemeCheckProcessFailure::Start)?;
        let mut command = theme_check_system_command(spec);
        command
            .stdin(Stdio::from(child_stdin))
            .stdout(Stdio::from(child_stdout))
            .stderr(Stdio::from(child_stderr));
        // SAFETY: after fork the closure only invokes async-signal-safe session/ioctl
        // syscalls through rustix and constructs no shared process state.
        unsafe {
            command.pre_exec(move || {
                rustix::process::setsid().map_err(rustix_process_io_error)?;
                rustix::process::ioctl_tiocsctty(&controlling_terminal)
                    .map_err(rustix_process_io_error)?;
                Ok(())
            });
        }
        let mut child = command
            .spawn()
            .map_err(|_| ThemeCheckProcessFailure::Start)?;
        let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ThemeCheckProcessFailure::Start);
        };
        let completed = std::sync::Arc::new(AtomicBool::new(false));
        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let cancellation_completed = std::sync::Arc::clone(&completed);
        let cancellation_cancelled = std::sync::Arc::clone(&cancelled);
        let cancellation_context = context.clone();
        let cancellation = std::thread::spawn(move || {
            if cancellation_context.wait_for_cancellation(&cancellation_completed) {
                cancellation_cancelled.store(true, Ordering::SeqCst);
                let _ = kill_process(pid, Signal::KILL);
            }
        });
        Ok(SystemThemeCheckTextPtyProcess {
            child,
            terminal: fs::File::from(terminal.controller),
            context: context.clone(),
            completed,
            cancelled,
            cancellation: Some(cancellation),
            waited: false,
        })
    }
}

#[cfg(not(unix))]
pub struct SystemThemeCheckTextPtyProcess;

#[cfg(not(unix))]
impl Read for SystemThemeCheckTextPtyProcess {
    fn read(&mut self, _output: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

#[cfg(not(unix))]
impl ThemeCheckTextPtyProcess for SystemThemeCheckTextPtyProcess {
    fn kill(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn wait(&mut self) -> Result<ThemeCheckChildStatus, ThemeCheckProcessFailure> {
        Err(ThemeCheckProcessFailure::Wait)
    }
}

#[cfg(not(unix))]
impl ThemeCheckTextPtyStarter for SystemThemeCheckTextPtyStarter {
    type Process = SystemThemeCheckTextPtyProcess;

    fn start(
        &mut self,
        _context: &TargetProcessContext,
        _spec: &ThemeCheckProcessSpec,
    ) -> Result<Self::Process, ThemeCheckProcessFailure> {
        Err(ThemeCheckProcessFailure::Start)
    }
}

pub fn run_theme_check_text(
    context: &TargetProcessContext,
    project_root: &Path,
    command: &[String],
) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
    run_theme_check_text_with_starter_and_limit(
        context,
        project_root,
        command,
        &mut SystemThemeCheckTextPtyStarter,
        THEME_CHECK_TEXT_OUTPUT_LIMIT,
    )
}

pub trait ThemeCheckCombinedRunner {
    fn run(
        &mut self,
        context: &TargetProcessContext,
        spec: &ThemeCheckProcessSpec,
    ) -> ThemeCheckProcessOutput;
}

#[derive(Default)]
pub struct SystemThemeCheckCombinedRunner;

impl ThemeCheckCombinedRunner for SystemThemeCheckCombinedRunner {
    fn run(
        &mut self,
        context: &TargetProcessContext,
        spec: &ThemeCheckProcessSpec,
    ) -> ThemeCheckProcessOutput {
        run_system_theme_check_combined(context, spec)
    }
}

pub fn run_theme_check_json_with_runner<Runner: ThemeCheckCombinedRunner>(
    context: &TargetProcessContext,
    project_root: &Path,
    command: &[String],
    runner: &mut Runner,
) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
    let spec = theme_check_process_spec(project_root, command, ThemeCheckProcessKind::Json)?;
    Ok(runner.run(context, &spec))
}

pub fn run_theme_check_json(
    context: &TargetProcessContext,
    project_root: &Path,
    command: &[String],
) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
    run_theme_check_json_with_runner(
        context,
        project_root,
        command,
        &mut SystemThemeCheckCombinedRunner,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeCheckOutput {
    Text,
    Json,
}

impl ThemeCheckOutput {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }
}

pub trait FrozenThemeCheckRunRuntime<Snapshot> {
    type TextSummary;
    type JsonSnapshot;

    fn build_command(
        &mut self,
        canonical_command: &[String],
        snapshot: &Snapshot,
        output: ThemeCheckOutput,
    ) -> Result<Vec<String>, ThemeCheckError>;

    fn run_text(
        &mut self,
        context: &TargetProcessContext,
        project_root: &Path,
        command: &[String],
    ) -> Result<ThemeCheckProcessOutput, ThemeCheckError>;

    fn run_json(
        &mut self,
        context: &TargetProcessContext,
        project_root: &Path,
        command: &[String],
    ) -> Result<ThemeCheckProcessOutput, ThemeCheckError>;

    fn verify_snapshot(&mut self, snapshot: &mut Snapshot) -> Result<(), ThemeCheckError>;

    fn parse_text(&mut self, body: &[u8]) -> Result<Self::TextSummary, ThemeCheckError>;

    fn parse_json(&mut self, body: &[u8]) -> Result<Self::JsonSnapshot, ThemeCheckError>;

    fn verify_consistency(
        &mut self,
        text: &Self::TextSummary,
        text_failure: Option<ThemeCheckProcessFailure>,
        json: &Self::JsonSnapshot,
        json_failure: Option<ThemeCheckProcessFailure>,
    ) -> Result<(), ThemeCheckError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeCheckRunResult<TextSummary, JsonSnapshot> {
    pub text_summary: TextSummary,
    pub json_snapshot: JsonSnapshot,
    pub text_failure: Option<ThemeCheckProcessFailure>,
    pub json_failure: Option<ThemeCheckProcessFailure>,
    pub json_child_started: bool,
}

impl<TextSummary, JsonSnapshot> ThemeCheckRunResult<TextSummary, JsonSnapshot> {
    pub fn cannot_claim(&self) -> Vec<&'static str> {
        if self.json_child_started {
            vec![THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM]
        } else {
            Vec::new()
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeCheckRunError {
    pub error: ThemeCheckError,
    pub json_child_started: bool,
}

impl ThemeCheckRunError {
    pub fn cannot_claim(&self) -> Vec<&'static str> {
        if self.json_child_started {
            vec![THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM]
        } else {
            Vec::new()
        }
    }
}

impl fmt::Display for ThemeCheckRunError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(formatter)
    }
}

impl std::error::Error for ThemeCheckRunError {}

pub fn run_frozen_theme_check_with_runtime<Snapshot, Runtime>(
    context: &TargetProcessContext,
    project_root: &Path,
    canonical_command: &[String],
    snapshot: &mut Snapshot,
    runtime: &mut Runtime,
) -> Result<ThemeCheckRunResult<Runtime::TextSummary, Runtime::JsonSnapshot>, ThemeCheckRunError>
where
    Runtime: FrozenThemeCheckRunRuntime<Snapshot>,
{
    let early = |error| ThemeCheckRunError {
        error,
        json_child_started: false,
    };
    let text_command = runtime
        .build_command(canonical_command, snapshot, ThemeCheckOutput::Text)
        .map_err(early)?;
    let text = runtime
        .run_text(context, project_root, &text_command)
        .map_err(early)?;
    if !theme_check_parser_eligible(text.failure) {
        return Err(early(
            ThemeCheckError::new(
                "text-process",
                "Theme Check text child failed; inspect Shopify CLI locally and retry",
            )
            .with_process_failure(text.failure),
        ));
    }
    runtime.verify_snapshot(snapshot).map_err(early)?;
    let text_summary = runtime.parse_text(&text.output).map_err(early)?;
    let json_command = runtime
        .build_command(canonical_command, snapshot, ThemeCheckOutput::Json)
        .map_err(early)?;
    let json = runtime
        .run_json(context, project_root, &json_command)
        .map_err(early)?;
    let json_started = json.started;
    let late = |error| ThemeCheckRunError {
        error,
        json_child_started: json_started,
    };
    if !theme_check_parser_eligible(json.failure) {
        return Err(late(
            ThemeCheckError::new(
                "json-process",
                "Theme Check JSON child failed; inspect Shopify CLI locally and retry",
            )
            .with_process_failure(json.failure),
        ));
    }
    runtime.verify_snapshot(snapshot).map_err(late)?;
    let json_snapshot = runtime.parse_json(&json.output).map_err(late)?;
    runtime
        .verify_consistency(&text_summary, text.failure, &json_snapshot, json.failure)
        .map_err(late)?;
    Ok(ThemeCheckRunResult {
        text_summary,
        json_snapshot,
        text_failure: text.failure,
        json_failure: json.failure,
        json_child_started: json_started,
    })
}

fn theme_check_parser_eligible(failure: Option<ThemeCheckProcessFailure>) -> bool {
    matches!(
        failure,
        None | Some(ThemeCheckProcessFailure::Exit(Some(1)))
    )
}

#[derive(Clone, Eq, PartialEq)]
pub struct ThemeCheckCliIdentity {
    pub executable_path: PathBuf,
    pub executable_sha256: String,
    version: Vec<u8>,
}

impl ThemeCheckCliIdentity {
    pub fn new(
        executable_path: PathBuf,
        executable_sha256: String,
        version: Vec<u8>,
    ) -> Result<Self, ThemeCheckError> {
        if executable_path.as_os_str().is_empty()
            || executable_sha256.len() != 64
            || !executable_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(ThemeCheckError::new(
                "identity-value",
                "Theme Check executable identity is incomplete",
            ));
        }
        let version = trim_space_bytes(&version).to_vec();
        if version.is_empty() {
            return Err(ThemeCheckError::new(
                "identity-version-empty",
                "Shopify CLI version output is empty",
            ));
        }
        Ok(Self {
            executable_path,
            executable_sha256,
            version,
        })
    }

    pub const fn version_identity(&self) -> &'static str {
        "captured-in-memory"
    }
}

impl fmt::Debug for ThemeCheckCliIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ThemeCheckCliIdentity")
            .field("identity", &"captured-in-memory")
            .finish_non_exhaustive()
    }
}

pub trait ThemeCheckIdentityRuntime {
    fn look_path(&mut self, executable: &str) -> Result<PathBuf, ThemeCheckError>;
    fn eval_symlinks(&mut self, path: &Path) -> Result<PathBuf, ThemeCheckError>;
    fn read_executable(&mut self, path: &Path) -> Result<Vec<u8>, ThemeCheckError>;
    fn run_version(
        &mut self,
        context: &TargetProcessContext,
        project_root: &Path,
    ) -> Result<ThemeCheckProcessOutput, ThemeCheckError>;
}

#[derive(Default)]
pub struct SystemThemeCheckIdentityRuntime {
    combined: SystemThemeCheckCombinedRunner,
}

impl ThemeCheckIdentityRuntime for SystemThemeCheckIdentityRuntime {
    fn look_path(&mut self, executable: &str) -> Result<PathBuf, ThemeCheckError> {
        which::which(executable).map_err(|_| {
            ThemeCheckError::new(
                "identity-look-path",
                "locate Shopify CLI executable for Theme Check",
            )
        })
    }

    fn eval_symlinks(&mut self, path: &Path) -> Result<PathBuf, ThemeCheckError> {
        fs::canonicalize(path).map_err(|_| {
            ThemeCheckError::new(
                "identity-resolve",
                "resolve Shopify CLI executable for Theme Check",
            )
        })
    }

    fn read_executable(&mut self, path: &Path) -> Result<Vec<u8>, ThemeCheckError> {
        fs::read(path).map_err(|_| {
            ThemeCheckError::new(
                "identity-read",
                "read Shopify CLI executable for Theme Check",
            )
        })
    }

    fn run_version(
        &mut self,
        context: &TargetProcessContext,
        project_root: &Path,
    ) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
        let command = ["shopify".to_owned(), "version".to_owned()];
        let spec =
            theme_check_process_spec(project_root, &command, ThemeCheckProcessKind::Version)?;
        Ok(self.combined.run(context, &spec))
    }
}

pub fn sample_theme_check_cli_identity(
    context: &TargetProcessContext,
    project_root: &Path,
) -> Result<ThemeCheckCliIdentity, ThemeCheckError> {
    sample_theme_check_cli_identity_with_runtime(
        context,
        project_root,
        &mut SystemThemeCheckIdentityRuntime::default(),
    )
}

pub fn sample_theme_check_cli_identity_with_runtime<Runtime: ThemeCheckIdentityRuntime>(
    context: &TargetProcessContext,
    project_root: &Path,
    runtime: &mut Runtime,
) -> Result<ThemeCheckCliIdentity, ThemeCheckError> {
    let executable = runtime.look_path("shopify")?;
    let resolved = runtime.eval_symlinks(&executable)?;
    let body = runtime.read_executable(&resolved)?;
    let version = runtime.run_version(context, project_root)?;
    if let Some(failure) = version.failure {
        return Err(ThemeCheckError::new(
            "identity-version-process",
            "Shopify CLI version child failed; inspect Shopify CLI locally and retry",
        )
        .with_process_failure(Some(failure)));
    }
    ThemeCheckCliIdentity::new(resolved, sha256_hex(&body), version.output)
}

pub trait ThemeCheckIdentityWorkflowRuntime {
    type CandidateRun;
    type Baseline;
    type BaselineRun;

    fn sample_identity(&mut self) -> Result<ThemeCheckCliIdentity, ThemeCheckError>;
    fn run_candidate(&mut self) -> Result<Self::CandidateRun, ThemeCheckError>;
    fn candidate_error_count(&self, candidate: &Self::CandidateRun) -> usize;
    fn prepare_baseline(&mut self) -> Result<Self::Baseline, ThemeCheckError>;
    fn run_baseline(
        &mut self,
        baseline: &mut Self::Baseline,
    ) -> Result<Self::BaselineRun, ThemeCheckError>;
    fn verify_inputs_stable(&mut self) -> Result<(), ThemeCheckError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ThemeCheckIdentityWorkflowResult<CandidateRun, BaselineRun> {
    AbsoluteZero {
        candidate: CandidateRun,
        identity: ThemeCheckCliIdentity,
    },
    Ratchet {
        candidate: CandidateRun,
        baseline: BaselineRun,
        identity: ThemeCheckCliIdentity,
    },
}

pub fn run_theme_check_identity_workflow_with_runtime<Runtime>(
    runtime: &mut Runtime,
) -> Result<
    ThemeCheckIdentityWorkflowResult<Runtime::CandidateRun, Runtime::BaselineRun>,
    ThemeCheckError,
>
where
    Runtime: ThemeCheckIdentityWorkflowRuntime,
{
    let identity_before = runtime.sample_identity()?;
    let candidate = runtime.run_candidate()?;
    if runtime.candidate_error_count(&candidate) == 0 {
        let identity_after = runtime.sample_identity()?;
        if identity_after != identity_before {
            return Err(ThemeCheckError::new(
                "identity-mismatch",
                "Shopify CLI identity changed during Theme Check",
            ));
        }
        runtime.verify_inputs_stable()?;
        return Ok(ThemeCheckIdentityWorkflowResult::AbsoluteZero {
            candidate,
            identity: identity_before,
        });
    }

    let mut baseline = runtime.prepare_baseline()?;
    let baseline = runtime.run_baseline(&mut baseline)?;
    let identity_after = runtime.sample_identity()?;
    if identity_after != identity_before {
        return Err(ThemeCheckError::new(
            "identity-mismatch",
            "Shopify CLI identity changed during Theme Check",
        ));
    }
    runtime.verify_inputs_stable()?;
    Ok(ThemeCheckIdentityWorkflowResult::Ratchet {
        candidate,
        baseline,
        identity: identity_before,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeCheckCandidateSource {
    DeployArtifact,
    GovernedDeployCommit,
}

impl ThemeCheckCandidateSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeployArtifact => "deploy_artifact",
            Self::GovernedDeployCommit => "governed_deploy_commit",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeCheckConfigSource {
    SourceCommit,
    ExplicitToolingPath,
}

impl ThemeCheckConfigSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SourceCommit => "source-commit",
            Self::ExplicitToolingPath => "explicit-tooling-path",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeCheckCandidateInput {
    pub files: Vec<FrozenFile>,
    pub root_sha256: String,
    pub commit: String,
    pub source: ThemeCheckCandidateSource,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeCheckBaselineInput {
    pub files: Vec<FrozenFile>,
    pub root_sha256: String,
    pub commit: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrozenThemeCheckInputs {
    pub candidate: ThemeCheckCandidateInput,
    pub config_path: PathBuf,
    pub config_bytes: Vec<u8>,
    pub config_sha256: String,
    pub config_source: ThemeCheckConfigSource,
    pub config_source_commit: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ThemeCheckCandidateAuthority {
    DeployArtifact {
        artifact_root_sha256: String,
    },
    GovernedDeployCommit {
        deploy_commit: String,
        lineage_commit: String,
        artifact_commit: String,
        outcome: LineageOutcome,
        context: PushProcessContext,
    },
}

pub trait ThemeCheckInputRuntime {
    fn freeze_local_candidate(
        &mut self,
        project_root: &Path,
        dist_root: &Path,
    ) -> Result<FrozenTree, ThemeCheckError>;

    fn hash_local_candidate(
        &mut self,
        project_root: &Path,
        dist_root: &Path,
    ) -> Result<String, ThemeCheckError>;

    fn validate_governed_candidate(
        &mut self,
        options: &FrozenDeployBindingOptions,
    ) -> Result<(), ThemeCheckError>;

    fn freeze_deploy_commit(
        &mut self,
        connected_root: &Path,
        commit: &str,
        context: &PushProcessContext,
    ) -> Result<FrozenTree, ThemeCheckError>;

    fn read_config(&mut self, path: &Path) -> Result<Vec<u8>, ThemeCheckError>;

    fn read_authoritative_config(
        &mut self,
        project_root: &Path,
        commit: &str,
        relative_path: &str,
    ) -> Result<Vec<u8>, ThemeCheckError>;
}

pub struct SystemThemeCheckInputRuntime<
    BaselineRunner = SystemPushGitRunner,
    GovernedRunner = SystemGovernedReadbackGitRunner,
> {
    baseline_runner: BaselineRunner,
    governed_runner: GovernedRunner,
}

impl<BaselineRunner, GovernedRunner> SystemThemeCheckInputRuntime<BaselineRunner, GovernedRunner> {
    pub fn with_runners(baseline_runner: BaselineRunner, governed_runner: GovernedRunner) -> Self {
        Self {
            baseline_runner,
            governed_runner,
        }
    }
}

impl Default for SystemThemeCheckInputRuntime {
    fn default() -> Self {
        Self {
            baseline_runner: SystemPushGitRunner,
            governed_runner: SystemGovernedReadbackGitRunner,
        }
    }
}

impl<BaselineRunner, GovernedRunner> ThemeCheckInputRuntime
    for SystemThemeCheckInputRuntime<BaselineRunner, GovernedRunner>
where
    BaselineRunner: PushGitRunner,
    GovernedRunner: GovernedReadbackGitRunner,
{
    fn freeze_local_candidate(
        &mut self,
        _project_root: &Path,
        dist_root: &Path,
    ) -> Result<FrozenTree, ThemeCheckError> {
        freeze_tree(dist_root, TreeKind::Source)
            .map_err(|_| ThemeCheckError::new("candidate-freeze", "inspect Theme Check candidate"))
    }

    fn hash_local_candidate(
        &mut self,
        _project_root: &Path,
        dist_root: &Path,
    ) -> Result<String, ThemeCheckError> {
        let tree = freeze_tree(dist_root, TreeKind::Source).map_err(|_| {
            ThemeCheckError::new("candidate-reinspect", "reinspect Theme Check candidate")
        })?;
        required_tree_hash(&tree, "candidate-reinspect")
    }

    fn validate_governed_candidate(
        &mut self,
        options: &FrozenDeployBindingOptions,
    ) -> Result<(), ThemeCheckError> {
        validate_frozen_deploy_binding_with_runner(options, &mut self.governed_runner).map_err(
            |_| ThemeCheckError::new("candidate-binding", "verify deploy binding for Theme Check"),
        )
    }

    fn freeze_deploy_commit(
        &mut self,
        connected_root: &Path,
        commit: &str,
        context: &PushProcessContext,
    ) -> Result<FrozenTree, ThemeCheckError> {
        read_deploy_baseline_with_runner(connected_root, commit, context, &mut self.baseline_runner)
    }

    fn read_config(&mut self, path: &Path) -> Result<Vec<u8>, ThemeCheckError> {
        std::fs::read(path)
            .map_err(|_| ThemeCheckError::new("config-read", "read Theme Check config"))
    }

    fn read_authoritative_config(
        &mut self,
        project_root: &Path,
        commit: &str,
        relative_path: &str,
    ) -> Result<Vec<u8>, ThemeCheckError> {
        git_commit_path_bytes_if_exists_with_runner(
            project_root,
            commit,
            relative_path,
            &mut self.governed_runner,
        )
        .map_err(|_| {
            ThemeCheckError::new(
                "config-authority",
                "read Theme Check config from authoritative source commit",
            )
        })?
        .ok_or_else(|| {
            ThemeCheckError::new(
                "config-authority",
                "authoritative source commit does not contain the Theme Check config",
            )
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotEntryKind {
    Regular,
    Directory,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnapshotMetadata {
    pub kind: SnapshotEntryKind,
    pub permissions: u32,
}

impl SnapshotMetadata {
    const fn is_regular(self) -> bool {
        matches!(self.kind, SnapshotEntryKind::Regular)
    }

    const fn is_directory(self) -> bool {
        matches!(self.kind, SnapshotEntryKind::Directory)
    }

    const fn is_read_only(self) -> bool {
        self.permissions & 0o222 == 0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotWalkEntry {
    pub path: PathBuf,
    pub metadata: SnapshotMetadata,
}

pub trait ThemeCheckSnapshotFilesystem {
    fn create_temp_parent(&mut self, label: &str) -> std::io::Result<PathBuf>;
    fn create_directory(&mut self, path: &Path, mode: u32) -> std::io::Result<()>;
    fn create_directories(&mut self, path: &Path, mode: u32) -> std::io::Result<()>;
    fn write_file(&mut self, path: &Path, body: &[u8], mode: u32) -> std::io::Result<()>;
    fn chmod(&mut self, path: &Path, mode: u32) -> std::io::Result<()>;
    fn inspect_theme(&mut self, root: &Path) -> Result<FrozenTree, ThemeCheckError>;
    fn read_file(&mut self, path: &Path) -> std::io::Result<Vec<u8>>;
    fn metadata(&mut self, path: &Path) -> std::io::Result<SnapshotMetadata>;
    fn walk(&mut self, root: &Path) -> std::io::Result<Vec<SnapshotWalkEntry>>;
    fn remove_all(&mut self, path: &Path) -> std::io::Result<()>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemThemeCheckSnapshotFilesystem;

#[cfg(unix)]
impl ThemeCheckSnapshotFilesystem for SystemThemeCheckSnapshotFilesystem {
    fn create_temp_parent(&mut self, label: &str) -> std::io::Result<PathBuf> {
        use std::os::unix::fs::DirBuilderExt as _;

        for _ in 0..128 {
            let mut random = [0_u8; 16];
            getrandom::fill(&mut random).map_err(std::io::Error::other)?;
            let suffix = random
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let path = std::env::temp_dir().join(format!("shopify-theme-check-{label}-{suffix}"));
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(&path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "create unique Theme Check snapshot directory",
        ))
    }

    fn create_directory(&mut self, path: &Path, mode: u32) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt as _;

        let mut builder = fs::DirBuilder::new();
        builder.mode(mode);
        builder.create(path)
    }

    fn create_directories(&mut self, path: &Path, mode: u32) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt as _;

        let mut builder = fs::DirBuilder::new();
        builder.mode(mode).recursive(true);
        builder.create(path)
    }

    fn write_file(&mut self, path: &Path, body: &[u8], mode: u32) -> std::io::Result<()> {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;

        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(path)?;
        file.write_all(body)
    }

    fn chmod(&mut self, path: &Path, mode: u32) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;

        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }

    fn inspect_theme(&mut self, root: &Path) -> Result<FrozenTree, ThemeCheckError> {
        freeze_tree(root, TreeKind::Source).map_err(|_| {
            ThemeCheckError::new("snapshot-inspect", "inspect frozen Theme Check theme root")
        })
    }

    fn read_file(&mut self, path: &Path) -> std::io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn metadata(&mut self, path: &Path) -> std::io::Result<SnapshotMetadata> {
        snapshot_metadata(path)
    }

    fn walk(&mut self, root: &Path) -> std::io::Result<Vec<SnapshotWalkEntry>> {
        let mut entries = Vec::new();
        walk_snapshot(root, &mut entries)?;
        Ok(entries)
    }

    fn remove_all(&mut self, path: &Path) -> std::io::Result<()> {
        fs::remove_dir_all(path)
    }
}

#[cfg(not(unix))]
impl ThemeCheckSnapshotFilesystem for SystemThemeCheckSnapshotFilesystem {
    fn create_temp_parent(&mut self, _label: &str) -> std::io::Result<PathBuf> {
        Err(snapshot_platform_error())
    }

    fn create_directory(&mut self, _path: &Path, _mode: u32) -> std::io::Result<()> {
        Err(snapshot_platform_error())
    }

    fn create_directories(&mut self, _path: &Path, _mode: u32) -> std::io::Result<()> {
        Err(snapshot_platform_error())
    }

    fn write_file(&mut self, _path: &Path, _body: &[u8], _mode: u32) -> std::io::Result<()> {
        Err(snapshot_platform_error())
    }

    fn chmod(&mut self, _path: &Path, _mode: u32) -> std::io::Result<()> {
        Err(snapshot_platform_error())
    }

    fn inspect_theme(&mut self, _root: &Path) -> Result<FrozenTree, ThemeCheckError> {
        Err(ThemeCheckError::new(
            "snapshot-platform",
            "frozen Theme Check snapshots are unsupported on this platform",
        ))
    }

    fn read_file(&mut self, _path: &Path) -> std::io::Result<Vec<u8>> {
        Err(snapshot_platform_error())
    }

    fn metadata(&mut self, _path: &Path) -> std::io::Result<SnapshotMetadata> {
        Err(snapshot_platform_error())
    }

    fn walk(&mut self, _root: &Path) -> std::io::Result<Vec<SnapshotWalkEntry>> {
        Err(snapshot_platform_error())
    }

    fn remove_all(&mut self, _path: &Path) -> std::io::Result<()> {
        Err(snapshot_platform_error())
    }
}

pub struct FrozenThemeCheckSnapshot<Filesystem: ThemeCheckSnapshotFilesystem> {
    pub theme_root: PathBuf,
    pub config_path: PathBuf,
    pub config_sha256: String,
    pub inspection: FrozenTree,
    filesystem: Option<Filesystem>,
}

impl<Filesystem: ThemeCheckSnapshotFilesystem> fmt::Debug for FrozenThemeCheckSnapshot<Filesystem> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FrozenThemeCheckSnapshot")
            .field("theme_root", &self.theme_root)
            .field("config_path", &self.config_path)
            .field("config_sha256", &self.config_sha256)
            .field("inspection", &self.inspection)
            .finish_non_exhaustive()
    }
}

impl<Filesystem: ThemeCheckSnapshotFilesystem> FrozenThemeCheckSnapshot<Filesystem> {
    pub fn verify(&mut self) -> Result<(), ThemeCheckError> {
        let filesystem = self.filesystem.as_mut().ok_or_else(|| {
            ThemeCheckError::new(
                "snapshot-cleaned",
                "frozen Theme Check snapshot has already been cleaned",
            )
        })?;
        let expected_root = required_tree_hash(&self.inspection, "snapshot-verify")?;
        verify_theme_check_snapshot(
            filesystem,
            &self.theme_root,
            &self.config_path,
            &expected_root,
            &self.config_sha256,
        )
    }

    pub fn cleanup(&mut self) {
        if let Some(mut filesystem) = self.filesystem.take()
            && let Some(parent) = self.theme_root.parent()
        {
            best_effort_snapshot_cleanup(&mut filesystem, parent);
        }
    }
}

impl<Filesystem: ThemeCheckSnapshotFilesystem> Drop for FrozenThemeCheckSnapshot<Filesystem> {
    fn drop(&mut self) {
        self.cleanup();
    }
}

pub fn freeze_theme_check_snapshot(
    label: &str,
    files: &[FrozenFile],
    config: &[u8],
) -> Result<FrozenThemeCheckSnapshot<SystemThemeCheckSnapshotFilesystem>, ThemeCheckError> {
    freeze_theme_check_snapshot_with_filesystem(
        label,
        files,
        config,
        SystemThemeCheckSnapshotFilesystem,
    )
}

pub fn freeze_theme_check_snapshot_with_filesystem<Filesystem: ThemeCheckSnapshotFilesystem>(
    label: &str,
    files: &[FrozenFile],
    config: &[u8],
    mut filesystem: Filesystem,
) -> Result<FrozenThemeCheckSnapshot<Filesystem>, ThemeCheckError> {
    if !matches!(label, "candidate" | "baseline") {
        return Err(ThemeCheckError::new(
            "snapshot-label",
            "invalid frozen Theme Check snapshot label",
        ));
    }
    if config.is_empty() {
        return Err(ThemeCheckError::new(
            "snapshot-config",
            "Theme Check config snapshot is empty",
        ));
    }
    let expected_root = root_hash(files).map_err(|_| {
        ThemeCheckError::new("snapshot-hash", "hash frozen Theme Check snapshot inputs")
    })?;
    let config_sha256 = sha256_hex(config);
    let parent = filesystem.create_temp_parent(label).map_err(|_| {
        ThemeCheckError::new("snapshot-temp", "create frozen Theme Check snapshot parent")
    })?;
    let theme_root = parent.join("theme");
    let config_path = parent.join("theme-check.deploy.yml");

    let materialized = (|| {
        filesystem
            .create_directory(&theme_root, 0o700)
            .map_err(snapshot_materialize_error)?;
        for file in files {
            let target = theme_root.join(Path::new(&file.path));
            let target_parent = target.parent().ok_or_else(|| {
                ThemeCheckError::new(
                    "snapshot-materialize",
                    "frozen Theme Check file has no parent directory",
                )
            })?;
            filesystem
                .create_directories(target_parent, 0o700)
                .map_err(snapshot_materialize_error)?;
            let permissions = git_file_permissions(file.mode)?;
            filesystem
                .write_file(&target, &file.bytes, permissions)
                .map_err(snapshot_materialize_error)?;
            filesystem
                .chmod(&target, permissions)
                .map_err(snapshot_materialize_error)?;
        }
        filesystem
            .write_file(&config_path, config, 0o400)
            .map_err(snapshot_materialize_error)?;

        let inspection = filesystem.inspect_theme(&theme_root)?;
        if inspection.root_sha256.as_deref() != Some(expected_root.as_str()) {
            return Err(ThemeCheckError::new(
                "snapshot-identity",
                "frozen Theme Check snapshot changed while materializing",
            ));
        }
        for file in &inspection.files {
            let permissions = git_file_permissions(file.mode)? & !0o222;
            filesystem
                .chmod(&theme_root.join(Path::new(&file.path)), permissions)
                .map_err(snapshot_materialize_error)?;
        }
        let mut directories = filesystem
            .walk(&theme_root)
            .map_err(snapshot_materialize_error)?
            .into_iter()
            .filter(|entry| entry.metadata.is_directory())
            .map(|entry| entry.path)
            .collect::<Vec<_>>();
        directories.sort_by_key(|path| std::cmp::Reverse(path_byte_length(path)));
        for directory in directories {
            filesystem
                .chmod(&directory, 0o555)
                .map_err(snapshot_materialize_error)?;
        }
        filesystem
            .chmod(&parent, 0o500)
            .map_err(snapshot_materialize_error)?;
        verify_theme_check_snapshot(
            &mut filesystem,
            &theme_root,
            &config_path,
            &expected_root,
            &config_sha256,
        )?;
        Ok(inspection)
    })();

    match materialized {
        Ok(inspection) => Ok(FrozenThemeCheckSnapshot {
            theme_root,
            config_path,
            config_sha256,
            inspection,
            filesystem: Some(filesystem),
        }),
        Err(error) => {
            best_effort_snapshot_cleanup(&mut filesystem, &parent);
            Err(error)
        }
    }
}

fn verify_theme_check_snapshot<Filesystem: ThemeCheckSnapshotFilesystem>(
    filesystem: &mut Filesystem,
    theme_root: &Path,
    config_path: &Path,
    expected_root: &str,
    expected_config_sha256: &str,
) -> Result<(), ThemeCheckError> {
    let inspection = filesystem.inspect_theme(theme_root)?;
    if inspection.root_sha256.as_deref() != Some(expected_root) {
        return Err(ThemeCheckError::new(
            "snapshot-verify",
            "frozen Theme Check theme snapshot changed during validation",
        ));
    }
    let config = filesystem
        .read_file(config_path)
        .map_err(|_| ThemeCheckError::new("snapshot-verify", "verify frozen Theme Check config"))?;
    if sha256_hex(&config) != expected_config_sha256 {
        return Err(ThemeCheckError::new(
            "snapshot-verify",
            "frozen Theme Check config changed during validation",
        ));
    }
    for file in &inspection.files {
        let metadata = filesystem
            .metadata(&theme_root.join(Path::new(&file.path)))
            .map_err(snapshot_verify_error)?;
        if !metadata.is_regular() || !metadata.is_read_only() {
            return Err(ThemeCheckError::new(
                "snapshot-verify",
                "frozen Theme Check file is not read-only",
            ));
        }
    }
    let config_metadata = filesystem
        .metadata(config_path)
        .map_err(snapshot_verify_error)?;
    if !config_metadata.is_regular() || !config_metadata.is_read_only() {
        return Err(ThemeCheckError::new(
            "snapshot-verify",
            "frozen Theme Check config is not read-only",
        ));
    }
    let parent = theme_root.parent().ok_or_else(|| {
        ThemeCheckError::new(
            "snapshot-verify",
            "frozen Theme Check snapshot has no parent",
        )
    })?;
    let parent_metadata = filesystem.metadata(parent).map_err(snapshot_verify_error)?;
    if !parent_metadata.is_directory() || !parent_metadata.is_read_only() {
        return Err(ThemeCheckError::new(
            "snapshot-verify",
            "frozen Theme Check snapshot parent is not read-only",
        ));
    }
    for entry in filesystem.walk(theme_root).map_err(snapshot_verify_error)? {
        if entry.metadata.is_directory() && !entry.metadata.is_read_only() {
            return Err(ThemeCheckError::new(
                "snapshot-verify",
                "frozen Theme Check directory is not read-only",
            ));
        }
    }
    Ok(())
}

fn best_effort_snapshot_cleanup<Filesystem: ThemeCheckSnapshotFilesystem>(
    filesystem: &mut Filesystem,
    parent: &Path,
) {
    if let Ok(entries) = filesystem.walk(parent) {
        for entry in entries {
            let mode = if entry.metadata.is_directory() {
                0o700
            } else {
                0o600
            };
            let _ = filesystem.chmod(&entry.path, mode);
        }
    }
    let _ = filesystem.remove_all(parent);
}

fn git_file_permissions(mode: u32) -> Result<u32, ThemeCheckError> {
    match mode {
        0o100644 => Ok(0o644),
        0o100755 => Ok(0o755),
        _ => Err(ThemeCheckError::new(
            "snapshot-mode",
            "unsupported frozen Theme Check Git file mode",
        )),
    }
}

fn snapshot_materialize_error(_: std::io::Error) -> ThemeCheckError {
    ThemeCheckError::new(
        "snapshot-materialize",
        "materialize frozen Theme Check snapshot",
    )
}

fn snapshot_verify_error(_: std::io::Error) -> ThemeCheckError {
    ThemeCheckError::new("snapshot-verify", "verify frozen Theme Check snapshot")
}

#[cfg(unix)]
fn snapshot_metadata(path: &Path) -> std::io::Result<SnapshotMetadata> {
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = fs::symlink_metadata(path)?;
    let file_type = metadata.file_type();
    let kind = if file_type.is_file() {
        SnapshotEntryKind::Regular
    } else if file_type.is_dir() {
        SnapshotEntryKind::Directory
    } else {
        SnapshotEntryKind::Other
    };
    Ok(SnapshotMetadata {
        kind,
        permissions: metadata.permissions().mode() & 0o777,
    })
}

#[cfg(unix)]
fn walk_snapshot(path: &Path, entries: &mut Vec<SnapshotWalkEntry>) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;

    let metadata = snapshot_metadata(path)?;
    entries.push(SnapshotWalkEntry {
        path: path.to_path_buf(),
        metadata,
    });
    if !metadata.is_directory() {
        return Ok(());
    }
    let mut children = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by(|left, right| {
        left.file_name()
            .as_bytes()
            .cmp(right.file_name().as_bytes())
    });
    for child in children {
        walk_snapshot(&child.path(), entries)?;
    }
    Ok(())
}

#[cfg(unix)]
fn path_byte_length(path: &Path) -> usize {
    use std::os::unix::ffi::OsStrExt as _;

    path.as_os_str().as_bytes().len()
}

#[cfg(not(unix))]
fn path_byte_length(path: &Path) -> usize {
    path.to_string_lossy().len()
}

#[cfg(not(unix))]
fn snapshot_platform_error() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "frozen Theme Check snapshots are unsupported on this platform",
    )
}

pub fn read_deploy_baseline_with_runner<Runner: PushGitRunner>(
    connected_root: &Path,
    commit: &str,
    context: &PushProcessContext,
    runner: &mut Runner,
) -> Result<FrozenTree, ThemeCheckError> {
    if !canonical_sha(commit) {
        return Err(ThemeCheckError::new(
            "baseline-commit",
            "Theme Check baseline requires a frozen full deploy SHA",
        ));
    }

    let roots_output = runner.run(theme_check_git_call(
        connected_root,
        ["ls-tree", "-z", "--name-only", commit],
        PushGitKind::ThemeCheckBaselineRoots,
        context,
    ));
    if let Some(error) = roots_output.error {
        return Err(theme_check_process_error(
            "baseline-roots-process",
            "inspect Theme Check deploy baseline roots",
            error,
        ));
    }
    let mut roots = Vec::<Vec<u8>>::new();
    for raw in roots_output.output.split(|byte| *byte == 0) {
        if raw.is_empty() {
            continue;
        }
        if !ALLOWED_ROOTS
            .iter()
            .any(|allowed| raw == allowed.as_bytes())
        {
            return Err(ThemeCheckError::new(
                "baseline-roots",
                "Theme Check deploy baseline contains an unsupported top-level entry",
            ));
        }
        roots.push(raw.to_vec());
    }
    if roots.is_empty() {
        return Err(ThemeCheckError::new(
            "baseline-roots",
            "Theme Check deploy baseline contains no Shopify theme roots",
        ));
    }
    roots.sort();

    let mut arguments = vec![
        OsString::from("archive"),
        OsString::from("--format=tar"),
        OsString::from(commit),
        OsString::from("--"),
    ];
    for root in roots {
        let root = String::from_utf8(root).expect("allowed theme roots are ASCII");
        arguments.push(OsString::from(root));
    }
    let archive_output = runner.run(PushGitCall {
        root: connected_root.to_path_buf(),
        arguments,
        kind: PushGitKind::ThemeCheckBaselineArchive,
        family: PushGitFamily::StdoutOutput,
        environment: PushGitEnvironment::Parent,
        timeout: None,
        wait_delay: None,
        cwd: None,
        context: context.clone(),
    });
    if let Some(error) = archive_output.error {
        return Err(theme_check_process_error(
            "baseline-archive-process",
            "freeze Theme Check deploy baseline",
            error,
        ));
    }

    let files = read_theme_archive(&archive_output.output)?;
    let root_sha256 = root_hash(&files)
        .map_err(|_| ThemeCheckError::new("baseline-hash", "hash Theme Check deploy baseline"))?;
    Ok(FrozenTree {
        files,
        root_sha256: Some(root_sha256),
    })
}

pub fn freeze_theme_check_ratchet_baseline_with_runner<Runner: PushGitRunner>(
    plan: &Plan,
    context: &PushProcessContext,
    runner: &mut Runner,
) -> Result<ThemeCheckBaselineInput, ThemeCheckError> {
    let frozen = read_deploy_baseline_with_runner(
        Path::new(&plan.connected_root),
        &plan.deploy_ref,
        context,
        runner,
    )?;
    let root_sha256 = required_tree_hash(&frozen, "baseline-hash")?;
    Ok(ThemeCheckBaselineInput {
        files: frozen.files,
        root_sha256,
        commit: plan.deploy_ref.clone(),
    })
}

pub fn read_theme_archive(body: &[u8]) -> Result<Vec<FrozenFile>, ThemeCheckError> {
    let mut archive = tar::Archive::new(Cursor::new(body));
    let entries = archive.entries().map_err(|_| {
        ThemeCheckError::new("baseline-tar", "read Theme Check deploy baseline archive")
    })?;
    let mut files = Vec::new();
    for entry in entries {
        let mut entry = entry.map_err(|_| {
            ThemeCheckError::new("baseline-tar", "read Theme Check deploy baseline archive")
        })?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir()
            || entry_type.is_pax_local_extensions()
            || entry_type.is_pax_global_extensions()
        {
            continue;
        }
        if !entry_type.is_file() {
            return Err(ThemeCheckError::new(
                "baseline-tar-entry",
                "Theme Check deploy baseline contains an unsupported archive entry",
            ));
        }
        let raw_path = entry.path_bytes().into_owned();
        let mut path = String::from_utf8(raw_path).map_err(|_| {
            ThemeCheckError::new(
                "baseline-tar-path",
                "Theme Check deploy baseline contains a non-UTF-8 archive path",
            )
        })?;
        if std::path::MAIN_SEPARATOR != '/' {
            path = path.replace(std::path::MAIN_SEPARATOR, "/");
        }
        let mode = entry.header().mode().map_err(|_| {
            ThemeCheckError::new(
                "baseline-tar-mode",
                "read Theme Check deploy baseline file mode",
            )
        })?;
        let mode = if mode & 0o111 == 0 {
            0o100644
        } else {
            0o100755
        };
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|_| {
            ThemeCheckError::new("baseline-tar-read", "read Theme Check deploy baseline file")
        })?;
        files.push(FrozenFile { path, bytes, mode });
    }
    if files.is_empty() {
        return Err(ThemeCheckError::new(
            "baseline-tar-empty",
            "Theme Check deploy baseline archive is empty",
        ));
    }
    Ok(files)
}

pub fn rewrite_theme_check_command(
    plan: &Plan,
    command: &[String],
    theme_root: &Path,
    config_path: &Path,
    output: ThemeCheckOutput,
) -> Result<Vec<String>, ThemeCheckError> {
    validate_canonical_theme_check_command(plan, command)?;
    let mut rewritten = command.to_vec();
    rewritten[4] = path_string(theme_root);
    rewritten[6] = path_string(config_path);
    rewritten[11] = output.as_str().to_owned();
    Ok(rewritten)
}

pub fn theme_check_process_spec(
    project_root: &Path,
    command: &[String],
    kind: ThemeCheckProcessKind,
) -> Result<ThemeCheckProcessSpec, ThemeCheckError> {
    let valid = match kind {
        ThemeCheckProcessKind::Version => command == ["shopify", "version"],
        ThemeCheckProcessKind::Text | ThemeCheckProcessKind::Json => {
            let output = match kind {
                ThemeCheckProcessKind::Text => "text",
                ThemeCheckProcessKind::Json => "json",
                ThemeCheckProcessKind::Version => unreachable!(),
            };
            command.len() == 12
                && command[0] == "shopify"
                && command[1] == "theme"
                && command[2] == "check"
                && command[3] == "--path"
                && command[5] == "--config"
                && command[7] == "--fail-level"
                && command[8] == "error"
                && command[9] == "--no-color"
                && command[10] == "--output"
                && command[11] == output
        }
    };
    if !valid {
        return Err(ThemeCheckError::new(
            "process-command",
            "Theme Check child command does not match its frozen process family",
        ));
    }
    Ok(ThemeCheckProcessSpec {
        program: OsString::from("shopify"),
        arguments: command[1..].iter().map(OsString::from).collect(),
        working_directory: project_root.to_path_buf(),
        kind,
    })
}

fn theme_check_system_command(spec: &ThemeCheckProcessSpec) -> std::process::Command {
    let mut command = deploy_shopify_command();
    command
        .args(&spec.arguments)
        .current_dir(&spec.working_directory);
    command
}

#[cfg(unix)]
fn run_system_theme_check_combined(
    context: &TargetProcessContext,
    spec: &ThemeCheckProcessSpec,
) -> ThemeCheckProcessOutput {
    use std::io::Read as _;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::{ExitStatus, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};

    use rustix::process::{Pid, Signal, kill_process};

    if context.is_cancelled() {
        return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Cancelled, false);
    }
    let (mut reader, stdout_writer) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(_) => {
            return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Capture, false);
        }
    };
    let stderr_writer = match stdout_writer.try_clone() {
        Ok(writer) => writer,
        Err(_) => {
            return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Capture, false);
        }
    };
    let mut command = theme_check_system_command(spec);
    command
        .stdout(Stdio::from(OwnedFd::from(stdout_writer)))
        .stderr(Stdio::from(OwnedFd::from(stderr_writer)));
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Start, false),
    };
    drop(command);
    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        let _ = child.kill();
        let _ = child.wait();
        return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Start, true);
    };

    let reader = std::thread::spawn(move || {
        let mut captured = Vec::new();
        reader.read_to_end(&mut captured).map(|_| captured)
    });
    enum Event {
        Completed(io::Result<ExitStatus>),
        Cancelled,
    }
    let (events, selected) = mpsc::channel();
    let wait_events = events.clone();
    let waiter = std::thread::spawn(move || {
        let _ = wait_events.send(Event::Completed(child.wait()));
    });
    let completed = Arc::new(AtomicBool::new(false));
    let cancellation_completed = Arc::clone(&completed);
    let cancellation_context = context.clone();
    let cancellation = std::thread::spawn(move || {
        if cancellation_context.wait_for_cancellation(&cancellation_completed) {
            let _ = events.send(Event::Cancelled);
        }
    });

    let first = match selected.recv() {
        Ok(event) => event,
        Err(_) => return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Wait, true),
    };
    let (status, cancelled) = match first {
        Event::Completed(status) => (status, false),
        Event::Cancelled => {
            let _ = kill_process(pid, Signal::KILL);
            let status = loop {
                match selected.recv() {
                    Ok(Event::Completed(status)) => break status,
                    Ok(Event::Cancelled) => {}
                    Err(_) => {
                        return ThemeCheckProcessOutput::failed(
                            ThemeCheckProcessFailure::Wait,
                            true,
                        );
                    }
                }
            };
            (status, true)
        }
    };
    completed.store(true, Ordering::SeqCst);
    context.wake_waiters();
    if waiter.join().is_err() || cancellation.join().is_err() {
        return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Wait, true);
    }
    let output = match reader.join() {
        Ok(Ok(output)) => output,
        Ok(Err(_)) | Err(_) => {
            return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Capture, true);
        }
    };
    if cancelled {
        return ThemeCheckProcessOutput {
            output,
            failure: Some(ThemeCheckProcessFailure::Cancelled),
            started: true,
        };
    }
    match status {
        Ok(status) => ThemeCheckProcessOutput {
            output,
            failure: theme_check_child_status(status).failure(),
            started: true,
        },
        Err(_) => ThemeCheckProcessOutput {
            output,
            failure: Some(ThemeCheckProcessFailure::Wait),
            started: true,
        },
    }
}

#[cfg(not(unix))]
fn run_system_theme_check_combined(
    context: &TargetProcessContext,
    spec: &ThemeCheckProcessSpec,
) -> ThemeCheckProcessOutput {
    if context.is_cancelled() {
        return ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Cancelled, false);
    }
    match theme_check_system_command(spec).output() {
        Ok(output) => {
            let mut captured = output.stdout;
            captured.extend_from_slice(&output.stderr);
            ThemeCheckProcessOutput {
                output: captured,
                failure: theme_check_child_status(output.status).failure(),
                started: true,
            }
        }
        Err(_) => ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Start, false),
    }
}

fn theme_check_child_status(status: std::process::ExitStatus) -> ThemeCheckChildStatus {
    if status.success() {
        ThemeCheckChildStatus::success()
    } else {
        ThemeCheckChildStatus {
            success: false,
            code: status.code().filter(|code| *code > 0),
        }
    }
}

#[cfg(unix)]
fn rustix_process_io_error(error: rustix::io::Errno) -> io::Error {
    io::Error::from_raw_os_error(error.raw_os_error())
}

pub fn validate_canonical_theme_check_command(
    plan: &Plan,
    command: &[String],
) -> Result<(), ThemeCheckError> {
    let expected = [
        "shopify".to_owned(),
        "theme".to_owned(),
        "check".to_owned(),
        "--path".to_owned(),
        plan.dist_root.clone(),
        "--config".to_owned(),
        plan.theme_check_config_path.clone(),
        "--fail-level".to_owned(),
        "error".to_owned(),
        "--no-color".to_owned(),
        "--output".to_owned(),
        "text".to_owned(),
    ];
    if command != expected {
        return Err(ThemeCheckError::new(
            "command-template",
            "Theme Check step must use the canonical deploy command without extra or duplicate flags",
        ));
    }
    Ok(())
}

pub fn freeze_theme_check_inputs_with_runtime<Runtime: ThemeCheckInputRuntime>(
    plan: &Plan,
    command: &[String],
    authority: &ThemeCheckCandidateAuthority,
    runtime: &mut Runtime,
) -> Result<FrozenThemeCheckInputs, ThemeCheckError> {
    validate_canonical_theme_check_command(plan, command)?;
    let candidate = freeze_candidate(plan, authority, runtime)?;
    let config_path = theme_check_config_path(&plan.project_root, command)?;
    let mut config_bytes = runtime.read_config(&config_path)?;
    let mut config_source = ThemeCheckConfigSource::SourceCommit;
    let mut config_source_commit = None;

    if plan.remote_write {
        let default_path = clean_path(&plan.project_root.join(DEFAULT_THEME_CHECK_CONFIG));
        if clean_path(&config_path) == default_path {
            let source_commit = plan
                .source_branch_gate
                .as_ref()
                .and_then(|gate| gate.head.as_deref())
                .filter(|commit| canonical_sha(commit))
                .ok_or_else(|| {
                    ThemeCheckError::new(
                        "config-authority",
                        "Theme Check requires a frozen authoritative source commit",
                    )
                })?;
            let authoritative = runtime.read_authoritative_config(
                &plan.project_root,
                source_commit,
                DEFAULT_THEME_CHECK_CONFIG,
            )?;
            if config_bytes != authoritative {
                return Err(ThemeCheckError::new(
                    "config-authority",
                    "Theme Check config differs from the authoritative source commit",
                ));
            }
            config_bytes = authoritative;
            config_source_commit = Some(source_commit.to_owned());
        } else {
            config_source = ThemeCheckConfigSource::ExplicitToolingPath;
        }
    }

    Ok(FrozenThemeCheckInputs {
        candidate,
        config_path,
        config_sha256: sha256_hex(&config_bytes),
        config_bytes,
        config_source,
        config_source_commit,
    })
}

pub fn verify_theme_check_inputs_stable_with_runtime<Runtime: ThemeCheckInputRuntime>(
    plan: &Plan,
    authority: &ThemeCheckCandidateAuthority,
    frozen: &FrozenThemeCheckInputs,
    runtime: &mut Runtime,
) -> Result<(), ThemeCheckError> {
    match authority {
        ThemeCheckCandidateAuthority::DeployArtifact { .. } => {
            if frozen.candidate.source != ThemeCheckCandidateSource::DeployArtifact
                || !frozen.candidate.commit.is_empty()
            {
                return Err(ThemeCheckError::new(
                    "candidate-drift",
                    "Theme Check candidate authority changed during validation",
                ));
            }
            let after =
                runtime.hash_local_candidate(&plan.project_root, &resolved_dist_root(plan))?;
            if after != frozen.candidate.root_sha256 {
                return Err(ThemeCheckError::new(
                    "candidate-drift",
                    "Theme Check candidate changed during validation",
                ));
            }
        }
        ThemeCheckCandidateAuthority::GovernedDeployCommit {
            deploy_commit,
            context,
            ..
        } => {
            if frozen.candidate.source != ThemeCheckCandidateSource::GovernedDeployCommit
                || frozen.candidate.commit != *deploy_commit
            {
                return Err(ThemeCheckError::new(
                    "candidate-drift",
                    "Theme Check governed candidate authority changed during validation",
                ));
            }
            let binding = binding_options(plan, authority)?;
            runtime.validate_governed_candidate(&binding)?;
            let after = runtime.freeze_deploy_commit(
                Path::new(&plan.connected_root),
                deploy_commit,
                context,
            )?;
            let after_hash = required_tree_hash(&after, "candidate-drift")?;
            if after_hash != frozen.candidate.root_sha256 {
                return Err(ThemeCheckError::new(
                    "candidate-drift",
                    "Theme Check deploy merge tree changed during validation",
                ));
            }
        }
    }

    let config_after = runtime.read_config(&frozen.config_path)?;
    if sha256_hex(&config_after) != frozen.config_sha256 {
        return Err(ThemeCheckError::new(
            "config-drift",
            "Theme Check config changed during validation",
        ));
    }
    Ok(())
}

fn freeze_candidate<Runtime: ThemeCheckInputRuntime>(
    plan: &Plan,
    authority: &ThemeCheckCandidateAuthority,
    runtime: &mut Runtime,
) -> Result<ThemeCheckCandidateInput, ThemeCheckError> {
    match authority {
        ThemeCheckCandidateAuthority::DeployArtifact {
            artifact_root_sha256,
        } => {
            let frozen =
                runtime.freeze_local_candidate(&plan.project_root, &resolved_dist_root(plan))?;
            let root_sha256 = required_tree_hash(&frozen, "candidate-freeze")?;
            if root_sha256 != *artifact_root_sha256 {
                return Err(ThemeCheckError::new(
                    "candidate-authority",
                    "Theme Check candidate hash does not match artifact evidence",
                ));
            }
            Ok(ThemeCheckCandidateInput {
                files: frozen.files,
                root_sha256,
                commit: String::new(),
                source: ThemeCheckCandidateSource::DeployArtifact,
            })
        }
        ThemeCheckCandidateAuthority::GovernedDeployCommit {
            deploy_commit,
            context,
            ..
        } => {
            let binding = binding_options(plan, authority)?;
            runtime.validate_governed_candidate(&binding)?;
            let frozen = runtime.freeze_deploy_commit(
                Path::new(&plan.connected_root),
                deploy_commit,
                context,
            )?;
            let root_sha256 = required_tree_hash(&frozen, "candidate-freeze")?;
            Ok(ThemeCheckCandidateInput {
                files: frozen.files,
                root_sha256,
                commit: deploy_commit.clone(),
                source: ThemeCheckCandidateSource::GovernedDeployCommit,
            })
        }
    }
}

fn binding_options(
    plan: &Plan,
    authority: &ThemeCheckCandidateAuthority,
) -> Result<FrozenDeployBindingOptions, ThemeCheckError> {
    let ThemeCheckCandidateAuthority::GovernedDeployCommit {
        deploy_commit,
        lineage_commit,
        artifact_commit,
        outcome,
        context,
    } = authority
    else {
        return Err(ThemeCheckError::new(
            "candidate-authority",
            "Theme Check governed candidate authority is unavailable",
        ));
    };
    Ok(FrozenDeployBindingOptions {
        connected_root: PathBuf::from(&plan.connected_root),
        deploy_commit: deploy_commit.clone(),
        deploy_ref: plan.deploy_ref.clone(),
        lineage_commit: lineage_commit.clone(),
        artifact_commit: artifact_commit.clone(),
        outcome: *outcome,
        context: context.clone(),
    })
}

fn theme_check_git_call<const COUNT: usize>(
    root: &Path,
    arguments: [&str; COUNT],
    kind: PushGitKind,
    context: &PushProcessContext,
) -> PushGitCall {
    PushGitCall {
        root: root.to_path_buf(),
        arguments: arguments.into_iter().map(OsString::from).collect(),
        kind,
        family: PushGitFamily::StdoutOutput,
        environment: PushGitEnvironment::Parent,
        timeout: None,
        wait_delay: None,
        cwd: None,
        context: context.clone(),
    }
}

fn theme_check_process_error(
    category: &'static str,
    action: &str,
    error: PushProcessError,
) -> ThemeCheckError {
    let detail = match error {
        PushProcessError::Start => "Git process start failed",
        PushProcessError::Exit(Some(code)) if code > 0 => {
            return ThemeCheckError::new(
                category,
                format!("{action}: Git exited with status {code}; inspect local Git and retry"),
            );
        }
        PushProcessError::Exit(_) => "Git terminated without a positive exit status",
        PushProcessError::Wait => "Git process wait failed",
        PushProcessError::Capture => "Git stdout capture failed",
        PushProcessError::TimedOut => "Git process timed out",
        PushProcessError::WaitDelay => "Git process pipes remained open after exit",
        PushProcessError::Cancelled | PushProcessError::CancelledBeforeSpawn => {
            "Git process was cancelled"
        }
    };
    ThemeCheckError::new(
        category,
        format!("{action}: {detail}; inspect local Git and retry"),
    )
}

fn theme_check_config_path(
    project_root: &Path,
    command: &[String],
) -> Result<PathBuf, ThemeCheckError> {
    let Some(index) = command
        .iter()
        .position(|argument| matches!(argument.as_str(), "--config" | "-C"))
    else {
        return Err(ThemeCheckError::new(
            "config-path",
            "Theme Check command is missing --config",
        ));
    };
    let Some(raw) = command.get(index + 1) else {
        return Err(ThemeCheckError::new(
            "config-path",
            "Theme Check command has no --config value",
        ));
    };
    let path = Path::new(raw);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        project_root.join(path)
    };
    Ok(clean_path(&resolved))
}

fn resolved_dist_root(plan: &Plan) -> PathBuf {
    let root = Path::new(&plan.dist_root);
    if root.is_absolute() {
        root.to_path_buf()
    } else {
        clean_path(&plan.project_root.join(root))
    }
}

fn required_tree_hash(
    tree: &FrozenTree,
    category: &'static str,
) -> Result<String, ThemeCheckError> {
    tree.root_sha256.clone().ok_or_else(|| {
        ThemeCheckError::new(
            category,
            "Theme Check candidate contains no Shopify theme files",
        )
    })
}

fn clean_path(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => clean.push(prefix.as_os_str()),
            Component::RootDir => clean.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            Component::Normal(segment) => clean.push(segment),
        }
    }
    if clean.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        clean
    }
}

fn canonical_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut encoded = String::with_capacity(64);
    for byte in digest {
        use fmt::Write as _;
        write!(&mut encoded, "{byte:02x}").expect("writing to String cannot fail");
    }
    encoded
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
