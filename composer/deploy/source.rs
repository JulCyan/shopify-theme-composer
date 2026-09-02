//! Deploy runtime source provenance prelude.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::runtime::{Run, RunOptions, RuntimeClock, RuntimeError};
use super::unicode15::trim_space;

pub const RUNTIME_PATH_BINDING_LIMITATION: &str = "runtime path preflight does not bind subsequent directory creation or mutation to the validated root";

const REMOTE_STATE_LIMITATION: &str = "Shopify remote state was not read back by this local run";
const COMMIT_UNAVAILABLE_LIMITATION: &str =
    "source commit unavailable because the project root is not a Git worktree";
const DIRTY_LIMITATION: &str = "source worktree was dirty when the runtime run began";
const DETACHED_LIMITATION: &str = "source HEAD was detached when the runtime run began";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceState {
    pub commit: String,
    pub worktree_dirty: bool,
    pub detached: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceInspectionError {
    context: &'static str,
    process: ProcessFailure,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ProcessFailure {
    Start(std::io::ErrorKind),
    Exit(Option<i32>),
}

impl SourceInspectionError {
    pub fn exit_code(&self) -> Option<i32> {
        match self.process {
            ProcessFailure::Start(_) => None,
            ProcessFailure::Exit(code) => code,
        }
    }
}

impl fmt::Display for SourceInspectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.process {
            ProcessFailure::Start(kind) => {
                write!(
                    formatter,
                    "{}: source Git process start failed ({kind:?})",
                    self.context
                )
            }
            ProcessFailure::Exit(Some(code)) => {
                write!(
                    formatter,
                    "{}: source Git process exited with status {code}",
                    self.context
                )
            }
            ProcessFailure::Exit(None) => write!(
                formatter,
                "{}: source Git process terminated without an exit status",
                self.context
            ),
        }
    }
}

impl std::error::Error for SourceInspectionError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceProvenance {
    pub source: SourceState,
    pub cannot_claim: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BeginRunOptions {
    pub root: PathBuf,
    pub capability: String,
    pub store_id: String,
    pub run_id: String,
    pub remote_write: bool,
}

#[derive(Debug)]
pub struct BegunRun {
    pub run: Run,
    pub provenance: SourceProvenance,
}

impl SourceProvenance {
    pub fn from_inspection(result: Result<SourceState, String>) -> Self {
        let (source, commit_unavailable) = match result {
            Ok(source) => (source, false),
            Err(_) => (
                SourceState {
                    commit: "0".repeat(40),
                    worktree_dirty: true,
                    detached: true,
                },
                true,
            ),
        };
        let mut cannot_claim = vec![REMOTE_STATE_LIMITATION.to_owned()];
        if commit_unavailable {
            cannot_claim.push(COMMIT_UNAVAILABLE_LIMITATION.to_owned());
        }
        if source.worktree_dirty {
            cannot_claim.push(DIRTY_LIMITATION.to_owned());
        }
        if source.detached {
            cannot_claim.push(DETACHED_LIMITATION.to_owned());
        }
        Self {
            source,
            cannot_claim,
        }
    }
}

pub fn inspect_source(root: &Path) -> Result<SourceState, SourceInspectionError> {
    inspect_source_with_git(root, OsStr::new("git"))
}

pub fn inspect_source_with_git(
    root: &Path,
    git: impl AsRef<OsStr>,
) -> Result<SourceState, SourceInspectionError> {
    let git = git.as_ref();
    let revision = output(
        git,
        root,
        &[OsStr::new("rev-parse"), OsStr::new("HEAD")],
        "resolve source commit",
    )?;
    let commit = trim_space(&String::from_utf8_lossy(&revision)).to_owned();
    let status = output(
        git,
        root,
        &[OsStr::new("status"), OsStr::new("--porcelain")],
        "resolve source worktree status",
    )?;
    let detached = run(
        git,
        root,
        &[
            OsStr::new("symbolic-ref"),
            OsStr::new("--quiet"),
            OsStr::new("HEAD"),
        ],
    )
    .is_err();
    Ok(SourceState {
        commit,
        worktree_dirty: !status.is_empty(),
        detached,
    })
}

pub fn inspect_source_provenance(root: &Path) -> SourceProvenance {
    SourceProvenance::from_inspection(inspect_source(root).map_err(|error| error.to_string()))
}

pub fn begin_runtime(options: BeginRunOptions) -> Result<BegunRun, RuntimeError> {
    let provenance = inspect_source_provenance(&options.root);
    let run = Run::create(runtime_options(options, &provenance))?;
    Ok(BegunRun { run, provenance })
}

pub fn begin_runtime_with_git_and_clock(
    options: BeginRunOptions,
    git: impl AsRef<OsStr>,
    clock: Box<dyn RuntimeClock>,
) -> Result<BegunRun, RuntimeError> {
    let provenance = SourceProvenance::from_inspection(
        inspect_source_with_git(&options.root, git).map_err(|error| error.to_string()),
    );
    let run = Run::create_with_clock(runtime_options(options, &provenance), clock)?;
    Ok(BegunRun { run, provenance })
}

fn runtime_options(options: BeginRunOptions, provenance: &SourceProvenance) -> RunOptions {
    RunOptions {
        root: options.root,
        capability: options.capability,
        store_id: options.store_id,
        run_id: options.run_id,
        source_commit: provenance.source.commit.clone(),
        source_worktree_dirty: provenance.source.worktree_dirty,
        source_detached: provenance.source.detached,
        remote_write: options.remote_write,
    }
}

pub fn with_runtime_path_limitation(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for value in values {
        let value = trim_space(&value);
        if !value.is_empty()
            && value != RUNTIME_PATH_BINDING_LIMITATION
            && seen.insert(value.to_owned())
        {
            normalized.push(value.to_owned());
        }
    }
    normalized.push(RUNTIME_PATH_BINDING_LIMITATION.to_owned());
    normalized
}

fn output(
    git: &OsStr,
    root: &Path,
    arguments: &[&OsStr],
    context: &'static str,
) -> Result<Vec<u8>, SourceInspectionError> {
    let result = Command::new(git)
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| SourceInspectionError {
            context,
            process: ProcessFailure::Start(error.kind()),
        })?;
    if !result.status.success() {
        return Err(SourceInspectionError {
            context,
            process: ProcessFailure::Exit(result.status.code()),
        });
    }
    Ok(result.stdout)
}

fn run(git: &OsStr, root: &Path, arguments: &[&OsStr]) -> Result<(), ProcessFailure> {
    let status = Command::new(git)
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| ProcessFailure::Start(error.kind()))?;
    if status.success() {
        Ok(())
    } else {
        Err(ProcessFailure::Exit(status.code()))
    }
}
