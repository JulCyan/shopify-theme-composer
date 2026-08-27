//! Governed exact-ref deploy push and immediate remote binding verification.

use std::ffi::OsString;
use std::fmt;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::connected::{
    ConnectedGitCall, ConnectedGitFamily, ConnectedGitRunner, ConnectedProcessError,
    ConnectedRemoteIdentity, SystemConnectedGitRunner, inspect_connected_identity_with_runner,
};
use super::lineage::project_safe_theme_path;
use super::sync::{REMOTE_REF_TIMEOUT, SyncGitEnvironment, noninteractive_environment};
use super::unicode15::{is_space, trim_space};

const GIT_EXECUTABLE: &str = "git";
pub const NETWORK_GIT_TIMEOUT: Duration = Duration::from_secs(120);
pub const NETWORK_GIT_WAIT_DELAY: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushGitKind {
    RemoteRef,
    ReadbackFinalRemoteCas,
    Ancestor,
    Delta,
    OriginIdentity,
    ReadbackParents,
    ReadbackFirstParentHistory,
    ThemeCheckBaselineRoots,
    ThemeCheckBaselineArchive,
    Push,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushGitFamily {
    CombinedOutput,
    StdoutOutput,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushGitEnvironment {
    Parent,
    NonInteractive,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushGitCall {
    pub root: PathBuf,
    pub arguments: Vec<OsString>,
    pub kind: PushGitKind,
    pub family: PushGitFamily,
    pub environment: PushGitEnvironment,
    pub timeout: Option<Duration>,
    pub wait_delay: Option<Duration>,
    pub cwd: Option<PathBuf>,
    pub context: PushProcessContext,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushProcessError {
    Start,
    Exit(Option<i32>),
    WrappedExit(Option<i32>),
    Wait,
    Capture,
    TimedOut,
    WaitDelay,
    Cancelled,
    CancelledBeforeSpawn,
}

impl PushProcessError {
    const fn process_category(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Exit(_) | Self::WrappedExit(_) => "nonzero",
            Self::TimedOut => "timeout",
            Self::Cancelled | Self::CancelledBeforeSpawn => "cancelled",
            Self::Wait | Self::Capture | Self::WaitDelay => "io",
        }
    }

    const fn exit_code(self) -> Option<i32> {
        match self {
            Self::Exit(code) | Self::WrappedExit(code) => code,
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct PushProcessContext {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl PushProcessContext {
    pub fn background() -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn cancel(&self) {
        let (state, wake) = &*self.inner;
        *state.lock().expect("push context mutex poisoned") = true;
        wake.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        *self.inner.0.lock().expect("push context mutex poisoned")
    }
}

impl fmt::Debug for PushProcessContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PushProcessContext")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl PartialEq for PushProcessContext {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for PushProcessContext {}

#[derive(Clone, Eq, PartialEq)]
pub struct PushGitOutput {
    pub output: Vec<u8>,
    pub error: Option<PushProcessError>,
}

impl PushGitOutput {
    pub fn success(output: impl Into<Vec<u8>>) -> Self {
        Self {
            output: output.into(),
            error: None,
        }
    }

    pub fn failed(error: PushProcessError, output: impl Into<Vec<u8>>) -> Self {
        Self {
            output: output.into(),
            error: Some(error),
        }
    }
}

impl fmt::Debug for PushGitOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PushGitOutput")
            .field("output", &format_args!("<captured:{}>", self.output.len()))
            .field("error", &self.error)
            .finish()
    }
}

pub trait PushGitRunner {
    fn run(&mut self, call: PushGitCall) -> PushGitOutput;
}

#[derive(Default)]
pub struct SystemPushGitRunner;

impl PushGitRunner for SystemPushGitRunner {
    fn run(&mut self, call: PushGitCall) -> PushGitOutput {
        run_system_git(call)
    }
}

impl PushGitRunner for SystemConnectedGitRunner {
    fn run(&mut self, call: PushGitCall) -> PushGitOutput {
        run_system_git(call)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushOptions {
    pub project_root: PathBuf,
    pub connected_root: PathBuf,
    pub deploy_branch: String,
    pub remote_deploy_ref: String,
    pub deploy_ref: String,
    pub deploy_commit: String,
    pub frozen_identity: ConnectedRemoteIdentity,
    pub command: Vec<OsString>,
    pub context: PushProcessContext,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GovernedPushResult {
    pub summary: String,
    pub evidence: Value,
    pub pushed_ref: Option<String>,
    pub success_report: Option<PushSuccessReport>,
}

impl Default for GovernedPushResult {
    fn default() -> Self {
        Self {
            summary: String::new(),
            evidence: json!({}),
            pushed_ref: None,
            success_report: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PushResultKind {
    Updated,
    UpToDate,
}

impl PushResultKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::UpToDate => "up_to_date",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushSuccessReport {
    pub deploy_commit: String,
    pub deploy_content_changed: bool,
    pub deploy_delta_path_count: usize,
    pub deploy_delta_paths: Vec<String>,
    pub deploy_delta_paths_withheld: bool,
    pub push_result: PushResultKind,
    pub remote_sha: String,
    pub pushed_ref: String,
}

impl PushSuccessReport {
    pub fn evidence(&self) -> Value {
        json!({
            "deploy_commit": self.deploy_commit,
            "deploy_content_changed": self.deploy_content_changed,
            "deploy_delta_path_count": self.deploy_delta_path_count,
            "deploy_delta_paths": self.deploy_delta_paths,
            "deploy_delta_paths_withheld": self.deploy_delta_paths_withheld,
            "post_push_verification_status": "passed",
            "push_command_attempted": true,
            "push_command_status": "succeeded",
            "push_command_succeeded": true,
            "push_result": self.push_result,
            "remote_sha": self.remote_sha,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PushError {
    phase: &'static str,
    process_category: Option<&'static str>,
    context: &'static str,
    discovered_exit_code: Option<i32>,
}

impl PushError {
    fn validation(phase: &'static str, context: &'static str) -> Self {
        Self {
            phase,
            process_category: Some("validation"),
            context,
            discovered_exit_code: None,
        }
    }

    fn process(phase: &'static str, error: PushProcessError, context: &'static str) -> Self {
        Self {
            phase,
            process_category: Some(error.process_category()),
            context,
            discovered_exit_code: error.exit_code(),
        }
    }

    pub const fn phase(&self) -> &'static str {
        self.phase
    }

    pub const fn process_category(&self) -> Option<&'static str> {
        self.process_category
    }

    pub const fn exit_code(&self) -> Option<i32> {
        self.discovered_exit_code
    }
}

impl fmt::Display for PushError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.context)
    }
}

impl std::error::Error for PushError {}

pub fn push_governed_deploy_with_runner<Runner, Validate>(
    options: &PushOptions,
    runner: &mut Runner,
    mut validate_governed_binding: Validate,
) -> (GovernedPushResult, Option<PushError>)
where
    Runner: PushGitRunner,
    Validate: FnMut(&mut Runner) -> Result<(), ()>,
{
    let empty = GovernedPushResult::default();
    let expected_command = exact_push_command(options);
    if !valid_authority(options) || options.command != expected_command {
        return (
            empty,
            Some(PushError::validation(
                "command-binding",
                "governed deploy push command binding is stale or invalid",
            )),
        );
    }

    let remote_expected = if options.remote_deploy_ref.is_empty() {
        options.deploy_ref.as_str()
    } else {
        options.remote_deploy_ref.as_str()
    };
    let remote_before = match remote_ref_sha(
        runner,
        options,
        "remote-preflight",
        "pre-push remote deploy ref inspection failed",
    ) {
        Ok(remote) => remote,
        Err(error) => return (empty, Some(error)),
    };
    if remote_before != remote_expected {
        return (
            empty,
            Some(PushError::validation(
                "remote-preflight",
                "pre-push remote deploy ref moved after workflow freeze",
            )),
        );
    }

    let ancestor = PushGitRunner::run(
        runner,
        local_call(
            options,
            PushGitKind::Ancestor,
            [
                "merge-base",
                "--is-ancestor",
                remote_expected,
                &options.deploy_ref,
            ],
        ),
    );
    if let Some(error) = ancestor.error {
        return (
            empty,
            Some(PushError::process(
                "parent-ancestry",
                error,
                "governed deploy parent ancestry validation failed",
            )),
        );
    }

    if validate_governed_binding(runner).is_err() {
        return (
            empty,
            Some(PushError::validation(
                "governed-binding",
                "governed deploy lineage binding revalidation failed",
            )),
        );
    }

    let delta = PushGitRunner::run(
        runner,
        local_call(
            options,
            PushGitKind::Delta,
            [
                "diff",
                "--no-renames",
                "--name-only",
                "-z",
                remote_expected,
                &options.deploy_commit,
                "--",
            ],
        ),
    );
    if let Some(error) = delta.error {
        return (
            empty,
            Some(PushError::process(
                "deploy-delta",
                error,
                "governed deploy delta inspection failed",
            )),
        );
    }
    let delta = project_delta(&delta.output);

    let current_identity = match inspect_connected_identity_with_runner(
        &options.project_root,
        &options.connected_root,
        &mut ContextualConnectedRunner {
            runner,
            context: options.context.clone(),
        },
    ) {
        Ok(inspection) => inspection.identity,
        Err(error) => {
            let process_category = error.process_category().unwrap_or("validation");
            return (
                empty,
                Some(PushError {
                    phase: "origin-revalidation",
                    process_category: Some(process_category),
                    context: "connected origin identity revalidation failed before push",
                    discovered_exit_code: error.exit_code(),
                }),
            );
        }
    };
    if current_identity != options.frozen_identity {
        return (
            empty,
            Some(PushError::validation(
                "origin-revalidation",
                "connected origin identity changed before push",
            )),
        );
    }

    let push_result = if remote_before == options.deploy_commit {
        PushResultKind::UpToDate
    } else {
        PushResultKind::Updated
    };
    let push = PushGitRunner::run(runner, push_call(options));
    if let Some(error) = push.error {
        if matches!(error, PushProcessError::Exit(_)) {
            return ambiguous_push_result(options, runner, &delta, push_result, error);
        }
        return (
            empty,
            Some(PushError::process(
                "push-command",
                error,
                "governed exact-ref push process failed before a confirmable result",
            )),
        );
    }

    let mut result = GovernedPushResult {
        summary: String::new(),
        evidence: successful_push_prefix(options, &delta, push_result),
        pushed_ref: None,
        success_report: None,
    };
    let remote_after = match remote_ref_sha(
        runner,
        options,
        "post-push-remote-binding",
        "post-push remote deploy ref inspection failed",
    ) {
        Ok(remote) => remote,
        Err(error) => {
            set_post_push_failure(&mut result.evidence, None);
            result.summary = "step push failed during post-push-remote-binding".to_owned();
            return (result, Some(error));
        }
    };
    if remote_after != options.deploy_commit {
        set_post_push_failure(&mut result.evidence, Some(&remote_after));
        result.summary = "step push failed during post-push-remote-binding".to_owned();
        return (
            result,
            Some(PushError::validation(
                "post-push-remote-binding",
                "post-push remote deploy ref does not match the governed commit",
            )),
        );
    }
    result.summary = "Deploy branch push and post-push remote-ref verification passed".to_owned();
    let pushed_ref = format!("origin/{}", options.deploy_branch);
    let success_report = PushSuccessReport {
        deploy_commit: options.deploy_commit.clone(),
        deploy_content_changed: delta.raw_count > 0,
        deploy_delta_path_count: delta.raw_count,
        deploy_delta_paths: delta.safe_paths.clone(),
        deploy_delta_paths_withheld: delta.withheld,
        push_result,
        remote_sha: remote_after,
        pushed_ref: pushed_ref.clone(),
    };
    result.pushed_ref = Some(pushed_ref);
    result.evidence = success_report.evidence();
    result.success_report = Some(success_report);
    (result, None)
}

fn ambiguous_push_result<Runner: PushGitRunner>(
    options: &PushOptions,
    runner: &mut Runner,
    delta: &DeltaProjection,
    push_result: PushResultKind,
    process_error: PushProcessError,
) -> (GovernedPushResult, Option<PushError>) {
    let mut result = GovernedPushResult {
        summary: "step push failed during push-command".to_owned(),
        evidence: ambiguous_push_prefix(options, delta, push_result),
        pushed_ref: None,
        success_report: None,
    };
    let mut readback_options = options.clone();
    readback_options.context = PushProcessContext::background();
    let readback = remote_ref_sha(
        runner,
        &readback_options,
        "push-command",
        "ambiguous push remote binding readback failed",
    );
    match readback {
        Ok(remote_sha) if remote_sha == options.deploy_commit => {
            result.evidence["remote_binding_status"] = json!("deploy_merge_confirmed");
            result.evidence["remote_sha"] = json!(remote_sha);
            result.pushed_ref = Some(format!("origin/{}", options.deploy_branch));
        }
        Ok(remote_sha) => {
            result.evidence["remote_binding_status"] = json!("deploy_merge_not_confirmed");
            result.evidence["remote_sha"] = json!(remote_sha);
        }
        Err(_) => {
            result.evidence["remote_binding_status"] = json!("readback_failed");
        }
    }
    (
        result,
        Some(PushError::process(
            "push-command",
            process_error,
            "governed exact-ref push outcome is ambiguous after child exit",
        )),
    )
}

struct ContextualConnectedRunner<'a, Runner> {
    runner: &'a mut Runner,
    context: PushProcessContext,
}

impl<Runner: PushGitRunner> ConnectedGitRunner for ContextualConnectedRunner<'_, Runner> {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        let family = match call.family {
            ConnectedGitFamily::CombinedOutput => PushGitFamily::CombinedOutput,
            ConnectedGitFamily::StdoutOutput => PushGitFamily::StdoutOutput,
        };
        let output = self.runner.run(PushGitCall {
            root: call.root,
            arguments: call.arguments,
            kind: PushGitKind::OriginIdentity,
            family,
            environment: PushGitEnvironment::Parent,
            timeout: None,
            wait_delay: None,
            cwd: None,
            context: self.context.clone(),
        });
        match output.error {
            None => Ok(output.output),
            Some(error) => Err(match error {
                PushProcessError::Start => ConnectedProcessError::Start,
                PushProcessError::Exit(code) | PushProcessError::WrappedExit(code) => {
                    ConnectedProcessError::Exit(code)
                }
                PushProcessError::Wait => ConnectedProcessError::Wait,
                PushProcessError::Capture => ConnectedProcessError::Capture,
                PushProcessError::TimedOut => ConnectedProcessError::TimedOut,
                PushProcessError::WaitDelay => ConnectedProcessError::WaitDelay,
                PushProcessError::Cancelled => ConnectedProcessError::Cancelled,
                PushProcessError::CancelledBeforeSpawn => {
                    ConnectedProcessError::CancelledBeforeSpawn
                }
            }),
        }
    }
}

fn successful_push_prefix(
    options: &PushOptions,
    delta: &DeltaProjection,
    push_result: PushResultKind,
) -> Value {
    json!({
        "deploy_commit": options.deploy_commit,
        "deploy_content_changed": delta.raw_count > 0,
        "deploy_delta_path_count": delta.raw_count,
        "deploy_delta_paths": delta.safe_paths,
        "deploy_delta_paths_withheld": delta.withheld,
        "post_push_verification_status": "pending",
        "push_command_attempted": true,
        "push_command_status": "succeeded",
        "push_command_succeeded": true,
        "push_result": push_result.as_str(),
    })
}

fn ambiguous_push_prefix(
    options: &PushOptions,
    delta: &DeltaProjection,
    push_result: PushResultKind,
) -> Value {
    json!({
        "deploy_commit": options.deploy_commit,
        "deploy_content_changed": delta.raw_count > 0,
        "deploy_delta_path_count": delta.raw_count,
        "deploy_delta_paths": delta.safe_paths,
        "deploy_delta_paths_withheld": delta.withheld,
        "post_push_verification_stage": "push-command-outcome",
        "post_push_verification_status": "incomplete",
        "push_command_attempted": true,
        "push_command_status": "ambiguous",
        "push_command_succeeded": false,
        "push_result": push_result.as_str(),
        "remote_binding_readback_attempted": true,
    })
}

fn set_post_push_failure(evidence: &mut Value, remote_sha: Option<&str>) {
    evidence["post_push_verification_status"] = json!("failed");
    evidence["post_push_verification_stage"] = json!("remote-binding");
    if let Some(remote_sha) = remote_sha {
        evidence["remote_sha"] = json!(remote_sha);
    }
}

fn valid_authority(options: &PushOptions) -> bool {
    canonical_sha(&options.deploy_commit)
        && canonical_sha(&options.deploy_ref)
        && (options.remote_deploy_ref.is_empty() || canonical_sha(&options.remote_deploy_ref))
        && !options.deploy_branch.is_empty()
        && !options.connected_root.as_os_str().is_empty()
}

fn exact_push_command(options: &PushOptions) -> Vec<OsString> {
    [
        OsString::from(GIT_EXECUTABLE),
        OsString::from("-C"),
        options.connected_root.as_os_str().to_owned(),
        OsString::from("push"),
        OsString::from("origin"),
        OsString::from(format!(
            "{}:refs/heads/{}",
            options.deploy_commit, options.deploy_branch
        )),
    ]
    .into_iter()
    .collect()
}

fn local_call<const COUNT: usize>(
    options: &PushOptions,
    kind: PushGitKind,
    arguments: [&str; COUNT],
) -> PushGitCall {
    PushGitCall {
        root: options.connected_root.clone(),
        arguments: arguments.into_iter().map(OsString::from).collect(),
        kind,
        family: PushGitFamily::CombinedOutput,
        environment: PushGitEnvironment::Parent,
        timeout: None,
        wait_delay: None,
        cwd: None,
        context: options.context.clone(),
    }
}

fn push_call(options: &PushOptions) -> PushGitCall {
    PushGitCall {
        root: options.connected_root.clone(),
        arguments: [
            OsString::from("push"),
            OsString::from("origin"),
            OsString::from(format!(
                "{}:refs/heads/{}",
                options.deploy_commit, options.deploy_branch
            )),
        ]
        .into_iter()
        .collect(),
        kind: PushGitKind::Push,
        family: PushGitFamily::CombinedOutput,
        environment: PushGitEnvironment::NonInteractive,
        timeout: Some(NETWORK_GIT_TIMEOUT),
        wait_delay: Some(NETWORK_GIT_WAIT_DELAY),
        cwd: Some(options.project_root.clone()),
        context: options.context.clone(),
    }
}

fn remote_ref_sha<Runner: PushGitRunner>(
    runner: &mut Runner,
    options: &PushOptions,
    phase: &'static str,
    context: &'static str,
) -> Result<String, PushError> {
    let exact_ref = format!("refs/heads/{}", options.deploy_branch);
    let output = runner.run(PushGitCall {
        root: options.connected_root.clone(),
        arguments: [
            OsString::from("ls-remote"),
            OsString::from("--refs"),
            OsString::from("origin"),
            OsString::from(&exact_ref),
        ]
        .into_iter()
        .collect(),
        kind: PushGitKind::RemoteRef,
        family: PushGitFamily::StdoutOutput,
        environment: PushGitEnvironment::NonInteractive,
        timeout: Some(REMOTE_REF_TIMEOUT),
        wait_delay: Some(NETWORK_GIT_WAIT_DELAY),
        cwd: None,
        context: options.context.clone(),
    });
    if let Some(error) = output.error {
        return Err(PushError::process(phase, error, context));
    }
    parse_remote_ref(&output.output, &exact_ref)
        .ok_or_else(|| PushError::validation(phase, context))
}

pub(crate) fn parse_remote_ref(output: &[u8], exact_ref: &str) -> Option<String> {
    let decoded = go_lossy_utf8(output);
    let trimmed = trim_space(&decoded);
    let mut lines = trimmed.split('\n');
    let line = lines.next()?;
    if line.is_empty() || lines.next().is_some() {
        return None;
    }
    let fields = unicode_fields(line);
    if fields.len() != 2 || fields[1] != exact_ref || !canonical_sha(fields[0]) {
        return None;
    }
    Some(fields[0].to_owned())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DeltaProjection {
    raw_count: usize,
    safe_paths: Vec<String>,
    withheld: bool,
}

fn project_delta(output: &[u8]) -> DeltaProjection {
    let raw = output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .collect::<Vec<_>>();
    let mut safe_paths = Vec::new();
    let mut withheld = false;
    for path in &raw {
        let normalized;
        let path = if std::path::MAIN_SEPARATOR == '\\' {
            normalized = path
                .iter()
                .map(|byte| if *byte == b'\\' { b'/' } else { *byte })
                .collect::<Vec<_>>();
            normalized.as_slice()
        } else {
            path
        };
        if let Some(path) = project_safe_theme_path(path) {
            safe_paths.push(path);
        } else {
            withheld = true;
        }
    }
    safe_paths.sort();
    DeltaProjection {
        raw_count: raw.len(),
        safe_paths,
        withheld,
    }
}

fn canonical_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn unicode_fields(value: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut start = None;
    for (index, character) in value.char_indices() {
        if is_space(character) {
            if let Some(field_start) = start.take() {
                fields.push(&value[field_start..index]);
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(field_start) = start {
        fields.push(&value[field_start..]);
    }
    fields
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

fn git_command(call: &PushGitCall) -> Command {
    let mut command = Command::new(GIT_EXECUTABLE);
    command
        .arg("-C")
        .arg(&call.root)
        .args(&call.arguments)
        .stdin(Stdio::null());
    if let Some(cwd) = call.cwd.as_ref() {
        command.current_dir(cwd);
    }
    if call.environment == PushGitEnvironment::NonInteractive {
        let source = std::env::vars_os().collect::<Vec<_>>();
        let environment = noninteractive_environment(&source, SyncGitEnvironment::NonInteractive);
        command.env_clear().envs(environment);
    }
    command
}

#[cfg(unix)]
fn run_system_git(call: PushGitCall) -> PushGitOutput {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    if call.context.is_cancelled() {
        return PushGitOutput::failed(PushProcessError::CancelledBeforeSpawn, Vec::new());
    }
    let (mut reader, stdout_writer) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(_) => return PushGitOutput::failed(PushProcessError::Capture, Vec::new()),
    };
    let control = match reader.try_clone() {
        Ok(stream) => stream,
        Err(_) => return PushGitOutput::failed(PushProcessError::Capture, Vec::new()),
    };
    let stderr_writer = match call.family {
        PushGitFamily::CombinedOutput => match stdout_writer.try_clone() {
            Ok(writer) => Some(writer),
            Err(_) => return PushGitOutput::failed(PushProcessError::Capture, Vec::new()),
        },
        PushGitFamily::StdoutOutput => None,
    };
    let mut command = git_command(&call);
    command.stdout(Stdio::from(OwnedFd::from(stdout_writer)));
    match stderr_writer {
        Some(stderr_writer) => {
            command.stderr(Stdio::from(OwnedFd::from(stderr_writer)));
        }
        None => {
            command.stderr(Stdio::null());
        }
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return PushGitOutput::failed(PushProcessError::Start, Vec::new()),
    };
    drop(command);
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let result = reader.read_to_end(&mut captured).map(|_| captured);
        let _ = sender.send(result);
    });

    let (status, stop) = match wait_for_child(&mut child, call.timeout, &call.context) {
        Ok(value) => value,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let captured = receive_capture(receiver, &control, call.wait_delay).unwrap_or_default();
            return PushGitOutput::failed(error, captured);
        }
    };
    let captured = receive_capture(receiver, &control, call.wait_delay);
    if call.kind == PushGitKind::Push && !status.success() {
        return PushGitOutput::failed(
            PushProcessError::Exit(Some(status.code().unwrap_or(-1))),
            captured.unwrap_or_default(),
        );
    }
    let captured = match captured {
        Ok(bytes) => bytes,
        Err(error) => return PushGitOutput::failed(error, Vec::new()),
    };
    if let Some(stop) = stop {
        let error = match stop {
            ProcessStop::TimedOut => PushProcessError::TimedOut,
            ProcessStop::Cancelled => PushProcessError::Cancelled,
        };
        return PushGitOutput::failed(error, captured);
    }
    if status.success() {
        PushGitOutput::success(captured)
    } else {
        PushGitOutput::failed(
            PushProcessError::Exit(Some(status.code().unwrap_or(-1))),
            captured,
        )
    }
}

#[cfg(unix)]
fn receive_capture(
    receiver: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    control: &std::os::unix::net::UnixStream,
    wait_delay: Option<Duration>,
) -> Result<Vec<u8>, PushProcessError> {
    use std::net::Shutdown;
    use std::sync::mpsc::RecvTimeoutError;

    let received = match wait_delay {
        Some(delay) => match receiver.recv_timeout(delay) {
            Ok(value) => value,
            Err(RecvTimeoutError::Timeout) => {
                let _ = control.shutdown(Shutdown::Both);
                return Err(PushProcessError::WaitDelay);
            }
            Err(RecvTimeoutError::Disconnected) => return Err(PushProcessError::Capture),
        },
        None => receiver.recv().map_err(|_| PushProcessError::Capture)?,
    };
    received.map_err(|_| PushProcessError::Capture)
}

#[cfg(unix)]
fn wait_for_child(
    child: &mut std::process::Child,
    timeout: Option<Duration>,
    context: &PushProcessContext,
) -> Result<(std::process::ExitStatus, Option<ProcessStop>), PushProcessError> {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Instant;

    use rustix::process::{Pid, Signal, kill_process};

    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(PushProcessError::Start);
    };
    let (completed, watchdog) = mpsc::channel();
    let context = context.clone();
    let timeout_thread = std::thread::spawn(move || {
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        loop {
            if context.is_cancelled() {
                let _ = kill_process(pid, Signal::KILL);
                return Some(ProcessStop::Cancelled);
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                let _ = kill_process(pid, Signal::KILL);
                return Some(ProcessStop::TimedOut);
            }
            let interval = deadline.map_or(Duration::from_millis(10), |deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(10))
            });
            match watchdog.recv_timeout(interval) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    });
    let status = child.wait().map_err(|_| PushProcessError::Wait);
    let _ = completed.send(());
    let stop = timeout_thread.join().map_err(|_| PushProcessError::Wait)?;
    status.map(|status| (status, stop))
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProcessStop {
    TimedOut,
    Cancelled,
}

#[cfg(not(unix))]
fn run_system_git(call: PushGitCall) -> PushGitOutput {
    if call.context.is_cancelled() {
        return PushGitOutput::failed(PushProcessError::CancelledBeforeSpawn, Vec::new());
    }
    let family = call.family;
    let mut command = git_command(&call);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = match command.output() {
        Ok(output) => output,
        Err(_) => return PushGitOutput::failed(PushProcessError::Start, Vec::new()),
    };
    let mut captured = output.stdout;
    if family == PushGitFamily::CombinedOutput {
        captured.extend(output.stderr);
    }
    if output.status.success() {
        PushGitOutput::success(captured)
    } else {
        PushGitOutput::failed(
            PushProcessError::Exit(Some(output.status.code().unwrap_or(-1))),
            captured,
        )
    }
}
