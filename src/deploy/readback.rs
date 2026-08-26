//! Minimal Shopify pull readback and exact governed-byte comparison.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Serialize;

use super::push::{
    PushGitCall, PushGitEnvironment, PushGitFamily, PushGitKind, PushGitOutput, PushGitRunner,
    PushProcessContext, PushProcessError, SystemPushGitRunner,
};
use super::target::{
    Target, TargetProcessContext, ThemeListProcessError, deploy_shopify_command,
    run_system_shopify_combined,
};
use super::unicode15::{equal_fold_ascii_key, is_space, trim_space};

pub use super::target::ThemeListProcessError as ShopifyProcessError;

const TEMP_PREFIX: &str = "shopify-theme-composer-readback-";
const MAX_JSON_DEPTH: usize = 10_000;
const HEADER_HYPHENS: &[u8] = b"------------------------------------------------------------";
const HEADER_GENERATED: &[u8] = b"IMPORTANT: The contents of this file are auto-generated.";

pub const GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM: &str =
    "governed readback Git blob lookup has no internal timeout or cancellation context";
pub const TEMP_CLEANUP_CANNOT_CLAIM: &str =
    "readback temporary-directory cleanup outcome is not observable";
pub const SPECIAL_FILE_CANNOT_CLAIM: &str =
    "readback filesystem may block on a non-directory special file created by the trusted child";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullOptions {
    pub store: String,
    pub theme_id: String,
    pub paths: Vec<String>,
    pub dist_root: Option<PathBuf>,
    pub expected_files: Option<BTreeMap<String, Vec<u8>>>,
    pub expected_missing_paths: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GovernedGitKind {
    CommitParents,
    ListBlob,
    ReadBlob,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GovernedGitContextMode {
    Caller,
    None,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GovernedReadbackGitCall {
    pub root: PathBuf,
    pub arguments: Vec<OsString>,
    pub kind: GovernedGitKind,
    pub context_mode: GovernedGitContextMode,
    pub family: PushGitFamily,
    pub environment: PushGitEnvironment,
    pub timeout: Option<Duration>,
    pub wait_delay: Option<Duration>,
    pub cwd: Option<PathBuf>,
    pub context: Option<PushProcessContext>,
    pub stdin_null: bool,
}

pub trait GovernedReadbackGitRunner {
    fn run(&mut self, call: GovernedReadbackGitCall) -> PushGitOutput;
}

#[derive(Default)]
pub struct SystemGovernedReadbackGitRunner;

impl GovernedReadbackGitRunner for SystemGovernedReadbackGitRunner {
    fn run(&mut self, call: GovernedReadbackGitCall) -> PushGitOutput {
        match call.context_mode {
            GovernedGitContextMode::Caller => {
                let Some(context) = call.context else {
                    return PushGitOutput::failed(PushProcessError::Start, Vec::new());
                };
                SystemPushGitRunner.run(PushGitCall {
                    root: call.root,
                    arguments: call.arguments,
                    kind: PushGitKind::ReadbackParents,
                    family: call.family,
                    environment: call.environment,
                    timeout: call.timeout,
                    wait_delay: call.wait_delay,
                    cwd: call.cwd,
                    context,
                })
            }
            GovernedGitContextMode::None => run_unbounded_git(call),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GovernedReadbackOptions {
    pub connected_root: PathBuf,
    pub deploy_commit: String,
    pub readback_base: String,
    pub deploy_ref: String,
    pub lineage_commit: String,
    pub artifact_commit: String,
    pub context: PushProcessContext,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrozenReadbackAuthority {
    pub expected_files: BTreeMap<String, Vec<u8>>,
    pub expected_missing_paths: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemePullCommand {
    pub store: String,
    pub theme_id: String,
    pub paths: Vec<String>,
    pub temp_root: PathBuf,
}

impl ThemePullCommand {
    pub fn argv(&self) -> Vec<String> {
        let mut arguments = vec![
            "theme".to_owned(),
            "pull".to_owned(),
            "--store".to_owned(),
            self.store.clone(),
            "--theme".to_owned(),
            self.theme_id.clone(),
        ];
        for path in &self.paths {
            arguments.push("--only".to_owned());
            arguments.push(path.clone());
        }
        arguments.push("--path".to_owned());
        arguments.push(self.temp_root.to_string_lossy().into_owned());
        arguments.push("--force".to_owned());
        arguments
    }
}

pub trait ThemePullRunner {
    fn run_theme_pull(
        &mut self,
        context: &TargetProcessContext,
        command: &ThemePullCommand,
    ) -> Result<Vec<u8>, ShopifyProcessError>;
}

#[derive(Default)]
pub struct SystemThemePullRunner;

impl ThemePullRunner for SystemThemePullRunner {
    fn run_theme_pull(
        &mut self,
        context: &TargetProcessContext,
        request: &ThemePullCommand,
    ) -> Result<Vec<u8>, ShopifyProcessError> {
        let mut command = deploy_shopify_command();
        command
            .args(["theme", "pull", "--store"])
            .arg(&request.store)
            .arg("--theme")
            .arg(&request.theme_id);
        for path in &request.paths {
            command.arg("--only").arg(path);
        }
        command.arg("--path").arg(&request.temp_root).arg("--force");
        run_system_shopify_combined(context, command)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadbackMetadata {
    directory: bool,
}

impl ReadbackMetadata {
    pub fn directory() -> Self {
        Self { directory: true }
    }

    pub fn non_directory() -> Self {
        Self { directory: false }
    }

    fn is_directory(self) -> bool {
        self.directory
    }
}

pub trait ReadbackFilesystem {
    fn create_temp_root(&mut self) -> io::Result<PathBuf>;
    fn remove_temp_root(&mut self, path: &Path) -> io::Result<()>;
    fn metadata(&mut self, path: &Path) -> io::Result<ReadbackMetadata>;
    fn read(&mut self, path: &Path) -> io::Result<Vec<u8>>;
}

#[derive(Default)]
pub struct SystemReadbackFilesystem;

impl ReadbackFilesystem for SystemReadbackFilesystem {
    fn create_temp_root(&mut self) -> io::Result<PathBuf> {
        for _ in 0..128 {
            let mut random = [0_u8; 16];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            let suffix = random
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let path = std::env::temp_dir().join(format!("{TEMP_PREFIX}{suffix}"));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "create unique readback temporary directory",
        ))
    }

    fn remove_temp_root(&mut self, path: &Path) -> io::Result<()> {
        fs::remove_dir_all(path)
    }

    fn metadata(&mut self, path: &Path) -> io::Result<ReadbackMetadata> {
        fs::metadata(path).map(|metadata| ReadbackMetadata {
            directory: metadata.is_dir(),
        })
    }

    fn read(&mut self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadbackError {
    context: String,
}

impl ReadbackError {
    fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }
}

impl fmt::Display for ReadbackError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for ReadbackError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadbackStatus {
    Passed,
    Failed,
    Timeout,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReadbackResult {
    pub status: ReadbackStatus,
    pub theme_id: String,
    pub theme_name: String,
    pub role: String,
    pub connected_branch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub preview_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub editor_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub verified_paths: Vec<String>,
}

pub fn freeze_governed_readback(
    options: &GovernedReadbackOptions,
    paths: &[String],
) -> Result<FrozenReadbackAuthority, ReadbackError> {
    freeze_governed_readback_with_runner(options, paths, &mut SystemGovernedReadbackGitRunner)
}

pub fn freeze_governed_readback_with_runner<Runner: GovernedReadbackGitRunner>(
    options: &GovernedReadbackOptions,
    paths: &[String],
    runner: &mut Runner,
) -> Result<FrozenReadbackAuthority, ReadbackError> {
    let mut expected_files = BTreeMap::new();
    let mut expected_missing_paths = Vec::new();
    for raw in paths {
        let path = clean_readback_path(raw)?;
        if path != *raw {
            return Err(ReadbackError::new(format!(
                "readback deploy path is unsafe or non-canonical: {raw:?}"
            )));
        }
        if expected_files.contains_key(&path) {
            return Err(ReadbackError::new(format!(
                "readback deploy path is duplicated: {path}"
            )));
        }
        match git_commit_path_bytes_if_exists_with_runner(
            &options.connected_root,
            &options.deploy_commit,
            &path,
            runner,
        )? {
            Some(body) => {
                expected_files.insert(path, body);
            }
            None => {
                if !readback_deletion_has_boundary_evidence_with_runner(options, &path, runner)? {
                    return Err(ReadbackError::new(format!(
                        "readback path {path} is missing without deploy, lineage, or artifact boundary evidence"
                    )));
                }
                expected_missing_paths.push(path);
            }
        }
    }
    Ok(FrozenReadbackAuthority {
        expected_files,
        expected_missing_paths,
    })
}

pub fn readback_deletion_has_boundary_evidence_with_runner<Runner: GovernedReadbackGitRunner>(
    options: &GovernedReadbackOptions,
    theme_path: &str,
    runner: &mut Runner,
) -> Result<bool, ReadbackError> {
    let lineage_parents = exact_commit_parents_with_runner(
        &options.connected_root,
        &options.lineage_commit,
        &options.context,
        runner,
    )
    .map_err(|error| ReadbackError::new(format!("inspect lineage boundary parents: {error}")))?;
    if lineage_parents.len() != 2 {
        return Err(ReadbackError::new(format!(
            "lineage commit has {} parents, want 2",
            lineage_parents.len()
        )));
    }
    let artifact_parents = exact_commit_parents_with_runner(
        &options.connected_root,
        &options.artifact_commit,
        &options.context,
        runner,
    )
    .map_err(|error| ReadbackError::new(format!("inspect artifact boundary parents: {error}")))?;
    if artifact_parents.len() > 1 {
        return Err(ReadbackError::new(format!(
            "artifact commit has {} parents, want at most 1",
            artifact_parents.len()
        )));
    }

    let readback_base = if options.readback_base.is_empty() {
        &options.deploy_ref
    } else {
        &options.readback_base
    };
    let mut references = Vec::with_capacity(5);
    if !readback_base.is_empty() {
        references.push(readback_base.as_str());
    }
    references.push(lineage_parents[0].as_str());
    references.push(options.lineage_commit.as_str());
    references.extend(artifact_parents.iter().map(String::as_str));
    references.push(options.artifact_commit.as_str());

    let mut seen = BTreeSet::new();
    for reference in references {
        if !seen.insert(reference.to_owned()) {
            continue;
        }
        if git_commit_path_bytes_if_exists_with_runner(
            &options.connected_root,
            reference,
            theme_path,
            runner,
        )?
        .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn git_commit_path_bytes_if_exists_with_runner<Runner: GovernedReadbackGitRunner>(
    root: &Path,
    commit: &str,
    theme_path: &str,
    runner: &mut Runner,
) -> Result<Option<Vec<u8>>, ReadbackError> {
    let listing = runner.run(unbounded_git_call(
        root,
        GovernedGitKind::ListBlob,
        [
            OsString::from("ls-tree"),
            OsString::from("-z"),
            OsString::from(commit),
            OsString::from("--"),
            OsString::from(theme_path),
        ],
    ));
    if let Some(error) = listing.error {
        return Err(ReadbackError::new(safe_governed_git_error(
            error,
            "governed Git blob lookup failed",
        )));
    }
    if listing.output.is_empty() {
        return Ok(None);
    }
    let entry = listing.output.strip_suffix(&[0]).unwrap_or(&listing.output);
    let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
        return Err(unique_regular_blob_error());
    };
    let metadata = &entry[..tab];
    let path = &entry[tab + 1..];
    let fields = unicode_fields_bytes(metadata);
    if path != theme_path.as_bytes()
        || fields.len() != 3
        || fields[1] != b"blob"
        || !matches!(fields[0], b"100644" | b"100755")
    {
        return Err(unique_regular_blob_error());
    }
    let blob = runner.run(unbounded_git_call(
        root,
        GovernedGitKind::ReadBlob,
        [
            OsString::from("cat-file"),
            OsString::from("blob"),
            os_string_from_bytes(fields[2]),
        ],
    ));
    if let Some(error) = blob.error {
        return Err(ReadbackError::new(safe_governed_git_error(
            error,
            "governed Git blob read failed",
        )));
    }
    Ok(Some(blob.output))
}

fn exact_commit_parents_with_runner<Runner: GovernedReadbackGitRunner>(
    root: &Path,
    commit: &str,
    context: &PushProcessContext,
    runner: &mut Runner,
) -> Result<Vec<String>, ReadbackError> {
    let output = runner.run(caller_git_call(
        root,
        GovernedGitKind::CommitParents,
        [
            OsString::from("show"),
            OsString::from("-s"),
            OsString::from("--format=%P"),
            OsString::from(commit),
        ],
        context.clone(),
    ));
    if let Some(error) = output.error {
        return Err(ReadbackError::new(safe_governed_git_error(
            error,
            "governed Git parent lookup failed",
        )));
    }
    let fields = unicode_fields_bytes(&output.output);
    fields
        .into_iter()
        .map(|field| {
            if !canonical_sha_bytes(field) {
                return Err(ReadbackError::new(
                    "governed commit has invalid full parent identities",
                ));
            }
            Ok(std::str::from_utf8(field)
                .expect("canonical Git SHA is ASCII")
                .to_owned())
        })
        .collect()
}

fn unbounded_git_call<const COUNT: usize>(
    root: &Path,
    kind: GovernedGitKind,
    arguments: [OsString; COUNT],
) -> GovernedReadbackGitCall {
    GovernedReadbackGitCall {
        root: root.to_path_buf(),
        arguments: arguments.into_iter().collect(),
        kind,
        context_mode: GovernedGitContextMode::None,
        family: PushGitFamily::StdoutOutput,
        environment: PushGitEnvironment::Parent,
        timeout: None,
        wait_delay: None,
        cwd: None,
        context: None,
        stdin_null: true,
    }
}

fn caller_git_call<const COUNT: usize>(
    root: &Path,
    kind: GovernedGitKind,
    arguments: [OsString; COUNT],
    context: PushProcessContext,
) -> GovernedReadbackGitCall {
    GovernedReadbackGitCall {
        root: root.to_path_buf(),
        arguments: arguments.into_iter().collect(),
        kind,
        context_mode: GovernedGitContextMode::Caller,
        family: PushGitFamily::StdoutOutput,
        environment: PushGitEnvironment::Parent,
        timeout: None,
        wait_delay: None,
        cwd: None,
        context: Some(context),
        stdin_null: true,
    }
}

fn run_unbounded_git(call: GovernedReadbackGitCall) -> PushGitOutput {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(call.root)
        .args(call.arguments)
        .stdin(Stdio::null());
    let output = match command.output() {
        Ok(output) => output,
        Err(_) => return PushGitOutput::failed(PushProcessError::Start, Vec::new()),
    };
    if output.status.success() {
        PushGitOutput::success(output.stdout)
    } else {
        PushGitOutput::failed(
            PushProcessError::Exit(output.status.code().filter(|code| *code > 0)),
            Vec::new(),
        )
    }
}

fn unique_regular_blob_error() -> ReadbackError {
    ReadbackError::new("path is not a unique regular Git blob")
}

fn safe_governed_git_error(error: PushProcessError, context: &str) -> String {
    match error {
        PushProcessError::Exit(Some(code)) if code > 0 => {
            format!("{context}: Git exited with status {code}; inspect local Git and retry")
        }
        PushProcessError::Start => {
            format!("{context}: Git process start failed; inspect local Git and retry")
        }
        PushProcessError::TimedOut => {
            format!("{context}: Git process timed out; inspect local Git and retry")
        }
        PushProcessError::Cancelled | PushProcessError::CancelledBeforeSpawn => {
            format!("{context}: Git process was cancelled; retry when the caller is ready")
        }
        PushProcessError::Exit(_) => format!(
            "{context}: Git terminated without a positive exit status; inspect local Git and retry"
        ),
        PushProcessError::Wait | PushProcessError::Capture | PushProcessError::WaitDelay => {
            format!("{context}: Git process I/O failed; inspect local Git and retry")
        }
    }
}

fn canonical_sha_bytes(value: &[u8]) -> bool {
    value.len() == 40
        && value
            .iter()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn unicode_fields_bytes(value: &[u8]) -> Vec<&[u8]> {
    let mut fields = Vec::new();
    let mut start = None;
    let mut index = 0;
    while index < value.len() {
        let (character, width) = next_utf8_character(&value[index..]);
        if character.is_some_and(is_space) {
            if let Some(field_start) = start.take() {
                fields.push(&value[field_start..index]);
            }
        } else if start.is_none() {
            start = Some(index);
        }
        index += width;
    }
    if let Some(field_start) = start {
        fields.push(&value[field_start..]);
    }
    fields
}

fn next_utf8_character(value: &[u8]) -> (Option<char>, usize) {
    match std::str::from_utf8(value) {
        Ok(text) => text.chars().next().map_or((None, 1), |character| {
            (Some(character), character.len_utf8())
        }),
        Err(error) if error.valid_up_to() > 0 => {
            let text =
                std::str::from_utf8(&value[..error.valid_up_to()]).expect("verified UTF-8 prefix");
            let character = text.chars().next().expect("nonempty UTF-8 prefix");
            (Some(character), character.len_utf8())
        }
        Err(_) => (None, 1),
    }
}

#[cfg(unix)]
fn os_string_from_bytes(value: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt as _;

    OsString::from_vec(value.to_vec())
}

#[cfg(not(unix))]
fn os_string_from_bytes(value: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(value).into_owned())
}

pub fn verify_theme_pull(
    options: PullOptions,
    context: &TargetProcessContext,
) -> Result<Vec<String>, ReadbackError> {
    verify_theme_pull_with(
        options,
        context,
        &mut SystemThemePullRunner,
        &mut SystemReadbackFilesystem,
    )
}

pub fn verify_theme_pull_with<Runner, Filesystem>(
    options: PullOptions,
    context: &TargetProcessContext,
    runner: &mut Runner,
    filesystem: &mut Filesystem,
) -> Result<Vec<String>, ReadbackError>
where
    Runner: ThemePullRunner,
    Filesystem: ReadbackFilesystem,
{
    if trim_space(&options.store).is_empty() {
        return Err(ReadbackError::new("store is required"));
    }
    if trim_space(&options.theme_id).is_empty() {
        return Err(ReadbackError::new("theme id is required"));
    }
    if options.paths.is_empty() {
        return Err(ReadbackError::new("at least one readback path is required"));
    }
    if options.dist_root.is_some()
        && (options.expected_files.is_some() || !options.expected_missing_paths.is_empty())
    {
        return Err(ReadbackError::new(
            "readback expected content must use either dist root or frozen files, not both",
        ));
    }

    let expected_files = options.expected_files.clone();
    let mut expected_missing = BTreeSet::new();
    for raw in &options.expected_missing_paths {
        let path = clean_readback_path(raw)?;
        if !expected_missing.insert(path.clone()) {
            return Err(ReadbackError::new(format!(
                "duplicate expected missing readback path {path}"
            )));
        }
        if expected_files
            .as_ref()
            .is_some_and(|files| files.contains_key(&path))
        {
            return Err(ReadbackError::new(format!(
                "readback path {path} cannot expect both content and absence"
            )));
        }
    }

    let root = filesystem
        .create_temp_root()
        .map_err(|_| ReadbackError::new("create readback temporary directory"))?;
    let result = verify_theme_pull_in_root(
        options,
        context,
        runner,
        filesystem,
        &root,
        expected_files,
        expected_missing,
    );
    let _ = filesystem.remove_temp_root(&root);
    result
}

#[allow(clippy::too_many_arguments)]
fn verify_theme_pull_in_root<Runner, Filesystem>(
    options: PullOptions,
    context: &TargetProcessContext,
    runner: &mut Runner,
    filesystem: &mut Filesystem,
    root: &Path,
    expected_files: Option<BTreeMap<String, Vec<u8>>>,
    mut expected_missing: BTreeSet<String>,
) -> Result<Vec<String>, ReadbackError>
where
    Runner: ThemePullRunner,
    Filesystem: ReadbackFilesystem,
{
    let paths = options
        .paths
        .iter()
        .map(|path| clean_readback_path(path))
        .collect::<Result<Vec<_>, _>>()?;
    let command = ThemePullCommand {
        store: options.store,
        theme_id: options.theme_id,
        paths: paths.clone(),
        temp_root: root.to_path_buf(),
    };
    let process = runner.run_theme_pull(context, &command);
    if let Err(error) = process {
        return Err(ReadbackError::new(safe_pull_error(error, &paths)));
    }

    let mut verified = Vec::with_capacity(paths.len());
    for path in &paths {
        let pulled_path = root.join(path);
        if expected_missing.remove(path) {
            match filesystem.metadata(&pulled_path) {
                Ok(_) => {
                    return Err(ReadbackError::new(format!(
                        "expected remote deletion for {path}, but pulled path still exists"
                    )));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => {
                    return Err(ReadbackError::new(format!(
                        "verify remote deletion for {path}"
                    )));
                }
            }
            verified.push(path.clone());
            continue;
        }

        let metadata = filesystem
            .metadata(&pulled_path)
            .map_err(|_| ReadbackError::new(format!("readback file missing for {path}")))?;
        if metadata.is_directory() {
            return Err(ReadbackError::new(format!(
                "readback file missing for {path}: path is a directory"
            )));
        }

        if let Some(files) = &expected_files {
            let expected = files.get(path).ok_or_else(|| {
                ReadbackError::new(format!("frozen readback content missing for {path}"))
            })?;
            let pulled = filesystem
                .read(&pulled_path)
                .map_err(|_| ReadbackError::new(format!("read pulled file for {path}")))?;
            compare_readback_bytes(path, expected, &pulled)?;
        } else if let Some(dist_root) = &options.dist_root {
            let dist_path = dist_root.join(path);
            let expected = filesystem
                .read(&dist_path)
                .map_err(|_| ReadbackError::new(format!("read dist file for {path}")))?;
            let pulled = filesystem
                .read(&pulled_path)
                .map_err(|_| ReadbackError::new(format!("read pulled file for {path}")))?;
            compare_readback_bytes(path, &expected, &pulled)?;
        }
        verified.push(path.clone());
    }
    if !expected_missing.is_empty() {
        return Err(ReadbackError::new(format!(
            "expected missing readback paths were not requested: {}",
            expected_missing.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(verified)
}

fn safe_pull_error(error: ThemeListProcessError, paths: &[String]) -> String {
    let category = match error {
        ThemeListProcessError::Start => "shopify-cli-start-failed: unable to start Shopify CLI",
        ThemeListProcessError::Exit(Some(code)) if code > 0 => {
            return format!(
                "shopify-cli-exit: Shopify CLI theme pull exited with status {code} for {}; inspect Shopify CLI locally and retry",
                paths.join(", ")
            );
        }
        ThemeListProcessError::Exit(_) => {
            "shopify-cli-exit: Shopify CLI theme pull terminated without a positive exit status"
        }
        ThemeListProcessError::Cancelled => {
            "shopify-cli-cancelled: Shopify CLI theme pull was cancelled"
        }
        ThemeListProcessError::Wait => {
            "shopify-cli-wait-failed: unable to reap the Shopify CLI theme pull child"
        }
        ThemeListProcessError::Capture => {
            "shopify-cli-capture-failed: unable to capture Shopify CLI theme pull output"
        }
    };
    format!(
        "{category} for {}; verify the local Shopify CLI process and retry",
        paths.join(", ")
    )
}

pub fn result_from_target(
    target: &Target,
    verified_paths: &[String],
) -> Result<ReadbackResult, ReadbackError> {
    if verified_paths.is_empty() {
        return Err(ReadbackError::new(
            "readback requires at least one verified path",
        ));
    }
    if target.theme_id.is_empty() || target.theme_name.is_empty() {
        return Err(ReadbackError::new(
            "readback requires resolved target theme id and name",
        ));
    }
    if target.preview_url.is_empty() || target.editor_url.is_empty() {
        return Err(ReadbackError::new(
            "readback requires preview and editor URLs",
        ));
    }
    Ok(ReadbackResult {
        status: ReadbackStatus::Passed,
        theme_id: target.theme_id.clone(),
        theme_name: target.theme_name.clone(),
        role: target.role.clone(),
        connected_branch: target.connected_branch.clone(),
        preview_url: target.preview_url.clone(),
        editor_url: target.editor_url.clone(),
        verified_paths: verified_paths.to_vec(),
    })
}

pub fn compare_readback_bytes(
    theme_path: &str,
    expected: &[u8],
    pulled: &[u8],
) -> Result<(), ReadbackError> {
    if extension_is_json(theme_path) {
        let expected = shopify_json_source_bytes(expected).map_err(|_| {
            ReadbackError::new(format!(
                "readback Shopify JSON {theme_path}: expected input is invalid"
            ))
        })?;
        let pulled = shopify_json_source_bytes(pulled).map_err(|_| {
            ReadbackError::new(format!(
                "readback Shopify JSON {theme_path}: pulled input is invalid"
            ))
        })?;
        if expected != pulled {
            return Err(ReadbackError::new(format!(
                "readback content mismatch for {theme_path}"
            )));
        }
        return Ok(());
    }
    if expected != pulled {
        return Err(ReadbackError::new(format!(
            "readback content mismatch for {theme_path}"
        )));
    }
    Ok(())
}

fn extension_is_json(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    equal_fold_ascii_key(&name[dot + 1..], "json")
}

pub fn shopify_json_source_bytes(input: &[u8]) -> Result<Vec<u8>, ReadbackError> {
    if go_json_valid(input) {
        return Ok(input.to_vec());
    }
    let trimmed = trim_leading_json_whitespace(input);
    if !trimmed.starts_with(b"/*") {
        return Err(ReadbackError::new("parse json: invalid Shopify theme JSON"));
    }
    let end = trimmed
        .windows(2)
        .position(|window| window == b"*/")
        .ok_or_else(|| ReadbackError::new("parse json: invalid Shopify theme JSON"))?;
    let header = &trimmed[..end + 2];
    if !contains_bytes(header, HEADER_HYPHENS) || !contains_bytes(header, HEADER_GENERATED) {
        return Err(ReadbackError::new("parse json: invalid Shopify theme JSON"));
    }
    let body = trim_leading_json_whitespace(&trimmed[end + 2..]);
    if !go_json_valid(body) {
        return Err(ReadbackError::new("parse json: invalid Shopify theme JSON"));
    }
    Ok(body.to_vec())
}

pub fn clean_readback_path(raw: &str) -> Result<String, ReadbackError> {
    let trimmed = trim_space(raw);
    let absolute = trimmed.starts_with('/');
    let mut components: Vec<&str> = Vec::new();
    for component in trimmed.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if components.last().is_some_and(|value| *value != "..") {
                    components.pop();
                } else if !absolute {
                    components.push(component);
                }
            }
            _ => components.push(component),
        }
    }
    let clean = if absolute {
        format!("/{}", components.join("/"))
    } else if components.is_empty() {
        ".".to_owned()
    } else {
        components.join("/")
    };
    if clean == "." || clean == ".." || clean.starts_with("../") || clean.starts_with('/') {
        return Err(ReadbackError::new(format!("unsafe readback path {raw:?}")));
    }
    Ok(clean)
}

fn trim_leading_json_whitespace(mut input: &[u8]) -> &[u8] {
    while input
        .first()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
    {
        input = &input[1..];
    }
    input
}

fn skip_json_whitespace(input: &[u8], cursor: &mut usize) {
    while input
        .get(*cursor)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
    {
        *cursor += 1;
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[derive(Clone, Copy)]
enum Frame {
    Array(ArrayState),
    Object(ObjectState),
}

#[derive(Clone, Copy)]
enum ArrayState {
    FirstOrEnd,
    Value,
    CommaOrEnd,
}

#[derive(Clone, Copy)]
enum ObjectState {
    FirstKeyOrEnd,
    Key,
    Colon,
    Value,
    CommaOrEnd,
}

enum ValueStart {
    Scalar,
    Array,
    Object,
}

fn go_json_valid(input: &[u8]) -> bool {
    let mut cursor = 0;
    skip_json_whitespace(input, &mut cursor);
    let Some(root) = parse_value_start(input, &mut cursor) else {
        return false;
    };
    let mut stack = Vec::new();
    if !push_value_frame(root, &mut stack) {
        skip_json_whitespace(input, &mut cursor);
        return cursor == input.len();
    }

    loop {
        let Some(frame) = stack.last().copied() else {
            skip_json_whitespace(input, &mut cursor);
            return cursor == input.len();
        };
        skip_json_whitespace(input, &mut cursor);
        let index = stack.len() - 1;
        match frame {
            Frame::Array(ArrayState::FirstOrEnd) => {
                if input.get(cursor) == Some(&b']') {
                    cursor += 1;
                    stack.pop();
                } else {
                    stack[index] = Frame::Array(ArrayState::CommaOrEnd);
                    let Some(value) = parse_value_start(input, &mut cursor) else {
                        return false;
                    };
                    if !push_value_frame_checked(value, &mut stack) {
                        return false;
                    }
                }
            }
            Frame::Array(ArrayState::Value) => {
                stack[index] = Frame::Array(ArrayState::CommaOrEnd);
                let Some(value) = parse_value_start(input, &mut cursor) else {
                    return false;
                };
                if !push_value_frame_checked(value, &mut stack) {
                    return false;
                }
            }
            Frame::Array(ArrayState::CommaOrEnd) => match input.get(cursor) {
                Some(b',') => {
                    cursor += 1;
                    stack[index] = Frame::Array(ArrayState::Value);
                }
                Some(b']') => {
                    cursor += 1;
                    stack.pop();
                }
                _ => return false,
            },
            Frame::Object(ObjectState::FirstKeyOrEnd) => {
                if input.get(cursor) == Some(&b'}') {
                    cursor += 1;
                    stack.pop();
                } else if parse_json_string(input, &mut cursor) {
                    stack[index] = Frame::Object(ObjectState::Colon);
                } else {
                    return false;
                }
            }
            Frame::Object(ObjectState::Key) => {
                if !parse_json_string(input, &mut cursor) {
                    return false;
                }
                stack[index] = Frame::Object(ObjectState::Colon);
            }
            Frame::Object(ObjectState::Colon) => {
                if input.get(cursor) != Some(&b':') {
                    return false;
                }
                cursor += 1;
                stack[index] = Frame::Object(ObjectState::Value);
            }
            Frame::Object(ObjectState::Value) => {
                stack[index] = Frame::Object(ObjectState::CommaOrEnd);
                let Some(value) = parse_value_start(input, &mut cursor) else {
                    return false;
                };
                if !push_value_frame_checked(value, &mut stack) {
                    return false;
                }
            }
            Frame::Object(ObjectState::CommaOrEnd) => match input.get(cursor) {
                Some(b',') => {
                    cursor += 1;
                    stack[index] = Frame::Object(ObjectState::Key);
                }
                Some(b'}') => {
                    cursor += 1;
                    stack.pop();
                }
                _ => return false,
            },
        }
    }
}

fn push_value_frame(value: ValueStart, stack: &mut Vec<Frame>) -> bool {
    match value {
        ValueStart::Scalar => false,
        ValueStart::Array => {
            stack.push(Frame::Array(ArrayState::FirstOrEnd));
            true
        }
        ValueStart::Object => {
            stack.push(Frame::Object(ObjectState::FirstKeyOrEnd));
            true
        }
    }
}

fn push_value_frame_checked(value: ValueStart, stack: &mut Vec<Frame>) -> bool {
    match value {
        ValueStart::Scalar => true,
        ValueStart::Array if stack.len() < MAX_JSON_DEPTH => {
            stack.push(Frame::Array(ArrayState::FirstOrEnd));
            true
        }
        ValueStart::Object if stack.len() < MAX_JSON_DEPTH => {
            stack.push(Frame::Object(ObjectState::FirstKeyOrEnd));
            true
        }
        ValueStart::Array | ValueStart::Object => false,
    }
}

fn parse_value_start(input: &[u8], cursor: &mut usize) -> Option<ValueStart> {
    match input.get(*cursor).copied()? {
        b'{' => {
            *cursor += 1;
            Some(ValueStart::Object)
        }
        b'[' => {
            *cursor += 1;
            Some(ValueStart::Array)
        }
        b'"' if parse_json_string(input, cursor) => Some(ValueStart::Scalar),
        b't' if parse_literal(input, cursor, b"true") => Some(ValueStart::Scalar),
        b'f' if parse_literal(input, cursor, b"false") => Some(ValueStart::Scalar),
        b'n' if parse_literal(input, cursor, b"null") => Some(ValueStart::Scalar),
        b'-' | b'0'..=b'9' if parse_json_number(input, cursor) => Some(ValueStart::Scalar),
        _ => None,
    }
}

fn parse_literal(input: &[u8], cursor: &mut usize, literal: &[u8]) -> bool {
    if input.get(*cursor..*cursor + literal.len()) == Some(literal) {
        *cursor += literal.len();
        true
    } else {
        false
    }
}

fn parse_json_string(input: &[u8], cursor: &mut usize) -> bool {
    if input.get(*cursor) != Some(&b'"') {
        return false;
    }
    *cursor += 1;
    while let Some(byte) = input.get(*cursor).copied() {
        match byte {
            b'"' => {
                *cursor += 1;
                return true;
            }
            b'\\' => {
                *cursor += 1;
                let Some(escape) = input.get(*cursor).copied() else {
                    return false;
                };
                match escape {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        *cursor += 1;
                    }
                    b'u' => {
                        let Some(hex) = input.get(*cursor + 1..*cursor + 5) else {
                            return false;
                        };
                        if !hex.iter().all(u8::is_ascii_hexdigit) {
                            return false;
                        }
                        *cursor += 5;
                    }
                    _ => return false,
                }
            }
            0x00..=0x1f => return false,
            _ => *cursor += 1,
        }
    }
    false
}

fn parse_json_number(input: &[u8], cursor: &mut usize) -> bool {
    let mut index = *cursor;
    if input.get(index) == Some(&b'-') {
        index += 1;
    }
    match input.get(index) {
        Some(b'0') => index += 1,
        Some(b'1'..=b'9') => {
            index += 1;
            while input.get(index).is_some_and(u8::is_ascii_digit) {
                index += 1;
            }
        }
        _ => return false,
    }
    if input.get(index) == Some(&b'.') {
        index += 1;
        let fraction = index;
        while input.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == fraction {
            return false;
        }
    }
    if input
        .get(index)
        .is_some_and(|byte| matches!(byte, b'e' | b'E'))
    {
        index += 1;
        if input
            .get(index)
            .is_some_and(|byte| matches!(byte, b'+' | b'-'))
        {
            index += 1;
        }
        let exponent = index;
        while input.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == exponent {
            return false;
        }
    }
    *cursor = index;
    true
}
