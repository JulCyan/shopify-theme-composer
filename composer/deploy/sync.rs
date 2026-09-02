//! Native connected deploy-branch synchronization contracts.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::connected::SystemConnectedGitRunner;
use super::unicode15::{equal_fold_ascii_key, simple_upper, trim_space};

const GIT_EXECUTABLE: &str = "git";

pub const NETWORK_GIT_TIMEOUT: Duration = Duration::from_secs(120);
pub const NETWORK_GIT_WAIT_DELAY: Duration = Duration::from_millis(250);
pub const REMOTE_REF_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncGitFamily {
    CombinedOutput,
    StdoutOutput,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncGitEnvironment {
    Parent,
    NonInteractive,
    NonInteractiveMerge,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncGitCall {
    pub root: PathBuf,
    pub arguments: Vec<OsString>,
    pub family: SyncGitFamily,
    pub environment: SyncGitEnvironment,
    pub timeout: Option<Duration>,
    pub wait_delay: Option<Duration>,
    pub context: SyncProcessContext,
}

#[derive(Clone)]
pub struct SyncProcessContext {
    cancelled: Arc<AtomicBool>,
}

impl SyncProcessContext {
    pub fn background() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

impl fmt::Debug for SyncProcessContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SyncProcessContext")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl PartialEq for SyncProcessContext {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cancelled, &other.cancelled)
    }
}

impl Eq for SyncProcessContext {}

impl Default for SyncProcessContext {
    fn default() -> Self {
        Self::background()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncProcessError {
    Start,
    Exit(Option<i32>),
    Wait,
    Capture,
    TimedOut,
    WaitDelay,
    Cancelled,
    CancelledBeforeSpawn,
}

impl SyncProcessError {
    pub const fn exit_code(self) -> Option<i32> {
        match self {
            Self::Exit(Some(code)) if code > 0 => Some(code),
            _ => None,
        }
    }

    const fn process_category(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Exit(_) => "nonzero",
            Self::TimedOut => "timeout",
            Self::Cancelled | Self::CancelledBeforeSpawn => "cancelled",
            Self::Wait | Self::Capture | Self::WaitDelay => "io",
        }
    }

    fn safe_message(self) -> String {
        match self {
            Self::Start => "sync-git-start-failed: unable to start Git; verify local Git and retry"
                .to_owned(),
            Self::Exit(Some(code)) if code > 0 => format!(
                "sync-git-exit: Git exited with status {code}; inspect the recorded step evidence and retry"
            ),
            Self::Exit(_) => "sync-git-exit: Git terminated without a positive exit status; inspect the recorded step evidence and retry".to_owned(),
            Self::Wait => "sync-git-wait-failed: unable to reap Git; verify local Git and retry"
                .to_owned(),
            Self::Capture => {
                "sync-git-capture-failed: unable to capture Git output; retry the operation"
                    .to_owned()
            }
            Self::TimedOut => {
                "sync-git-timeout: Git exceeded its bounded command timeout; retry after checking network access".to_owned()
            }
            Self::WaitDelay => {
                "sync-git-wait-delay: Git output pipes remained open after the child exited; retry after checking descendant processes".to_owned()
            }
            Self::Cancelled | Self::CancelledBeforeSpawn => {
                "sync-git-cancelled: Git was cancelled by the caller; retry when ready".to_owned()
            }
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct SyncGitOutput {
    pub output: Vec<u8>,
    pub error: Option<SyncProcessError>,
}

impl SyncGitOutput {
    pub fn success(output: impl Into<Vec<u8>>) -> Self {
        Self {
            output: output.into(),
            error: None,
        }
    }

    pub fn failed(error: SyncProcessError, output: impl Into<Vec<u8>>) -> Self {
        Self {
            output: output.into(),
            error: Some(error),
        }
    }
}

impl fmt::Debug for SyncGitOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SyncGitOutput")
            .field("output", &format_args!("<captured:{}>", self.output.len()))
            .field("error", &self.error)
            .finish()
    }
}

pub trait SyncGitRunner {
    fn run(&mut self, call: SyncGitCall) -> SyncGitOutput;
}

impl SyncGitRunner for SystemConnectedGitRunner {
    fn run(&mut self, call: SyncGitCall) -> SyncGitOutput {
        run_system_git(call)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BranchSyncError {
    phase: &'static str,
    process_category: Option<&'static str>,
    context: String,
    discovered_exit_code: Option<i32>,
}

impl BranchSyncError {
    fn validation(phase: &'static str, context: impl Into<String>) -> Self {
        Self {
            phase,
            process_category: Some("validation"),
            context: context.into(),
            discovered_exit_code: None,
        }
    }

    fn decode(phase: &'static str, context: impl Into<String>) -> Self {
        Self {
            phase,
            process_category: Some("decode"),
            context: context.into(),
            discovered_exit_code: None,
        }
    }

    fn process(phase: &'static str, action: &str, output: &SyncGitOutput) -> Self {
        let error = output
            .error
            .expect("process error construction requires a failed output");
        Self {
            phase,
            process_category: Some(error.process_category()),
            context: format!("{action}: {}", error.safe_message()),
            discovered_exit_code: error.exit_code(),
        }
    }

    fn wrap(context: impl Into<String>, cause: &Self) -> Self {
        Self {
            phase: cause.phase,
            process_category: cause.process_category,
            context: format!("{}: {}", context.into(), cause.context),
            discovered_exit_code: cause.discovered_exit_code,
        }
    }

    fn process_context(
        phase: &'static str,
        context: impl Into<String>,
        process: SyncProcessError,
    ) -> Self {
        Self {
            phase,
            process_category: Some(process.process_category()),
            context: context.into(),
            discovered_exit_code: process.exit_code(),
        }
    }

    pub const fn exit_code(&self) -> i32 {
        match self.discovered_exit_code {
            Some(code) => code,
            None => 1,
        }
    }

    pub const fn phase(&self) -> &'static str {
        self.phase
    }
}

impl fmt::Display for BranchSyncError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for BranchSyncError {}

#[derive(Clone, Default, PartialEq)]
pub struct BranchSyncResult {
    pub summary: String,
    pub evidence: Value,
    pub connected_head_before: String,
    pub remote_deploy_ref: String,
    pub deploy_ref: String,
    pub network_child_attempted: bool,
    pub commit_availability_fetch_attempted: bool,
}

impl fmt::Debug for BranchSyncResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BranchSyncResult")
            .field("summary", &self.summary)
            .field("evidence", &self.evidence)
            .field(
                "connected_head_before",
                &safe_sha_projection(&self.connected_head_before),
            )
            .field(
                "remote_deploy_ref",
                &safe_sha_projection(&self.remote_deploy_ref),
            )
            .field("deploy_ref", &safe_sha_projection(&self.deploy_ref))
            .field("network_child_attempted", &self.network_child_attempted)
            .field(
                "commit_availability_fetch_attempted",
                &self.commit_availability_fetch_attempted,
            )
            .finish()
    }
}

pub fn synchronize_connected_branch(
    root: &Path,
    branch: &str,
) -> (BranchSyncResult, Option<BranchSyncError>) {
    synchronize_connected_branch_with_runner(root, branch, &mut SystemConnectedGitRunner)
}

pub fn synchronize_connected_branch_with_runner<Runner: SyncGitRunner>(
    root: &Path,
    branch: &str,
    runner: &mut Runner,
) -> (BranchSyncResult, Option<BranchSyncError>) {
    let context = SyncProcessContext::background();
    synchronize_connected_branch_with_runner_and_context(root, branch, &context, runner)
}

pub fn synchronize_connected_branch_with_runner_and_context<Runner: SyncGitRunner>(
    root: &Path,
    branch: &str,
    context: &SyncProcessContext,
    runner: &mut Runner,
) -> (BranchSyncResult, Option<BranchSyncError>) {
    let mut result = BranchSyncResult {
        evidence: Value::Object(Map::new()),
        ..BranchSyncResult::default()
    };

    let local_head = match observe_trimmed(
        runner,
        local_call(context, root, ["rev-parse", "HEAD"]),
        "local-head",
        "freeze connected deploy head before pull",
    ) {
        Ok(value) => value,
        Err(error) => return fail(result, error),
    };
    result.connected_head_before.clone_from(&local_head);

    result.network_child_attempted = true;
    let pull = runner.run(network_call(
        context,
        root,
        ["pull", "--no-rebase", "--no-edit", "origin", branch],
        SyncGitEnvironment::NonInteractiveMerge,
    ));
    let pull_error = pull.error;

    let remote_head = match observe_trimmed(
        runner,
        local_call(context, root, ["rev-parse", &format!("origin/{branch}")]),
        "remote-head-after-pull",
        "inspect connected remote deploy head after pull",
    ) {
        Ok(value) => value,
        Err(error) => {
            set_pull_evidence(
                &mut result,
                &local_head,
                "",
                pull_error.is_none(),
                false,
                root,
                branch,
            );
            return fail(
                result,
                BranchSyncError::wrap("resolve connected remote deploy head after pull", &error),
            );
        }
    };
    result.remote_deploy_ref.clone_from(&remote_head);
    set_pull_evidence(
        &mut result,
        &local_head,
        &remote_head,
        pull_error.is_none(),
        true,
        root,
        branch,
    );

    if let Some(pull_error) = pull_error {
        let conflicts_output = runner.run(local_call(
            context,
            root,
            ["diff", "--name-only", "--diff-filter=U", "-z"],
        ));
        if let Some(conflict_process) = conflicts_output.error {
            let mut error = BranchSyncError::process_context(
                "conflict-inspection",
                "native connected deploy pull failed and conflict inspection failed; inspect the connected repository and resolve it manually",
                conflict_process,
            );
            error.discovered_exit_code = pull_error.exit_code().or(error.discovered_exit_code);
            return fail(result, error);
        }
        let (conflicts, conflicts_withheld, has_conflicts) =
            canonical_conflict_paths(&conflicts_output.output);
        evidence_mut(&mut result).insert("conflict_paths".to_owned(), json!(conflicts));
        evidence_mut(&mut result).insert(
            "conflict_paths_withheld".to_owned(),
            json!(conflicts_withheld),
        );
        if has_conflicts {
            let abort_command = vec![
                "git".to_owned(),
                "-C".to_owned(),
                root.to_string_lossy().into_owned(),
                "merge".to_owned(),
                "--abort".to_owned(),
            ];
            evidence_mut(&mut result)
                .insert("recovery_abort_command".to_owned(), json!(abort_command));
            return fail(
                result,
                BranchSyncError::process_context(
                    "pull",
                    "native connected deploy pull stopped on conflicts; resolve and commit manually, or use the recorded recovery command; backfill/build/push did not continue",
                    pull_error,
                ),
            );
        }
        return fail(
            result,
            BranchSyncError::process_context(
                "pull",
                "native connected deploy pull failed; inspect the connected repository and retry",
                pull_error,
            ),
        );
    }

    let merged_head = match observe_trimmed(
        runner,
        local_call(context, root, ["rev-parse", "HEAD"]),
        "merged-head",
        "freeze connected deploy head after pull",
    ) {
        Ok(value) => value,
        Err(error) => return fail(result, error),
    };
    result.deploy_ref.clone_from(&merged_head);
    evidence_mut(&mut result).insert(
        "connected_head_after_pull".to_owned(),
        json!(safe_sha_projection(&merged_head)),
    );

    if !canonical_sha(&local_head) || !canonical_sha(&remote_head) || !canonical_sha(&merged_head) {
        return fail(
            result,
            BranchSyncError::validation(
                "identity-validation",
                "noncanonical-git-identity: connected sync returned a noncanonical commit identity; inspect repository state and retry",
            ),
        );
    }

    if let Err(error) = require_ancestor(
        runner,
        context,
        root,
        &local_head,
        &merged_head,
        "local-ancestry",
    ) {
        return fail(
            result,
            BranchSyncError::wrap(
                "connected pull result is not a descendant of local L0",
                &error,
            ),
        );
    }
    if let Err(error) = require_ancestor(
        runner,
        context,
        root,
        &remote_head,
        &merged_head,
        "remote-ancestry",
    ) {
        return fail(
            result,
            BranchSyncError::wrap(
                "connected pull result is not a descendant of remote D0",
                &error,
            ),
        );
    }
    if let Err(error) = validate_ready(runner, context, root, branch, "connected-readiness") {
        evidence_mut(&mut result).insert("post_pull_validation".to_owned(), json!("failed"));
        return fail(
            result,
            BranchSyncError::wrap("connected root changed during native pull after M0", &error),
        );
    }
    evidence_mut(&mut result).insert("post_pull_validation".to_owned(), json!("passed"));

    let sync_mode = match () {
        () if local_head == remote_head && merged_head == remote_head => "up-to-date",
        () if merged_head == remote_head => "fast-forward",
        () if merged_head == local_head => "local-ahead",
        () => "merge",
    };
    evidence_mut(&mut result).insert("sync_mode".to_owned(), json!(sync_mode));
    result.summary = format!("Connected deploy branch synchronization completed ({sync_mode})");
    (result, None)
}

pub fn synchronize_deploy_branch_with_runner<Runner: SyncGitRunner>(
    source_root: &Path,
    connected_root: &Path,
    branch: &str,
    runner: &mut Runner,
) -> (BranchSyncResult, Option<BranchSyncError>) {
    let context = SyncProcessContext::background();
    synchronize_deploy_branch_with_runner_and_context(
        source_root,
        connected_root,
        branch,
        &context,
        runner,
    )
}

pub fn synchronize_deploy_branch_with_runner_and_context<Runner: SyncGitRunner>(
    source_root: &Path,
    connected_root: &Path,
    branch: &str,
    context: &SyncProcessContext,
    runner: &mut Runner,
) -> (BranchSyncResult, Option<BranchSyncError>) {
    let (mut result, local_error) = synchronize_connected_branch_with_runner_and_context(
        connected_root,
        branch,
        context,
        runner,
    );
    if local_error.is_some() {
        return (result, local_error);
    }
    let successful_summary = std::mem::take(&mut result.summary);

    let refspec = format!("refs/heads/{branch}:refs/remotes/origin/{branch}");
    let source_fetch = runner.run(network_call(
        context,
        source_root,
        [
            OsString::from("fetch"),
            OsString::from("origin"),
            OsString::from(refspec),
        ],
        SyncGitEnvironment::NonInteractive,
    ));
    if source_fetch.error.is_some() {
        evidence_mut(&mut result).insert("source_fetch_status".to_owned(), json!("failed"));
        return fail(
            result,
            BranchSyncError::process(
                "source-fetch",
                "source root git fetch failed; verify origin access and retry",
                &source_fetch,
            ),
        );
    }
    evidence_mut(&mut result).insert("source_fetch_status".to_owned(), json!("succeeded"));

    let source_remote = match observe_trimmed(
        runner,
        local_call(
            context,
            source_root,
            ["rev-parse", &format!("origin/{branch}")],
        ),
        "source-remote-head",
        "inspect fetched source deploy ref",
    ) {
        Ok(value) => value,
        Err(error) => return fail(result, error),
    };
    evidence_mut(&mut result).insert(
        "source_remote_head".to_owned(),
        json!(safe_sha_projection(&source_remote)),
    );
    if !canonical_sha(&source_remote) {
        return fail(
            result,
            BranchSyncError::validation(
                "source-remote-head",
                "noncanonical-git-identity: fetched source deploy ref is not canonical; inspect origin and retry",
            ),
        );
    }
    if source_remote != result.remote_deploy_ref {
        let error = BranchSyncError::validation(
            "source-remote-head",
            format!(
                "remote deploy ref moved after connected pull: connected_D0={} source_D0={source_remote}",
                result.remote_deploy_ref
            ),
        );
        return fail(result, error);
    }

    let availability = ensure_commit_available(
        runner,
        context,
        source_root,
        connected_root,
        &result.deploy_ref,
    );
    result.commit_availability_fetch_attempted = availability.fetch_attempted;
    if let Some(error) = availability.error {
        return fail(
            result,
            BranchSyncError::wrap(
                "make merged connected head available to source workflow",
                &error,
            ),
        );
    }

    let remote_now = match remote_ref_sha(runner, context, source_root, branch) {
        Ok(value) => value,
        Err(error) => {
            return fail(
                result,
                BranchSyncError::wrap("revalidate remote deploy ref after connected pull", &error),
            );
        }
    };
    evidence_mut(&mut result).insert("remote_cas_head".to_owned(), json!(remote_now));
    if remote_now != result.remote_deploy_ref {
        let error = BranchSyncError::validation(
            "final-remote-cas",
            format!(
                "remote deploy ref moved after connected pull: frozen_D0={} remote={remote_now}",
                result.remote_deploy_ref
            ),
        );
        return fail(result, error);
    }

    result.summary = successful_summary;
    (result, None)
}

struct CommitAvailabilityResult {
    fetch_attempted: bool,
    error: Option<BranchSyncError>,
}

fn ensure_commit_available<Runner: SyncGitRunner>(
    runner: &mut Runner,
    context: &SyncProcessContext,
    target_root: &Path,
    source_root: &Path,
    commit: &str,
) -> CommitAvailabilityResult {
    let commit_object = format!("{commit}^{{commit}}");
    let available = runner.run(local_call(
        context,
        target_root,
        [
            OsString::from("cat-file"),
            OsString::from("-e"),
            OsString::from(&commit_object),
        ],
    ));
    if available.error.is_none() {
        return CommitAvailabilityResult {
            fetch_attempted: false,
            error: None,
        };
    }

    let transfer = runner.run(local_call(
        context,
        target_root,
        [
            OsString::from("fetch"),
            OsString::from("--no-tags"),
            OsString::from("--no-write-fetch-head"),
            source_root.as_os_str().to_os_string(),
            OsString::from(commit),
        ],
    ));
    if transfer.error.is_some() {
        let cause = BranchSyncError::process(
            "commit-availability",
            "fetch merged commit from connected root failed; inspect both repositories and retry",
            &transfer,
        );
        return CommitAvailabilityResult {
            fetch_attempted: true,
            error: Some(cause),
        };
    }

    let verify = runner.run(local_call(
        context,
        target_root,
        [
            OsString::from("cat-file"),
            OsString::from("-e"),
            OsString::from(commit_object),
        ],
    ));
    if verify.error.is_some() {
        let cause = BranchSyncError::process(
            "commit-availability",
            "verify fetched merged commit failed; inspect both repositories and retry",
            &verify,
        );
        return CommitAvailabilityResult {
            fetch_attempted: true,
            error: Some(cause),
        };
    }
    CommitAvailabilityResult {
        fetch_attempted: true,
        error: None,
    }
}

fn remote_ref_sha<Runner: SyncGitRunner>(
    runner: &mut Runner,
    context: &SyncProcessContext,
    root: &Path,
    branch: &str,
) -> Result<String, BranchSyncError> {
    remote_ref_sha_with_timeout_nanos_and_context(
        runner,
        context,
        root,
        branch,
        i64::try_from(REMOTE_REF_TIMEOUT.as_nanos()).expect("15 seconds fits in i64 nanoseconds"),
    )
}

#[cfg(test)]
fn remote_ref_sha_with_timeout_nanos<Runner: SyncGitRunner>(
    runner: &mut Runner,
    root: &Path,
    branch: &str,
    timeout_nanos: i64,
) -> Result<String, BranchSyncError> {
    let context = SyncProcessContext::background();
    remote_ref_sha_with_timeout_nanos_and_context(runner, &context, root, branch, timeout_nanos)
}

fn remote_ref_sha_with_timeout_nanos_and_context<Runner: SyncGitRunner>(
    runner: &mut Runner,
    context: &SyncProcessContext,
    root: &Path,
    branch: &str,
    timeout_nanos: i64,
) -> Result<String, BranchSyncError> {
    if timeout_nanos <= 0 {
        return Err(BranchSyncError::validation(
            "final-remote-cas",
            "remote ref command timeout must be positive",
        ));
    }
    let timeout = Duration::from_nanos(
        u64::try_from(timeout_nanos).expect("positive i64 nanoseconds fit in u64"),
    );
    let exact_ref = format!("refs/heads/{branch}");
    let output = runner.run(SyncGitCall {
        root: root.to_path_buf(),
        arguments: [
            OsString::from("ls-remote"),
            OsString::from("--refs"),
            OsString::from("origin"),
            OsString::from(&exact_ref),
        ]
        .into_iter()
        .collect(),
        family: SyncGitFamily::StdoutOutput,
        environment: SyncGitEnvironment::NonInteractive,
        timeout: Some(timeout),
        wait_delay: Some(NETWORK_GIT_WAIT_DELAY),
        context: context.clone(),
    });
    if output.error.is_some() {
        return Err(BranchSyncError::process(
            "final-remote-cas",
            "read remote deploy ref from origin failed; verify access and retry",
            &output,
        ));
    }
    let trimmed = trimmed_output(&output.output);
    if trimmed.is_empty() {
        return Err(BranchSyncError::validation(
            "final-remote-cas",
            format!("remote deploy ref {exact_ref:?} was not found after push"),
        ));
    }
    let lines = trimmed.split('\n').collect::<Vec<_>>();
    if lines.len() != 1 {
        return Err(BranchSyncError::decode(
            "final-remote-cas",
            format!(
                "remote deploy ref {exact_ref:?} resolved to {} entries, want exactly one",
                lines.len()
            ),
        ));
    }
    let fields = unicode15_fields(lines[0]);
    if fields.len() != 2 || fields[1] != exact_ref || !canonical_sha(fields[0]) {
        return Err(BranchSyncError::decode(
            "final-remote-cas",
            format!("remote deploy ref {exact_ref:?} returned malformed binding"),
        ));
    }
    Ok(fields[0].to_owned())
}

fn set_pull_evidence(
    result: &mut BranchSyncResult,
    local_head: &str,
    remote_head: &str,
    pull_succeeded: bool,
    remote_resolved: bool,
    root: &Path,
    branch: &str,
) {
    let evidence = evidence_mut(result);
    evidence.insert(
        "local_head_before".to_owned(),
        json!(safe_sha_projection(local_head)),
    );
    evidence.insert(
        "remote_head_after_pull".to_owned(),
        json!(safe_sha_projection(remote_head)),
    );
    evidence.insert(
        "pull_command".to_owned(),
        json!([
            "git",
            "-C",
            root.to_string_lossy(),
            "pull",
            "--no-rebase",
            "--no-edit",
            "origin",
            branch
        ]),
    );
    evidence.insert("non_interactive".to_owned(), json!(true));
    evidence.insert(
        "pull_status".to_owned(),
        json!(if pull_succeeded {
            "succeeded"
        } else {
            "failed"
        }),
    );
    evidence.insert(
        "remote_head_status".to_owned(),
        json!(if remote_resolved {
            "resolved"
        } else {
            "failed"
        }),
    );
}

fn evidence_mut(result: &mut BranchSyncResult) -> &mut Map<String, Value> {
    result
        .evidence
        .as_object_mut()
        .expect("branch sync evidence is initialized as an object")
}

fn fail(
    mut result: BranchSyncResult,
    error: BranchSyncError,
) -> (BranchSyncResult, Option<BranchSyncError>) {
    let evidence = evidence_mut(&mut result);
    evidence.insert("failure_phase".to_owned(), json!(error.phase));
    if let Some(category) = error.process_category {
        evidence.insert("process_category".to_owned(), json!(category));
    }
    if let Some(exit_status) = error.discovered_exit_code {
        evidence.insert("exit_status".to_owned(), json!(exit_status));
    }
    result.summary = format!("step deploy-branch-sync failed during {}", error.phase);
    (result, Some(error))
}

fn validate_ready<Runner: SyncGitRunner>(
    runner: &mut Runner,
    context: &SyncProcessContext,
    root: &Path,
    branch: &str,
    phase: &'static str,
) -> Result<(), BranchSyncError> {
    let current = observe_trimmed(
        runner,
        local_call(context, root, ["rev-parse", "--abbrev-ref", "HEAD"]),
        phase,
        "inspect connected root branch",
    )?;
    if current != branch {
        return Err(BranchSyncError::validation(
            phase,
            "connected root branch changed during native pull; inspect the connected repository and retry",
        ));
    }
    let status = observe_trimmed(
        runner,
        local_call(
            context,
            root,
            [
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignored=matching",
            ],
        ),
        phase,
        "inspect connected root status",
    )?;
    if status
        .split('\n')
        .any(|line| !line.is_empty() && !line.starts_with("!! .shopify/"))
    {
        return Err(BranchSyncError::validation(
            phase,
            "connected root changed or became dirty during native pull; preserve local work and retry",
        ));
    }
    Ok(())
}

fn require_ancestor<Runner: SyncGitRunner>(
    runner: &mut Runner,
    context: &SyncProcessContext,
    root: &Path,
    ancestor: &str,
    descendant: &str,
    phase: &'static str,
) -> Result<(), BranchSyncError> {
    let output = runner.run(local_call(
        context,
        root,
        ["merge-base", "--is-ancestor", ancestor, descendant],
    ));
    if output.error.is_none() {
        return Ok(());
    }
    Err(BranchSyncError::process(
        phase,
        "git merge-base ancestry validation failed",
        &output,
    ))
}

fn observe_trimmed<Runner: SyncGitRunner>(
    runner: &mut Runner,
    call: SyncGitCall,
    phase: &'static str,
    action: &str,
) -> Result<String, BranchSyncError> {
    let output = runner.run(call);
    if output.error.is_some() {
        return Err(BranchSyncError::process(phase, action, &output));
    }
    Ok(trimmed_output(&output.output))
}

fn local_call<I, S>(context: &SyncProcessContext, root: &Path, arguments: I) -> SyncGitCall
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    SyncGitCall {
        root: root.to_path_buf(),
        arguments: arguments
            .into_iter()
            .map(|argument| argument.as_ref().to_os_string())
            .collect(),
        family: SyncGitFamily::CombinedOutput,
        environment: SyncGitEnvironment::Parent,
        timeout: None,
        wait_delay: None,
        context: context.clone(),
    }
}

fn network_call<I, S>(
    context: &SyncProcessContext,
    root: &Path,
    arguments: I,
    environment: SyncGitEnvironment,
) -> SyncGitCall
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    SyncGitCall {
        root: root.to_path_buf(),
        arguments: arguments
            .into_iter()
            .map(|argument| argument.as_ref().to_os_string())
            .collect(),
        family: SyncGitFamily::CombinedOutput,
        environment,
        timeout: Some(NETWORK_GIT_TIMEOUT),
        wait_delay: Some(NETWORK_GIT_WAIT_DELAY),
        context: context.clone(),
    }
}

