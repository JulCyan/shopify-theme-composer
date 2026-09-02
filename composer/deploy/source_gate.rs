//! Authoritative deploy source-branch inspection with safe persisted projection.

use std::ffi::OsStr;
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use serde::Serialize;

use super::connected::ConnectedProcessContext;
use super::unicode15::is_space;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceBranchGateStatus {
    Passed,
    WrongBranch,
    Dirty,
    Diverged,
    NeedsMainSync,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HeadIdentityKind {
    CanonicalPair,
    NoncanonicalPair,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SourceBranchGate {
    pub expected_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_branch: Option<String>,
    pub current_branch_matched: bool,
    pub origin_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_head: Option<String>,
    pub head_identity_kind: HeadIdentityKind,
    pub head_matches_origin: bool,
    pub worktree_clean: bool,
    pub ahead_count: i64,
    pub behind_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_origin_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_head_canonical: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_ancestor: Option<bool>,
    pub status: SourceBranchGateStatus,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RevalidationStatus {
    Matched,
    Drifted,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ErrorKind {
    Process,
    WrongBranch,
    CountShape,
    CountInteger,
    Dirty,
    Diverged,
    NeedsMainSync,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceGateError {
    kind: ErrorKind,
    phase: &'static str,
    exit_status: Option<i32>,
}

impl SourceGateError {
    pub fn exit_status(&self) -> Option<i32> {
        self.exit_status
    }

    fn process(phase: &'static str, error: ProcessError) -> Self {
        Self {
            kind: ErrorKind::Process,
            phase,
            exit_status: error.exit_status(),
        }
    }

    fn semantic(kind: ErrorKind, phase: &'static str) -> Self {
        Self {
            kind,
            phase,
            exit_status: None,
        }
    }
}

impl fmt::Display for SourceGateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            ErrorKind::Process => match self.exit_status {
                Some(status) => write!(
                    formatter,
                    "source branch gate failed during {}: Git exited with status {status}",
                    self.phase
                ),
                None => write!(
                    formatter,
                    "source branch gate failed during {}: Git process unavailable",
                    self.phase
                ),
            },
            ErrorKind::WrongBranch => {
                formatter.write_str("source branch gate failed: wrong branch")
            }
            ErrorKind::CountShape => {
                formatter.write_str("source branch gate failed: divergence output shape is invalid")
            }
            ErrorKind::CountInteger => formatter.write_str(
                "source branch gate failed: divergence integer is invalid or overflowed",
            ),
            ErrorKind::Dirty => formatter.write_str("source branch gate failed: worktree is dirty"),
            ErrorKind::Diverged => {
                formatter.write_str("source branch gate failed: source and origin are diverged")
            }
            ErrorKind::NeedsMainSync => formatter.write_str(
                "NEEDS_MAIN_SYNC: scoped source does not contain the required main ancestor",
            ),
        }
    }
}

impl std::error::Error for SourceGateError {}

#[derive(Clone, Eq, PartialEq)]
struct MemoryGate {
    expected_branch: String,
    origin_ref: String,
    current_branch: Vec<u8>,
    current_branch_observed: bool,
    head: Vec<u8>,
    head_observed: bool,
    origin_head: Vec<u8>,
    origin_head_observed: bool,
    worktree_clean: bool,
    ahead_count: i64,
    behind_count: i64,
    main_head: Vec<u8>,
    main_head_observed: bool,
    main_ancestor: bool,
    status: SourceBranchGateStatus,
}

impl MemoryGate {
    fn new(expected_branch: &str) -> Self {
        Self {
            expected_branch: expected_branch.to_owned(),
            origin_ref: format!("origin/{expected_branch}"),
            current_branch: Vec::new(),
            current_branch_observed: false,
            head: Vec::new(),
            head_observed: false,
            origin_head: Vec::new(),
            origin_head_observed: false,
            worktree_clean: false,
            ahead_count: 0,
            behind_count: 0,
            main_head: Vec::new(),
            main_head_observed: false,
            main_ancestor: false,
            status: SourceBranchGateStatus::Error,
        }
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct SourceBranchGateInspection {
    pub gate: SourceBranchGate,
    pub error: Option<SourceGateError>,
    memory: MemoryGate,
}

impl fmt::Debug for SourceBranchGateInspection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SourceBranchGateInspection")
            .field("gate", &self.gate)
            .field("error", &self.error)
            .finish()
    }
}

#[derive(Debug)]
enum ProcessError {
    Start,
    Wait,
    Read,
    Exit(Option<i32>),
    Cancelled,
    CancelledBeforeSpawn,
}

impl ProcessError {
    fn exit_status(&self) -> Option<i32> {
        match self {
            Self::Exit(status) => *status,
            Self::Start
            | Self::Wait
            | Self::Read
            | Self::Cancelled
            | Self::CancelledBeforeSpawn => None,
        }
    }
}

struct CombinedOutput {
    status: ExitStatus,
    bytes: Vec<u8>,
}

pub fn inspect_source_branch_gate_with_git(
    root: &Path,
    expected_branch: &str,
    git: impl AsRef<OsStr>,
) -> SourceBranchGateInspection {
    inspect_source_branch_gate_with_git_and_context(
        root,
        expected_branch,
        git,
        &ConnectedProcessContext::background(),
    )
}

pub fn inspect_source_branch_gate_with_git_and_context(
    root: &Path,
    expected_branch: &str,
    git: impl AsRef<OsStr>,
    context: &ConnectedProcessContext,
) -> SourceBranchGateInspection {
    let mut memory = MemoryGate::new(expected_branch);
    let git = git.as_ref();

    let current = match git_output(
        git,
        root,
        &["branch", "--show-current"],
        "current-branch",
        context,
    ) {
        Ok(output) => output,
        Err(error) => return failed(memory, error),
    };
    memory.current_branch = trim_space_bytes(&current).to_vec();
    memory.current_branch_observed = true;
    if memory.current_branch != expected_branch.as_bytes() {
        memory.status = SourceBranchGateStatus::WrongBranch;
        return failed(
            memory,
            SourceGateError::semantic(ErrorKind::WrongBranch, "current-branch"),
        );
    }

    let mut fetch_arguments = vec!["fetch", "origin", expected_branch];
    if scoped_source(expected_branch) {
        fetch_arguments.push("main");
    }
    if let Err(error) = git_output(git, root, &fetch_arguments, "fetch", context) {
        return failed(memory, error);
    }

    let head = match git_output(git, root, &["rev-parse", "HEAD"], "head", context) {
        Ok(output) => output,
        Err(error) => return failed(memory, error),
    };
    memory.head = trim_space_bytes(&head).to_vec();
    memory.head_observed = true;

    let origin_ref = memory.origin_ref.clone();
    let origin_head = match git_output(
        git,
        root,
        &["rev-parse", &origin_ref],
        "origin-head",
        context,
    ) {
        Ok(output) => output,
        Err(error) => return failed(memory, error),
    };
    memory.origin_head = trim_space_bytes(&origin_head).to_vec();
    memory.origin_head_observed = true;

    let status = match git_output(
        git,
        root,
        &["status", "--porcelain", "--untracked-files=all"],
        "worktree-status",
        context,
    ) {
        Ok(output) => output,
        Err(error) => return failed(memory, error),
    };
    memory.worktree_clean = trim_space_bytes(&status).is_empty();

    let divergence_spec = format!("HEAD...{}", memory.origin_ref);
    let counts = match git_output(
        git,
        root,
        &["rev-list", "--left-right", "--count", &divergence_spec],
        "divergence",
        context,
    ) {
        Ok(output) => output,
        Err(error) => return failed(memory, error),
    };
    let counts = trim_space_bytes(&counts);
    let fields = fields_bytes(counts);
    if fields.len() != 2 {
        return failed(
            memory,
            SourceGateError::semantic(ErrorKind::CountShape, "divergence"),
        );
    }
    let ahead = match parse_target_int(fields[0]) {
        Some(value) => value,
        None => {
            return failed(
                memory,
                SourceGateError::semantic(ErrorKind::CountInteger, "divergence"),
            );
        }
    };
    let behind = match parse_target_int(fields[1]) {
        Some(value) => value,
        None => {
            return failed(
                memory,
                SourceGateError::semantic(ErrorKind::CountInteger, "divergence"),
            );
        }
    };
    memory.ahead_count = ahead;
    memory.behind_count = behind;

    if scoped_source(expected_branch) {
        let main_head = match git_output(
            git,
            root,
            &["rev-parse", "origin/main"],
            "main-head",
            context,
        ) {
            Ok(output) => output,
            Err(error) => return failed(memory, error),
        };
        memory.main_head = trim_space_bytes(&main_head).to_vec();
        memory.main_head_observed = true;

        let ancestry = match run_git(
            git,
            root,
            &["merge-base", "--is-ancestor", "origin/main", "HEAD"],
            context,
        ) {
            Ok(output) => output,
            Err(error) => {
                return failed(memory, SourceGateError::process("main-ancestry", error));
            }
        };
        if ancestry.status.success() {
            memory.main_ancestor = true;
        } else if ancestry.status.code() == Some(1) {
            memory.main_ancestor = false;
        } else {
            return failed(
                memory,
                SourceGateError::process(
                    "main-ancestry",
                    ProcessError::Exit(ancestry.status.code()),
                ),
            );
        }
    }

    memory.status = match () {
        () if !memory.worktree_clean => SourceBranchGateStatus::Dirty,
        () if memory.head != memory.origin_head
            || memory.ahead_count != 0
            || memory.behind_count != 0 =>
        {
            SourceBranchGateStatus::Diverged
        }
        () if scoped_source(expected_branch) && !memory.main_ancestor => {
            SourceBranchGateStatus::NeedsMainSync
        }
        () => SourceBranchGateStatus::Passed,
    };
    let error = match memory.status {
        SourceBranchGateStatus::Passed => None,
        SourceBranchGateStatus::Dirty => Some(SourceGateError::semantic(
            ErrorKind::Dirty,
            "worktree-status",
        )),
        SourceBranchGateStatus::Diverged => {
            Some(SourceGateError::semantic(ErrorKind::Diverged, "divergence"))
        }
        SourceBranchGateStatus::NeedsMainSync => Some(SourceGateError::semantic(
            ErrorKind::NeedsMainSync,
            "main-ancestry",
        )),
        SourceBranchGateStatus::WrongBranch | SourceBranchGateStatus::Error => {
            Some(SourceGateError::semantic(ErrorKind::Process, "inspection"))
        }
    };
    inspection(memory, error)
}

pub fn revalidation_status(
    frozen: &SourceBranchGateInspection,
    fresh: &SourceBranchGateInspection,
) -> RevalidationStatus {
    if frozen.error.is_some()
        || fresh.error.is_some()
        || frozen.gate.status != SourceBranchGateStatus::Passed
        || fresh.gate.status != SourceBranchGateStatus::Passed
        || frozen.memory.expected_branch != fresh.memory.expected_branch
    {
        return RevalidationStatus::Unavailable;
    }
    if frozen.memory.head == fresh.memory.head
        && frozen.memory.origin_head == fresh.memory.origin_head
        && frozen.memory.main_head == fresh.memory.main_head
    {
        RevalidationStatus::Matched
    } else {
        RevalidationStatus::Drifted
    }
}

fn inspection(memory: MemoryGate, error: Option<SourceGateError>) -> SourceBranchGateInspection {
    SourceBranchGateInspection {
        gate: project_gate(&memory),
        error,
        memory,
    }
}

fn failed(mut memory: MemoryGate, error: SourceGateError) -> SourceBranchGateInspection {
    if memory.status != SourceBranchGateStatus::WrongBranch {
        memory.status = SourceBranchGateStatus::Error;
    }
    inspection(memory, Some(error))
}

fn project_gate(memory: &MemoryGate) -> SourceBranchGate {
    let current_branch_matched = memory.current_branch_observed
        && memory.current_branch == memory.expected_branch.as_bytes();
    let head = canonical_sha(&memory.head).map(str::to_owned);
    let origin_head = canonical_sha(&memory.origin_head).map(str::to_owned);
    let head_identity_kind = if memory.head_observed && memory.origin_head_observed {
        if head.is_some() && origin_head.is_some() {
            HeadIdentityKind::CanonicalPair
        } else {
            HeadIdentityKind::NoncanonicalPair
        }
    } else {
        HeadIdentityKind::Unavailable
    };
    let main_head = canonical_sha(&memory.main_head).map(str::to_owned);
    SourceBranchGate {
        expected_branch: memory.expected_branch.clone(),
        current_branch: current_branch_matched.then(|| memory.expected_branch.clone()),
        current_branch_matched,
        origin_ref: memory.origin_ref.clone(),
        head,
        origin_head,
        head_identity_kind,
        head_matches_origin: memory.head_observed
            && memory.origin_head_observed
            && memory.head == memory.origin_head,
        worktree_clean: memory.worktree_clean,
        ahead_count: memory.ahead_count,
        behind_count: memory.behind_count,
        main_origin_ref: memory.main_head_observed.then(|| "origin/main".to_owned()),
        main_head,
        main_head_canonical: memory
            .main_head_observed
            .then(|| canonical_sha(&memory.main_head).is_some()),
        main_ancestor: memory.main_head_observed.then_some(memory.main_ancestor),
        status: memory.status,
    }
}

fn git_output(
    git: &OsStr,
    root: &Path,
    arguments: &[&str],
    phase: &'static str,
    context: &ConnectedProcessContext,
) -> Result<Vec<u8>, SourceGateError> {
    let output = run_git(git, root, arguments, context)
        .map_err(|error| SourceGateError::process(phase, error))?;
    if !output.status.success() {
        return Err(SourceGateError::process(
            phase,
            ProcessError::Exit(output.status.code()),
        ));
    }
    Ok(trim_space_bytes(&output.bytes).to_vec())
}

#[cfg(unix)]
fn run_git(
    git: &OsStr,
    root: &Path,
    arguments: &[&str],
    context: &ConnectedProcessContext,
) -> Result<CombinedOutput, ProcessError> {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    use rustix::process::{Pid, Signal, kill_process};

    if context.is_cancelled() {
        return Err(ProcessError::CancelledBeforeSpawn);
    }

    let (mut reader, writer) = UnixStream::pair().map_err(|_| ProcessError::Start)?;
    let stderr = writer.try_clone().map_err(|_| ProcessError::Start)?;
    let mut child = Command::new(git)
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::from(OwnedFd::from(stderr)))
        .spawn()
        .map_err(|_| ProcessError::Start)?;
    let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ProcessError::Start);
    };
    let (completed, watchdog) = mpsc::channel();
    let cancellation_context = context.clone();
    let cancellation = std::thread::spawn(move || {
        loop {
            if cancellation_context.is_cancelled() {
                let _ = kill_process(pid, Signal::KILL);
                return true;
            }
            match watchdog.recv_timeout(Duration::from_millis(10)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return false,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    });
    let mut bytes = Vec::new();
    let read_result = reader.read_to_end(&mut bytes);
    let wait_result = child.wait();
    let _ = completed.send(());
    let cancelled = cancellation.join().map_err(|_| ProcessError::Wait)?;
    if read_result.is_err() {
        return Err(ProcessError::Read);
    }
    let status = wait_result.map_err(|_| ProcessError::Wait)?;
    if cancelled {
        return Err(ProcessError::Cancelled);
    }
    Ok(CombinedOutput { status, bytes })
}

#[cfg(not(unix))]
fn run_git(
    git: &OsStr,
    root: &Path,
    arguments: &[&str],
    context: &ConnectedProcessContext,
) -> Result<CombinedOutput, ProcessError> {
    if context.is_cancelled() {
        return Err(ProcessError::CancelledBeforeSpawn);
    }
    let output = Command::new(git)
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| ProcessError::Start)?;
    let mut bytes = output.stdout;
    bytes.extend_from_slice(&output.stderr);
    Ok(CombinedOutput {
        status: output.status,
        bytes,
    })
}