fn canonical_conflict_paths(output: &[u8]) -> (Vec<String>, bool, bool) {
    let mut paths = Vec::new();
    let mut withheld = false;
    let mut has_paths = false;
    for raw in output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        has_paths = true;
        match std::str::from_utf8(raw) {
            Ok(path) if canonical_theme_path(path) => paths.push(path.to_owned()),
            _ => withheld = true,
        }
    }
    paths.sort();
    (paths, withheld, has_paths)
}

fn canonical_theme_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains(['\0', '\n', '\\'])
        || path.ends_with('/')
    {
        return false;
    }
    let segments = path.split('/').collect::<Vec<_>>();
    if segments.len() < 2
        || !matches!(
            segments[0],
            "assets"
                | "blocks"
                | "config"
                | "layout"
                | "locales"
                | "sections"
                | "snippets"
                | "templates"
        )
    {
        return false;
    }
    segments.iter().all(|segment| {
        !segment.is_empty()
            && *segment != "."
            && *segment != ".."
            && !segment.starts_with('.')
            && !matches!(
                segment.to_ascii_lowercase().as_str(),
                "node_modules" | "cache" | "tmp" | "logs" | "log"
            )
    })
}

fn trimmed_output(output: &[u8]) -> String {
    let decoded = go_lossy_utf8(output);
    trim_space(&decoded).to_owned()
}