fn scoped_source(value: &str) -> bool {
    value.starts_with("config/") || value.starts_with("release/")
}

fn canonical_sha(value: &[u8]) -> Option<&str> {
    if value.len() == 40
        && value
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    {
        std::str::from_utf8(value).ok()
    } else {
        None
    }
}

fn parse_target_int(value: &[u8]) -> Option<i64> {
    let value = std::str::from_utf8(value).ok()?.parse::<isize>().ok()?;
    i64::try_from(value).ok()
}

fn trim_space_bytes(mut value: &[u8]) -> &[u8] {
    while let Some((character, width)) = first_character(value) {
        if !is_space(character) {
            break;
        }
        value = &value[width..];
    }
    while let Some((character, width)) = last_character(value) {
        if !is_space(character) {
            break;
        }
        value = &value[..value.len() - width];
    }
    value
}

fn fields_bytes(value: &[u8]) -> Vec<&[u8]> {
    let mut fields = Vec::new();
    let mut index = 0usize;
    while index < value.len() {
        while index < value.len() {
            let (character, width) = character_at(&value[index..]);
            if !is_space(character) {
                break;
            }
            index += width;
        }
        let start = index;
        while index < value.len() {
            let (character, width) = character_at(&value[index..]);
            if is_space(character) {
                break;
            }
            index += width;
        }
        if start != index {
            fields.push(&value[start..index]);
        }
    }
    fields
}

fn first_character(value: &[u8]) -> Option<(char, usize)> {
    (!value.is_empty()).then(|| character_at(value))
}

fn last_character(value: &[u8]) -> Option<(char, usize)> {
    if value.is_empty() {
        return None;
    }
    let start = value.len().saturating_sub(4);
    for candidate in (start..value.len()).rev() {
        if value[candidate].is_ascii() {
            if candidate + 1 == value.len() {
                return Some((char::from(value[candidate]), 1));
            }
            continue;
        }
        if value[candidate] & 0b1100_0000 == 0b1000_0000 {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(&value[candidate..]) {
            let mut characters = text.chars();
            if let Some(character) = characters.next()
                && characters.next().is_none()
            {
                return Some((character, value.len() - candidate));
            }
        }
    }
    Some(('\u{fffd}', 1))
}

fn character_at(value: &[u8]) -> (char, usize) {
    let width = utf8_width(value[0]);
    if width > 1
        && value.len() >= width
        && let Ok(text) = std::str::from_utf8(&value[..width])
        && let Some(character) = text.chars().next()
    {
        return (character, width);
    }
    (char::from(value[0]), 1)
}

fn utf8_width(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 1,
    }
}