fn canonical_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn safe_sha_projection(value: &str) -> &str {
    if canonical_sha(value) {
        value
    } else {
        "<unavailable-or-noncanonical>"
    }
}

fn unicode15_fields(value: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut start = None;
    for (index, character) in value.char_indices() {
        if super::unicode15::is_space(character) {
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

fn git_command(call: &SyncGitCall) -> Command {
    let mut command = Command::new(GIT_EXECUTABLE);
    command
        .arg("-C")
        .arg(&call.root)
        .args(&call.arguments)
        .stdin(Stdio::null());
    apply_environment(&mut command, call.environment);
    command
}

fn apply_environment(command: &mut Command, profile: SyncGitEnvironment) {
    if profile == SyncGitEnvironment::Parent {
        return;
    }
    let source = std::env::vars_os().collect::<Vec<_>>();
    let environment = noninteractive_environment(&source, profile);
    command.env_clear();
    command.envs(environment);
}

pub(crate) fn noninteractive_environment(
    source: &[(OsString, OsString)],
    profile: SyncGitEnvironment,
) -> Vec<(OsString, OsString)> {
    let git_askpass = nonempty_environment_value(source, "GIT_ASKPASS")
        .unwrap_or_else(|| OsString::from("/usr/bin/false"));
    let inherited_ssh_askpass = nonempty_environment_value(source, "SSH_ASKPASS");
    let has_ssh_askpass = inherited_ssh_askpass.is_some();
    let ssh_askpass = inherited_ssh_askpass.unwrap_or_else(|| OsString::from("/usr/bin/false"));
    let batch_mode = if has_ssh_askpass { "no" } else { "yes" };
    let askpass_require = if has_ssh_askpass { "force" } else { "never" };
    let git_ssh_command = derive_git_ssh_command(source, batch_mode);
    let mut overrides = vec![
        (OsString::from("GIT_TERMINAL_PROMPT"), OsString::from("0")),
        (OsString::from("GCM_INTERACTIVE"), OsString::from("never")),
        (OsString::from("GIT_ASKPASS"), git_askpass),
        (OsString::from("SSH_ASKPASS"), ssh_askpass),
        (
            OsString::from("SSH_ASKPASS_REQUIRE"),
            OsString::from(askpass_require),
        ),
        (OsString::from("GIT_SSH_COMMAND"), git_ssh_command),
    ];
    if profile == SyncGitEnvironment::NonInteractiveMerge {
        overrides.extend([
            (OsString::from("GIT_MERGE_AUTOEDIT"), OsString::from("no")),
            (OsString::from("GIT_EDITOR"), OsString::from("true")),
            (
                OsString::from("GIT_SEQUENCE_EDITOR"),
                OsString::from("true"),
            ),
        ]);
    }
    let mut environment = Vec::with_capacity(source.len() + overrides.len());
    for (key, value) in source {
        if overrides
            .iter()
            .any(|(override_key, _)| upper_environment_key_matches(key, override_key))
        {
            continue;
        }
        environment.push((key.clone(), value.clone()));
    }
    environment.extend(overrides);
    environment
}

fn nonempty_environment_value(source: &[(OsString, OsString)], key: &str) -> Option<OsString> {
    environment_value(source, key).and_then(|value| {
        let decoded = value.to_string_lossy();
        (!trim_space(&decoded).is_empty()).then(|| value.clone())
    })
}

fn trimmed_environment_value(source: &[(OsString, OsString)], key: &str) -> Option<String> {
    environment_value(source, key).and_then(|value| {
        let decoded = value.to_string_lossy();
        let trimmed = trim_space(&decoded);
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn environment_value<'a>(source: &'a [(OsString, OsString)], key: &str) -> Option<&'a OsString> {
    let expected = key.to_ascii_lowercase();
    source
        .iter()
        .rev()
        .find(|(candidate, _)| equal_fold_ascii_key(&candidate.to_string_lossy(), &expected))
        .map(|(_, value)| value)
}

fn upper_environment_key_matches(actual: &OsStr, expected: &OsStr) -> bool {
    let upper = actual
        .to_string_lossy()
        .chars()
        .map(simple_upper)
        .collect::<String>();
    upper == expected.to_string_lossy()
}

fn derive_git_ssh_command(source: &[(OsString, OsString)], batch_mode: &str) -> OsString {
    let existing = trimmed_environment_value(source, "GIT_SSH_COMMAND");
    let command = if let Some(existing) = existing {
        replace_batch_mode(&existing, batch_mode)
            .unwrap_or_else(|| format!("{existing} -oBatchMode={batch_mode}"))
    } else if let Some(git_ssh) = trimmed_environment_value(source, "GIT_SSH") {
        format!("{} -oBatchMode={batch_mode}", shell_quote(&git_ssh))
    } else {
        format!("ssh -oBatchMode={batch_mode}")
    };
    OsString::from(command)
}

fn replace_batch_mode(command: &str, batch_mode: &str) -> Option<String> {
    let lower = command.to_ascii_lowercase();
    let mut offset = 0;
    let mut ranges = Vec::new();
    while let Some(relative) = lower[offset..].find("-o") {
        let start = offset + relative;
        let mut cursor = start + 2;
        while lower.as_bytes().get(cursor).is_some_and(ascii_regex_space) {
            cursor += 1;
        }
        let key = "batchmode";
        if !lower[cursor..].starts_with(key) {
            offset = cursor;
            continue;
        }
        cursor += key.len();
        while lower.as_bytes().get(cursor).is_some_and(ascii_regex_space) {
            cursor += 1;
        }
        if lower.as_bytes().get(cursor) != Some(&b'=') {
            offset = cursor;
            continue;
        }
        cursor += 1;
        while lower.as_bytes().get(cursor).is_some_and(ascii_regex_space) {
            cursor += 1;
        }
        let value_start = cursor;
        let Some(value) = ["yes", "no", "ask"]
            .into_iter()
            .find(|value| lower[value_start..].starts_with(value))
        else {
            offset = value_start.saturating_add(1);
            continue;
        };
        cursor += value.len();
        ranges.push(value_start..cursor);
        offset = cursor;
    }
    if ranges.is_empty() {
        return None;
    }
    let mut replaced = command.to_owned();
    for range in ranges.into_iter().rev() {
        replaced.replace_range(range, batch_mode);
    }
    Some(replaced)
}

fn ascii_regex_space(byte: &u8) -> bool {
    matches!(*byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

#[cfg(unix)]
fn run_system_git(call: SyncGitCall) -> SyncGitOutput {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    if call.context.is_cancelled() {
        return SyncGitOutput::failed(SyncProcessError::CancelledBeforeSpawn, Vec::new());
    }
    let (mut reader, stdout_writer) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(_) => return SyncGitOutput::failed(SyncProcessError::Capture, Vec::new()),
    };
    let control = match reader.try_clone() {
        Ok(stream) => stream,
        Err(_) => return SyncGitOutput::failed(SyncProcessError::Capture, Vec::new()),
    };
    let stderr_writer = match call.family {
        SyncGitFamily::CombinedOutput => match stdout_writer.try_clone() {
            Ok(writer) => Some(writer),
            Err(_) => return SyncGitOutput::failed(SyncProcessError::Capture, Vec::new()),
        },
        SyncGitFamily::StdoutOutput => None,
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
        Err(_) => return SyncGitOutput::failed(SyncProcessError::Start, Vec::new()),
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
            return SyncGitOutput::failed(error, captured);
        }
    };
    let captured = match receive_capture(receiver, &control, call.wait_delay) {
        Ok(bytes) => bytes,
        Err(error) => {
            if let Some(stop) = stop {
                let stop_error = match stop {
                    ProcessStop::TimedOut => SyncProcessError::TimedOut,
                    ProcessStop::Cancelled => SyncProcessError::Cancelled,
                };
                return SyncGitOutput::failed(stop_error, Vec::new());
            }
            return SyncGitOutput::failed(error, Vec::new());
        }
    };
    if let Some(stop) = stop {
        let error = match stop {
            ProcessStop::TimedOut => SyncProcessError::TimedOut,
            ProcessStop::Cancelled => SyncProcessError::Cancelled,
        };
        return SyncGitOutput::failed(error, captured);
    }
    if status.success() {
        SyncGitOutput::success(captured)
    } else {
        SyncGitOutput::failed(
            SyncProcessError::Exit(status.code().filter(|code| *code > 0)),
            captured,
        )
    }
}

#[cfg(unix)]
fn receive_capture(
    receiver: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    control: &std::os::unix::net::UnixStream,
    wait_delay: Option<Duration>,
) -> Result<Vec<u8>, SyncProcessError> {
    use std::net::Shutdown;
    use std::sync::mpsc::RecvTimeoutError;

    let received = match wait_delay {
        Some(delay) => match receiver.recv_timeout(delay) {
            Ok(value) => value,
            Err(RecvTimeoutError::Timeout) => {
                let _ = control.shutdown(Shutdown::Both);
                return Err(SyncProcessError::WaitDelay);
            }
            Err(RecvTimeoutError::Disconnected) => return Err(SyncProcessError::Capture),
        },
        None => receiver.recv().map_err(|_| SyncProcessError::Capture)?,
    };
    received.map_err(|_| SyncProcessError::Capture)
}

#[cfg(unix)]
fn wait_for_child(
    child: &mut std::process::Child,
    timeout: Option<Duration>,
    context: &SyncProcessContext,
) -> Result<(std::process::ExitStatus, Option<ProcessStop>), SyncProcessError> {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Instant;

    use rustix::process::{Pid, Signal, kill_process};

    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SyncProcessError::Start);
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
    let status = child.wait().map_err(|_| SyncProcessError::Wait);
    let _ = completed.send(());
    let stop = timeout_thread.join().map_err(|_| SyncProcessError::Wait)?;
    status.map(|status| (status, stop))
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProcessStop {
    TimedOut,
    Cancelled,
}

#[cfg(not(unix))]
fn run_system_git(call: SyncGitCall) -> SyncGitOutput {
    if call.context.is_cancelled() {
        return SyncGitOutput::failed(SyncProcessError::CancelledBeforeSpawn, Vec::new());
    }
    let family = call.family;
    let mut command = git_command(&call);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = match command.output() {
        Ok(output) => output,
        Err(_) => return SyncGitOutput::failed(SyncProcessError::Start, Vec::new()),
    };
    let mut captured = output.stdout;
    if family == SyncGitFamily::CombinedOutput {
        captured.extend(output.stderr);
    }
    if output.status.success() {
        SyncGitOutput::success(captured)
    } else {
        SyncGitOutput::failed(
            SyncProcessError::Exit(output.status.code().filter(|code| *code > 0)),
            captured,
        )
    }
}

#[cfg(test)]
mod environment_contract_tests;
#[cfg(test)]
mod remote_ref_contract_tests;
