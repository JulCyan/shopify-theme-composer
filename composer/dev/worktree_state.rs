use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::fd::IntoRawFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

use cap_std::ambient_authority;
use cap_std::fs::{
    Dir, DirBuilder, DirBuilderExt as _, Metadata, MetadataExt as _, OpenOptions,
    OpenOptionsExt as _, Permissions, PermissionsExt as _,
};
use serde::{Deserialize, Serialize};
use unicode_general_category::{GeneralCategory, UNICODE_VERSION, get_general_category};

use super::DevError;

pub const WORKTREE_STATE_RELATIVE_PATH: &str = ".runtime/shopify/worktree-dev.json";
const STATE_VERSION: u32 = 2;
const MAX_CONTEXT_RUNES: usize = 50;
const STATE_PARENT_RELATIVE: &str = ".runtime/shopify";
const STATE_NAME: &str = "worktree-dev.json";
const _: [(); 15] = [(); UNICODE_VERSION.0 as usize];
const _: [(); 0] = [(); UNICODE_VERSION.1 as usize];
const _: [(); 0] = [(); UNICODE_VERSION.2 as usize];

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WorktreeState {
    version: u32,
    id: String,
    development_context: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    ports: BTreeMap<String, u16>,
}

#[derive(Deserialize)]
struct ParsedWorktreeState {
    version: u32,
    id: String,
    development_context: String,
    #[serde(default)]
    ports: Option<BTreeMap<String, u16>>,
}

impl WorktreeState {
    pub const fn version(&self) -> u32 {
        self.version
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn identity_prefix(&self) -> &str {
        &self.id[..16]
    }

    pub fn environment_prefix(&self) -> &str {
        &self.id[..12]
    }

    pub fn context_prefix(&self) -> &str {
        &self.id[..6]
    }

    pub fn development_context(&self) -> &str {
        &self.development_context
    }

    pub fn ports(&self) -> &BTreeMap<String, u16> {
        &self.ports
    }

    pub fn set_port(&mut self, store: &str, port: u16) -> Result<(), DevError> {
        validate_safe_segment(store)?;
        if port == 0 {
            return Err(invalid_state("port must be between 1 and 65535"));
        }
        self.ports.insert(store.to_owned(), port);
        Ok(())
    }

    fn validate(&self) -> Result<(), DevError> {
        if self.version != STATE_VERSION {
            return Err(invalid_state("version must be exactly 2"));
        }
        if self.id.len() != 32
            || !self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(invalid_state(
                "id must be exactly 32 lowercase ASCII hex characters",
            ));
        }

        let expected_prefix = format!("Development ({}-", self.context_prefix());
        let label = self
            .development_context
            .strip_prefix(&expected_prefix)
            .and_then(|value| value.strip_suffix(')'))
            .ok_or_else(|| invalid_state("development_context must use the ID-derived prefix"))?;
        if label.is_empty()
            || self.development_context.chars().count() > MAX_CONTEXT_RUNES
            || !label.chars().all(is_safe_hostname_character)
        {
            return Err(invalid_state(
                "development_context must contain a nonempty bounded safe hostname label",
            ));
        }
        for (store, port) in &self.ports {
            validate_safe_segment(store)?;
            if *port == 0 {
                return Err(invalid_state("port must be between 1 and 65535"));
            }
        }
        Ok(())
    }
}

pub fn parse_worktree_state(bytes: &[u8]) -> Result<WorktreeState, DevError> {
    let parsed: ParsedWorktreeState = serde_json::from_slice(bytes)
        .map_err(|error| invalid_state(format!("worktree v2 state is not valid JSON: {error}")))?;
    let state = WorktreeState {
        version: parsed.version,
        id: parsed.id,
        development_context: parsed.development_context,
        ports: parsed.ports.unwrap_or_default(),
    };
    state.validate()?;
    Ok(state)
}

pub fn render_worktree_state(state: &WorktreeState) -> Result<Vec<u8>, DevError> {
    state.validate()?;
    let mut bytes = serde_json::to_vec_pretty(state).map_err(|error| {
        invalid_state(format!("worktree v2 state could not be rendered: {error}"))
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn new_worktree_state(identity: [u8; 16], hostname: &[u8]) -> WorktreeState {
    let mut id = String::with_capacity(32);
    for byte in identity {
        write!(id, "{byte:02x}").expect("writing to String cannot fail");
    }
    let first_label = hostname
        .split(|byte| *byte == b'.')
        .next()
        .unwrap_or_default();
    let mut safe_label = sanitize_hostname_bytes(first_label);
    if safe_label.is_empty() {
        safe_label.push_str("unknown");
    }
    let prefix = format!("Development ({}-", &id[..6]);
    let available = MAX_CONTEXT_RUNES - prefix.chars().count() - 1;
    let safe_label = safe_label.chars().take(available).collect::<String>();
    WorktreeState {
        version: STATE_VERSION,
        id,
        development_context: format!("{prefix}{safe_label})"),
        ports: BTreeMap::new(),
    }
}

fn sanitize_hostname_bytes(mut bytes: &[u8]) -> String {
    let mut sanitized = String::new();
    while !bytes.is_empty() {
        match std::str::from_utf8(bytes) {
            Ok(valid) => {
                sanitized.extend(valid.chars().map(|character| {
                    if is_safe_hostname_character(character) {
                        character
                    } else {
                        '-'
                    }
                }));
                break;
            }
            Err(error) => {
                let valid_up_to = error.valid_up_to();
                let valid = std::str::from_utf8(&bytes[..valid_up_to])
                    .expect("valid_up_to identifies a valid UTF-8 prefix");
                sanitized.extend(valid.chars().map(|character| {
                    if is_safe_hostname_character(character) {
                        character
                    } else {
                        '-'
                    }
                }));
                bytes = &bytes[valid_up_to..];
                if !bytes.is_empty() {
                    sanitized.push('-');
                    bytes = &bytes[1..];
                }
            }
        }
    }
    sanitized
}

fn is_safe_hostname_character(character: char) -> bool {
    character == '-'
        || matches!(
            get_general_category(character),
            GeneralCategory::UppercaseLetter
                | GeneralCategory::LowercaseLetter
                | GeneralCategory::TitlecaseLetter
                | GeneralCategory::ModifierLetter
                | GeneralCategory::OtherLetter
                | GeneralCategory::NonspacingMark
                | GeneralCategory::SpacingMark
                | GeneralCategory::EnclosingMark
                | GeneralCategory::DecimalNumber
                | GeneralCategory::LetterNumber
                | GeneralCategory::OtherNumber
        )
}

fn validate_safe_segment(value: &str) -> Result<(), DevError> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(invalid_state("port store key must be a safe ASCII segment"));
    }
    Ok(())
}

fn invalid_state(context: impl Into<String>) -> DevError {
    DevError::new("dev-worktree-state-invalid", context)
}

pub fn load_or_create_worktree_state(root: impl AsRef<Path>) -> Result<WorktreeState, DevError> {
    load_or_create_worktree_state_with_sources(
        root,
        || {
            let mut identity = [0_u8; 16];
            getrandom::fill(&mut identity).map_err(io::Error::other)?;
            Ok(identity)
        },
        hostname::get,
    )
}

pub fn write_worktree_state(root: impl AsRef<Path>, state: &WorktreeState) -> Result<(), DevError> {
    write_worktree_state_with_hook(root, state, |_, paths| {
        let _ = (&paths.state, &paths.temporary);
        Ok(())
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum WorktreeStateWriteEvent {
    ParentDirectoryCreateRequested { relative: PathBuf, mode: u32 },
    TempCreated,
    BytesWritten,
    ModeSet { mode: u32 },
    FileSynced,
    FileClosed,
    BeforeTargetIdentityVerification,
    TargetIdentityVerified,
    BeforeRename,
    Renamed,
}

#[derive(Clone, Debug)]
struct WorktreeStateWritePaths {
    state: PathBuf,
    temporary: Option<PathBuf>,
}

trait StateFileOperations {
    fn create_parent_directory(
        &mut self,
        directory: &Dir,
        name: &OsStr,
        mode: u32,
    ) -> io::Result<()>;

    fn fill_temporary_name(&mut self, random: &mut [u8; 16]) -> io::Result<()>;

    fn sync_all(&mut self, file: &cap_std::fs::File) -> io::Result<()>;

    fn close(&mut self, file: cap_std::fs::File) -> Result<(), String>;
}

trait StatePrimitives {
    fn create_parent_directory(
        &mut self,
        directory: &Dir,
        name: &OsStr,
        mode: u32,
    ) -> io::Result<()>;

    fn sync_all(&mut self, file: &cap_std::fs::File) -> io::Result<()>;

    fn close(&mut self, file: cap_std::fs::File) -> Result<(), String>;
}

struct OsStatePrimitives;

impl StatePrimitives for OsStatePrimitives {
    fn create_parent_directory(
        &mut self,
        directory: &Dir,
        name: &OsStr,
        mode: u32,
    ) -> io::Result<()> {
        let mut builder = DirBuilder::new();
        builder.mode(mode);
        directory.create_dir_with(name, &builder)
    }

    fn sync_all(&mut self, file: &cap_std::fs::File) -> io::Result<()> {
        file.sync_all()
    }

    fn close(&mut self, file: cap_std::fs::File) -> Result<(), String> {
        let raw_fd = file.into_std().into_raw_fd();
        // SAFETY: `into_raw_fd` transfers the sole owned descriptor here, and
        // `try_close` invalidates it on both success and failure.
        unsafe { rustix::io::try_close(raw_fd) }.map_err(|error| error.to_string())
    }
}

struct ProductionStateFileOperations<P = OsStatePrimitives> {
    primitives: P,
}

impl ProductionStateFileOperations {
    fn new() -> Self {
        Self {
            primitives: OsStatePrimitives,
        }
    }
}

impl<P> ProductionStateFileOperations<P> {
    #[cfg(test)]
    fn with_primitives(primitives: P) -> Self {
        Self { primitives }
    }
}

impl<P> StateFileOperations for ProductionStateFileOperations<P>
where
    P: StatePrimitives,
{
    fn create_parent_directory(
        &mut self,
        directory: &Dir,
        name: &OsStr,
        mode: u32,
    ) -> io::Result<()> {
        self.primitives
            .create_parent_directory(directory, name, mode)
    }

    fn fill_temporary_name(&mut self, random: &mut [u8; 16]) -> io::Result<()> {
        getrandom::fill(random).map_err(io::Error::other)
    }

    fn sync_all(&mut self, file: &cap_std::fs::File) -> io::Result<()> {
        self.primitives.sync_all(file)
    }

    fn close(&mut self, file: cap_std::fs::File) -> Result<(), String> {
        self.primitives.close(file)
    }
}

impl WorktreeStateWritePaths {
    #[cfg(test)]
    fn state(&self) -> &Path {
        &self.state
    }

    #[cfg(test)]
    fn temporary(&self) -> Option<&Path> {
        self.temporary.as_deref()
    }
}

fn load_or_create_worktree_state_with_sources<I, H>(
    root: impl AsRef<Path>,
    identity_source: I,
    hostname_source: H,
) -> Result<WorktreeState, DevError>
where
    I: FnOnce() -> io::Result<[u8; 16]>,
    H: FnOnce() -> io::Result<OsString>,
{
    let root_path = root.as_ref().to_path_buf();
    let root_context = open_root(&root_path)?;
    let mut no_hook = |_: &WorktreeStateWriteEvent, _: &WorktreeStateWritePaths| Ok(());
    let mut operations = ProductionStateFileOperations::new();
    let existing_parent = open_state_parent(root_context, false, &mut operations, &mut no_hook)?;
    if let Some(parent) = existing_parent.as_ref()
        && let TargetObservation::Regular(identity) = inspect_target(parent)?
    {
        return read_existing_state(parent, identity);
    }

    let identity = identity_source().map_err(|error| {
        DevError::new(
            "dev-worktree-state-identity-failed",
            format!("generate worktree identity: {error}"),
        )
    })?;
    let hostname = hostname_source().map_err(|error| {
        DevError::new(
            "dev-worktree-state-hostname-failed",
            format!("read local hostname: {error}"),
        )
    })?;
    let state = new_worktree_state(identity, hostname.as_os_str().as_bytes());
    let bytes = render_worktree_state(&state)?;
    let parent = match existing_parent {
        Some(parent) => parent,
        None => {
            let root_context = open_root(&root_path)?;
            open_state_parent(root_context, true, &mut operations, &mut no_hook)?
                .ok_or_else(|| path_unsafe("worktree state parent was not created"))?
        }
    };
    atomic_write_state(
        &parent,
        &state,
        &bytes,
        TargetObservation::Missing,
        &mut no_hook,
    )?;
    Ok(state)
}

fn write_worktree_state_with_hook<F>(
    root: impl AsRef<Path>,
    state: &WorktreeState,
    hook: F,
) -> Result<(), DevError>
where
    F: FnMut(&WorktreeStateWriteEvent, &WorktreeStateWritePaths) -> Result<(), String>,
{
    let mut operations = ProductionStateFileOperations::new();
    write_worktree_state_with_hook_and_operations(root, state, &mut operations, hook)
}

fn write_worktree_state_with_hook_and_operations<F, O>(
    root: impl AsRef<Path>,
    state: &WorktreeState,
    operations: &mut O,
    mut hook: F,
) -> Result<(), DevError>
where
    F: FnMut(&WorktreeStateWriteEvent, &WorktreeStateWritePaths) -> Result<(), String>,
    O: StateFileOperations,
{
    let bytes = render_worktree_state(state)?;
    let root = open_root(root.as_ref())?;
    let parent = open_state_parent(root, true, operations, &mut hook)?
        .ok_or_else(|| path_unsafe("worktree state parent was not created"))?;
    let prior = inspect_target(&parent)?;
    atomic_write_state_with_operations(&parent, state, &bytes, prior, operations, &mut hook)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ObjectKind {
    Directory,
    File,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    kind: ObjectKind,
}

impl FileIdentity {
    fn capture(metadata: &Metadata, expected: ObjectKind) -> Result<Self, String> {
        if metadata.is_symlink() {
            return Err("symlink is forbidden".to_owned());
        }
        let kind = if metadata.is_dir() {
            ObjectKind::Directory
        } else if metadata.is_file() {
            ObjectKind::File
        } else {
            return Err("non-regular filesystem object is forbidden".to_owned());
        };
        if kind != expected {
            return Err(match expected {
                ObjectKind::Directory => "expected a real directory".to_owned(),
                ObjectKind::File => "expected a regular file".to_owned(),
            });
        }
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            kind,
        })
    }

    fn verify(self, metadata: &Metadata, expected: ObjectKind) -> Result<(), String> {
        let current = Self::capture(metadata, expected)?;
        if current != self {
            return Err("filesystem object identity changed".to_owned());
        }
        Ok(())
    }
}

struct RootContext {
    path: PathBuf,
    directory: Dir,
    identity: FileIdentity,
}

impl RootContext {
    fn verify(&self) -> Result<(), String> {
        let ambient = fs::symlink_metadata(&self.path)
            .map(Metadata::from_just_metadata)
            .map_err(|error| format!("inspect project root path: {error}"))?;
        self.identity.verify(&ambient, ObjectKind::Directory)?;
        let opened = self
            .directory
            .dir_metadata()
            .map_err(|error| format!("inspect project root handle: {error}"))?;
        self.identity.verify(&opened, ObjectKind::Directory)
    }
}

struct StateParent {
    root: RootContext,
    directory: Dir,
    chain: Vec<(PathBuf, FileIdentity)>,
}

impl StateParent {
    fn state_path(&self) -> PathBuf {
        self.root.path.join(WORKTREE_STATE_RELATIVE_PATH)
    }

    fn temporary_path(&self, name: &OsStr) -> PathBuf {
        self.root.path.join(STATE_PARENT_RELATIVE).join(name)
    }

    fn verify(&self) -> Result<(), String> {
        self.root.verify()?;
        for (relative, identity) in &self.chain {
            let metadata = self
                .root
                .directory
                .symlink_metadata(relative)
                .map_err(|error| {
                    format!(
                        "inspect worktree state ancestor {}: {error}",
                        relative.display()
                    )
                })?;
            identity.verify(&metadata, ObjectKind::Directory)?;
        }
        let expected = self
            .chain
            .last()
            .map(|(_, identity)| *identity)
            .ok_or_else(|| "worktree state parent must remain below project root".to_owned())?;
        let opened = self
            .directory
            .dir_metadata()
            .map_err(|error| format!("inspect worktree state parent handle: {error}"))?;
        expected.verify(&opened, ObjectKind::Directory)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TargetObservation {
    Missing,
    Regular(FileIdentity),
}

fn open_root(path: &Path) -> Result<RootContext, DevError> {
    if !path.is_absolute() {
        return Err(path_unsafe("project root must be an absolute path"));
    }
    let before = fs::symlink_metadata(path)
        .map(Metadata::from_just_metadata)
        .map_err(|error| path_unsafe(format!("inspect project root: {error}")))?;
    let identity = FileIdentity::capture(&before, ObjectKind::Directory)
        .map_err(|reason| path_unsafe(format!("project root: {reason}")))?;
    let directory = Dir::open_ambient_dir(path, ambient_authority())
        .map_err(|error| path_unsafe(format!("open project root: {error}")))?;
    let opened = directory
        .dir_metadata()
        .map_err(|error| path_unsafe(format!("inspect project root handle: {error}")))?;
    identity
        .verify(&opened, ObjectKind::Directory)
        .map_err(|reason| path_unsafe(format!("project root: {reason}")))?;
    let root = RootContext {
        path: path.to_path_buf(),
        directory,
        identity,
    };
    root.verify()
        .map_err(|reason| path_unsafe(format!("project root: {reason}")))?;
    Ok(root)
}

fn open_state_parent<F, O>(
    root: RootContext,
    create: bool,
    operations: &mut O,
    hook: &mut F,
) -> Result<Option<StateParent>, DevError>
where
    F: FnMut(&WorktreeStateWriteEvent, &WorktreeStateWritePaths) -> Result<(), String>,
    O: StateFileOperations,
{
    let mut directory = root
        .directory
        .try_clone()
        .map_err(|error| path_unsafe(format!("clone project root capability: {error}")))?;
    let mut relative = PathBuf::new();
    let mut chain = Vec::new();
    for name in [OsStr::new(".runtime"), OsStr::new("shopify")] {
        relative.push(name);
        let metadata = match directory.symlink_metadata(name) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let paths = WorktreeStateWritePaths {
                    state: root.path.join(WORKTREE_STATE_RELATIVE_PATH),
                    temporary: None,
                };
                hook(
                    &WorktreeStateWriteEvent::ParentDirectoryCreateRequested {
                        relative: relative.clone(),
                        mode: 0o755,
                    },
                    &paths,
                )
                .map_err(|context| write_failed(format!("parent creation hook: {context}")))?;
                match operations.create_parent_directory(&directory, name, 0o755) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        return Err(path_unsafe(format!(
                            "create worktree state ancestor {}: {error}",
                            relative.display()
                        )));
                    }
                }
                directory.symlink_metadata(name).map_err(|error| {
                    path_unsafe(format!(
                        "inspect raced worktree state ancestor {}: {error}",
                        relative.display()
                    ))
                })?
            }
            Err(error) => {
                return Err(path_unsafe(format!(
                    "inspect worktree state ancestor {}: {error}",
                    relative.display()
                )));
            }
        };
        let identity = FileIdentity::capture(&metadata, ObjectKind::Directory)
            .map_err(|reason| path_unsafe(format!("{}: {reason}", relative.display())))?;
        let child = directory.open_dir(name).map_err(|error| {
            path_unsafe(format!(
                "open worktree state ancestor {}: {error}",
                relative.display()
            ))
        })?;
        let opened = child.dir_metadata().map_err(|error| {
            path_unsafe(format!(
                "inspect worktree state ancestor handle {}: {error}",
                relative.display()
            ))
        })?;
        identity
            .verify(&opened, ObjectKind::Directory)
            .map_err(|reason| path_unsafe(format!("{}: {reason}", relative.display())))?;
        let current = directory.symlink_metadata(name).map_err(|error| {
            path_unsafe(format!(
                "verify worktree state ancestor {}: {error}",
                relative.display()
            ))
        })?;
        identity
            .verify(&current, ObjectKind::Directory)
            .map_err(|reason| path_unsafe(format!("{}: {reason}", relative.display())))?;
        chain.push((relative.clone(), identity));
        directory = child;
    }
    let parent = StateParent {
        root,
        directory,
        chain,
    };
    parent
        .verify()
        .map_err(|reason| path_unsafe(format!("worktree state parent: {reason}")))?;
    Ok(Some(parent))
}

fn inspect_target(parent: &StateParent) -> Result<TargetObservation, DevError> {
    parent
        .verify()
        .map_err(|reason| path_unsafe(format!("worktree state parent: {reason}")))?;
    match parent.directory.symlink_metadata(STATE_NAME) {
        Ok(metadata) => FileIdentity::capture(&metadata, ObjectKind::File)
            .map(TargetObservation::Regular)
            .map_err(|reason| path_unsafe(format!("worktree state path: {reason}"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(TargetObservation::Missing),
        Err(error) => Err(path_unsafe(format!("inspect worktree state path: {error}"))),
    }
}

fn read_existing_state(
    parent: &StateParent,
    identity: FileIdentity,
) -> Result<WorktreeState, DevError> {
    parent
        .verify()
        .map_err(|reason| path_unsafe(format!("worktree state parent: {reason}")))?;
    let mut file = parent
        .directory
        .open(STATE_NAME)
        .map_err(|error| read_failed(format!("open {}: {error}", parent.state_path().display())))?;
    let opened = file
        .metadata()
        .map_err(|error| read_failed(format!("inspect opened state: {error}")))?;
    identity
        .verify(&opened, ObjectKind::File)
        .map_err(|reason| path_unsafe(format!("opened worktree state: {reason}")))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| read_failed(format!("read {}: {error}", parent.state_path().display())))?;
    let after_handle = file
        .metadata()
        .map_err(|error| read_failed(format!("reinspect opened state: {error}")))?;
    identity
        .verify(&after_handle, ObjectKind::File)
        .map_err(|reason| path_unsafe(format!("opened worktree state: {reason}")))?;
    let after_path = parent
        .directory
        .symlink_metadata(STATE_NAME)
        .map_err(|error| path_unsafe(format!("reinspect worktree state path: {error}")))?;
    identity
        .verify(&after_path, ObjectKind::File)
        .map_err(|reason| path_unsafe(format!("worktree state path: {reason}")))?;
    parent
        .verify()
        .map_err(|reason| path_unsafe(format!("worktree state parent: {reason}")))?;
    parse_worktree_state(&bytes)
}

fn atomic_write_state<F>(
    parent: &StateParent,
    _state: &WorktreeState,
    bytes: &[u8],
    prior: TargetObservation,
    hook: &mut F,
) -> Result<(), DevError>
where
    F: FnMut(&WorktreeStateWriteEvent, &WorktreeStateWritePaths) -> Result<(), String>,
{
    let mut operations = ProductionStateFileOperations::new();
    atomic_write_state_with_operations(parent, _state, bytes, prior, &mut operations, hook)
}

fn atomic_write_state_with_operations<F, O>(
    parent: &StateParent,
    _state: &WorktreeState,
    bytes: &[u8],
    prior: TargetObservation,
    operations: &mut O,
    hook: &mut F,
) -> Result<(), DevError>
where
    F: FnMut(&WorktreeStateWriteEvent, &WorktreeStateWritePaths) -> Result<(), String>,
    O: StateFileOperations,
{
    parent
        .verify()
        .map_err(|reason| write_failed(format!("verify state parent: {reason}")))?;
    verify_target_observation(parent, prior)
        .map_err(|reason| write_failed(format!("verify initial state target: {reason}")))?;
    let (temporary_name, mut file, temporary_identity) = allocate_temporary(parent, operations)?;
    let paths = WorktreeStateWritePaths {
        state: parent.state_path(),
        temporary: Some(parent.temporary_path(&temporary_name)),
    };
    let mut committed = false;
    let operation = (|| -> Result<(), String> {
        hook(&WorktreeStateWriteEvent::TempCreated, &paths)?;
        verify_temporary(parent, &temporary_name, temporary_identity)?;
        file.write_all(bytes)
            .map_err(|error| format!("write temporary state: {error}"))?;
        hook(&WorktreeStateWriteEvent::BytesWritten, &paths)?;
        verify_temporary(parent, &temporary_name, temporary_identity)?;
        file.set_permissions(Permissions::from_mode(0o644))
            .map_err(|error| format!("set temporary state mode: {error}"))?;
        let mode = file
            .metadata()
            .map_err(|error| format!("inspect temporary state mode: {error}"))?
            .mode()
            & 0o7777;
        if mode != 0o644 {
            return Err("temporary state mode is not 0644".to_owned());
        }
        hook(&WorktreeStateWriteEvent::ModeSet { mode: 0o644 }, &paths)?;
        verify_temporary(parent, &temporary_name, temporary_identity)?;
        operations
            .sync_all(&file)
            .map_err(|error| format!("sync temporary state: {error}"))?;
        hook(&WorktreeStateWriteEvent::FileSynced, &paths)?;
        verify_temporary(parent, &temporary_name, temporary_identity)?;
        operations
            .close(file)
            .map_err(|error| format!("close temporary state: {error}"))?;
        hook(&WorktreeStateWriteEvent::FileClosed, &paths)?;
        verify_temporary(parent, &temporary_name, temporary_identity)?;
        hook(
            &WorktreeStateWriteEvent::BeforeTargetIdentityVerification,
            &paths,
        )?;
        verify_target_observation(parent, prior)?;
        hook(&WorktreeStateWriteEvent::TargetIdentityVerified, &paths)?;
        hook(&WorktreeStateWriteEvent::BeforeRename, &paths)?;
        verify_temporary_payload(parent, &temporary_name, temporary_identity, bytes)?;
        verify_target_observation(parent, prior)?;
        parent
            .directory
            .rename(&temporary_name, &parent.directory, STATE_NAME)
            .map_err(|error| format!("rename temporary state: {error}"))?;
        committed = true;
        hook(&WorktreeStateWriteEvent::Renamed, &paths)?;
        verify_published_state(parent, temporary_identity, bytes)?;
        Ok(())
    })();
    if let Err(context) = operation {
        if committed {
            return Err(write_failed(format!(
                "{context}; state rename already committed and target was retained"
            )));
        }
        return match cleanup_temporary(parent, &temporary_name, temporary_identity) {
            Ok(()) => Err(write_failed(context)),
            Err(cleanup) => Err(write_failed(format!(
                "{context}; temporary cleanup stopped: {cleanup}"
            ))),
        };
    }
    Ok(())
}

fn allocate_temporary<O>(
    parent: &StateParent,
    operations: &mut O,
) -> Result<(OsString, cap_std::fs::File, FileIdentity), DevError>
where
    O: StateFileOperations,
{
    for _ in 0..32 {
        parent
            .verify()
            .map_err(|reason| write_failed(format!("verify state parent: {reason}")))?;
        let mut random = [0_u8; 16];
        operations
            .fill_temporary_name(&mut random)
            .map_err(|error| write_failed(format!("generate temporary state name: {error}")))?;
        let mut suffix = String::with_capacity(32);
        for byte in random {
            write!(suffix, "{byte:02x}").expect("writing to String cannot fail");
        }
        let name = OsString::from(format!(".worktree-dev.json.tmp-{suffix}"));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true).mode(0o600);
        let file = match parent.directory.open_with(&name, &options) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(write_failed(format!("create temporary state: {error}")));
            }
        };
        let metadata = file
            .metadata()
            .map_err(|error| write_failed(format!("inspect temporary state: {error}")))?;
        let identity = FileIdentity::capture(&metadata, ObjectKind::File)
            .map_err(|reason| write_failed(format!("temporary state: {reason}")))?;
        verify_temporary(parent, &name, identity)
            .map_err(|reason| write_failed(format!("verify temporary state: {reason}")))?;
        return Ok((name, file, identity));
    }
    Err(write_failed(
        "could not allocate an unoccupied same-directory temporary state path",
    ))
}

fn verify_temporary(
    parent: &StateParent,
    name: &OsStr,
    identity: FileIdentity,
) -> Result<(), String> {
    parent.verify()?;
    let metadata = parent
        .directory
        .symlink_metadata(name)
        .map_err(|error| format!("inspect temporary state path: {error}"))?;
    identity.verify(&metadata, ObjectKind::File)
}

fn verify_temporary_payload(
    parent: &StateParent,
    name: &OsStr,
    identity: FileIdentity,
    expected: &[u8],
) -> Result<(), String> {
    parent.verify()?;
    let mut file = parent
        .directory
        .open(name)
        .map_err(|error| format!("open temporary state for proof: {error}"))?;
    let opened = file
        .metadata()
        .map_err(|error| format!("inspect temporary state proof handle: {error}"))?;
    identity.verify(&opened, ObjectKind::File)?;
    if opened.mode() & 0o7777 != 0o644 {
        return Err("temporary state proof mode is not 0644".to_owned());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| format!("read temporary state for proof: {error}"))?;
    let after_handle = file
        .metadata()
        .map_err(|error| format!("reinspect temporary state proof handle: {error}"))?;
    identity.verify(&after_handle, ObjectKind::File)?;
    let after_path = parent
        .directory
        .symlink_metadata(name)
        .map_err(|error| format!("reinspect temporary state proof path: {error}"))?;
    identity.verify(&after_path, ObjectKind::File)?;
    if bytes != expected {
        return Err("temporary state bytes changed before rename".to_owned());
    }
    Ok(())
}

fn verify_target_observation(
    parent: &StateParent,
    expected: TargetObservation,
) -> Result<(), String> {
    parent.verify()?;
    match (expected, parent.directory.symlink_metadata(STATE_NAME)) {
        (TargetObservation::Missing, Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            Ok(())
        }
        (TargetObservation::Missing, Ok(_)) => {
            Err("initially missing state target became occupied".to_owned())
        }
        (TargetObservation::Missing, Err(error)) => {
            Err(format!("inspect initially missing state target: {error}"))
        }
        (TargetObservation::Regular(identity), Ok(metadata)) => {
            identity.verify(&metadata, ObjectKind::File)
        }
        (TargetObservation::Regular(_), Err(error)) => {
            Err(format!("inspect initial regular state target: {error}"))
        }
    }
}

fn verify_published_state(
    parent: &StateParent,
    identity: FileIdentity,
    expected: &[u8],
) -> Result<(), String> {
    parent.verify()?;
    let metadata = parent
        .directory
        .symlink_metadata(STATE_NAME)
        .map_err(|error| format!("inspect published state: {error}"))?;
    identity.verify(&metadata, ObjectKind::File)?;
    if metadata.mode() & 0o7777 != 0o644 {
        return Err("published state mode is not 0644".to_owned());
    }
    let mut file = parent
        .directory
        .open(STATE_NAME)
        .map_err(|error| format!("open published state: {error}"))?;
    let opened = file
        .metadata()
        .map_err(|error| format!("inspect published state handle: {error}"))?;
    identity.verify(&opened, ObjectKind::File)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| format!("read published state: {error}"))?;
    let after = file
        .metadata()
        .map_err(|error| format!("reinspect published state handle: {error}"))?;
    identity.verify(&after, ObjectKind::File)?;
    if bytes != expected {
        return Err("published state bytes changed after rename".to_owned());
    }
    let final_path = parent
        .directory
        .symlink_metadata(STATE_NAME)
        .map_err(|error| format!("reinspect published state path: {error}"))?;
    identity.verify(&final_path, ObjectKind::File)?;
    parent.verify()
}

fn cleanup_temporary(
    parent: &StateParent,
    name: &OsStr,
    identity: FileIdentity,
) -> Result<(), String> {
    parent.verify()?;
    let metadata = match parent.directory.symlink_metadata(name) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("inspect temporary state for cleanup: {error}")),
    };
    identity
        .verify(&metadata, ObjectKind::File)
        .map_err(|reason| format!("temporary state identity is unproven: {reason}"))?;
    parent
        .directory
        .remove_file(name)
        .map_err(|error| format!("remove identity-proven temporary state: {error}"))
}

fn path_unsafe(context: impl Into<String>) -> DevError {
    DevError::new("dev-worktree-state-path-unsafe", context)
}

fn read_failed(context: impl Into<String>) -> DevError {
    DevError::new("dev-worktree-state-read-failed", context)
}

fn write_failed(context: impl Into<String>) -> DevError {
    DevError::new("dev-worktree-state-write-failed", context)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::fs;
    use std::io;
    use std::os::unix::ffi::OsStringExt as _;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
    use std::process::Command;
    use std::rc::Rc;
    use tempfile::TempDir;

    use super::*;

    const IDENTITY_BYTES: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd,
        0xef,
    ];

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum PrimitiveFailure {
        Sync,
        Close,
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum TransactionTrace {
        Hook(WorktreeStateWriteEvent),
        ParentDirectoryCreate { name: OsString, mode: u32 },
        SyncAll,
        Close,
    }

    struct RecordingFileOperations {
        trace: Rc<RefCell<Vec<TransactionTrace>>>,
        failure: Option<PrimitiveFailure>,
        temporary_names: VecDeque<[u8; 16]>,
    }

    struct RecordingStatePrimitives {
        trace: Rc<RefCell<Vec<TransactionTrace>>>,
        failure: Option<PrimitiveFailure>,
    }

    impl StatePrimitives for RecordingStatePrimitives {
        fn create_parent_directory(
            &mut self,
            directory: &Dir,
            name: &OsStr,
            mode: u32,
        ) -> io::Result<()> {
            self.trace
                .borrow_mut()
                .push(TransactionTrace::ParentDirectoryCreate {
                    name: name.to_owned(),
                    mode,
                });
            let mut builder = DirBuilder::new();
            builder.mode(mode);
            directory.create_dir_with(name, &builder)
        }

        fn sync_all(&mut self, file: &cap_std::fs::File) -> io::Result<()> {
            self.trace.borrow_mut().push(TransactionTrace::SyncAll);
            if self.failure == Some(PrimitiveFailure::Sync) {
                return Err(io::Error::other("synthetic primitive sync failure"));
            }
            file.sync_all()
        }

        fn close(&mut self, file: cap_std::fs::File) -> Result<(), String> {
            self.trace.borrow_mut().push(TransactionTrace::Close);
            drop(file);
            if self.failure == Some(PrimitiveFailure::Close) {
                return Err("synthetic primitive close failure".to_owned());
            }
            Ok(())
        }
    }

    impl StateFileOperations for RecordingFileOperations {
        fn create_parent_directory(
            &mut self,
            directory: &Dir,
            name: &OsStr,
            mode: u32,
        ) -> io::Result<()> {
            self.trace
                .borrow_mut()
                .push(TransactionTrace::ParentDirectoryCreate {
                    name: name.to_owned(),
                    mode,
                });
            let mut builder = DirBuilder::new();
            builder.mode(mode);
            directory.create_dir_with(name, &builder)
        }

        fn fill_temporary_name(&mut self, random: &mut [u8; 16]) -> io::Result<()> {
            let next = self
                .temporary_names
                .pop_front()
                .ok_or_else(|| io::Error::other("synthetic temporary names exhausted"))?;
            *random = next;
            Ok(())
        }

        fn sync_all(&mut self, file: &cap_std::fs::File) -> io::Result<()> {
            self.trace.borrow_mut().push(TransactionTrace::SyncAll);
            if self.failure == Some(PrimitiveFailure::Sync) {
                return Err(io::Error::other("synthetic sync failure"));
            }
            file.sync_all()
        }

        fn close(&mut self, file: cap_std::fs::File) -> Result<(), String> {
            self.trace.borrow_mut().push(TransactionTrace::Close);
            drop(file);
            if self.failure == Some(PrimitiveFailure::Close) {
                return Err("synthetic close failure".to_owned());
            }
            Ok(())
        }
    }

    impl RecordingFileOperations {
        fn new(
            trace: Rc<RefCell<Vec<TransactionTrace>>>,
            failure: Option<PrimitiveFailure>,
        ) -> Self {
            Self {
                trace,
                failure,
                temporary_names: VecDeque::from([[0x33; 16]]),
            }
        }

        fn with_temporary_names(
            trace: Rc<RefCell<Vec<TransactionTrace>>>,
            names: impl IntoIterator<Item = [u8; 16]>,
        ) -> Self {
            Self {
                trace,
                failure: None,
                temporary_names: names.into_iter().collect(),
            }
        }
    }

    fn state_path(root: &Path) -> PathBuf {
        root.join(WORKTREE_STATE_RELATIVE_PATH)
    }

    fn deterministic_state(root: &Path, hostname: &str) -> WorktreeState {
        load_or_create_worktree_state_with_sources(
            root,
            || Ok(IDENTITY_BYTES),
            || Ok(hostname.into()),
        )
        .expect("load or create deterministic state")
    }

    fn synthetic_state() -> WorktreeState {
        parse_worktree_state(
            b"{\"version\":2,\"id\":\"0123456789abcdef0123456789abcdef\",\"development_context\":\"Development (012345-alpha-host)\"}",
        )
        .expect("synthetic state")
    }

    #[test]
    fn generated_context_uses_unicode_15_marks_per_rune_replacement_and_rune_limit() {
        assert_eq!(unicode_general_category::UNICODE_VERSION, (15, 0, 0));

        let temp = TempDir::new().expect("temp root");
        let state = deterministic_state(temp.path(), "A_🙂 B.example.invalid");
        assert_eq!(state.development_context(), "Development (012345-A---B)");

        let temp = TempDir::new().expect("temp root");
        let state = deterministic_state(temp.path(), "A\u{0301}.example.invalid");
        assert_eq!(
            state.development_context(),
            "Development (012345-A\u{0301})"
        );

        let temp = TempDir::new().expect("temp root");
        let state = deterministic_state(temp.path(), "🙂🙂.example.invalid");
        assert_eq!(state.development_context(), "Development (012345---)");

        let temp = TempDir::new().expect("temp root");
        let state = load_or_create_worktree_state_with_sources(
            temp.path(),
            || Ok(IDENTITY_BYTES),
            || Ok(OsString::from_vec(b"A\xffB.example.invalid".to_vec())),
        )
        .expect("lossy hostname generation");
        assert_eq!(state.development_context(), "Development (012345-A-B)");

        let temp = TempDir::new().expect("temp root");
        let state = load_or_create_worktree_state_with_sources(
            temp.path(),
            || Ok(IDENTITY_BYTES),
            || {
                Ok(OsString::from_vec(
                    b"A\xf0\x90\x80B.example.invalid".to_vec(),
                ))
            },
        )
        .expect("bytewise invalid hostname generation");
        assert_eq!(state.development_context(), "Development (012345-A---B)");

        let temp = TempDir::new().expect("temp root");
        let state = deterministic_state(temp.path(), ".example.invalid");
        assert_eq!(state.development_context(), "Development (012345-unknown)");

        let temp = TempDir::new().expect("temp root");
        let hostname = format!("{}{}", "界".repeat(40), ".example.invalid");
        let state = deterministic_state(temp.path(), &hostname);
        assert_eq!(state.development_context().chars().count(), 50);
        assert_eq!(
            state.development_context(),
            format!("Development (012345-{})", "界".repeat(29))
        );
    }

    #[test]
    fn missing_state_is_created_before_ports_and_existing_context_never_regenerates() {
        let temp = TempDir::new().expect("temp root");
        let root = temp.path();
        let created = deterministic_state(root, "alpha-host.example.invalid");
        assert!(created.ports().is_empty());
        assert_eq!(
            fs::read(state_path(root)).expect("read created state"),
            b"{\n  \"version\": 2,\n  \"id\": \"0123456789abcdef0123456789abcdef\",\n  \"development_context\": \"Development (012345-alpha-host)\"\n}\n"
        );
        assert_eq!(
            fs::symlink_metadata(state_path(root))
                .expect("state metadata")
                .mode()
                & 0o7777,
            0o644
        );

        let loaded = load_or_create_worktree_state_with_sources(
            root,
            || -> io::Result<[u8; 16]> { panic!("existing state must not regenerate identity") },
            || -> io::Result<OsString> { panic!("existing state must not read hostname") },
        )
        .expect("load existing state");
        assert_eq!(loaded, created);
    }

    #[test]
    fn source_failures_are_categorized_before_state_or_parent_creation() {
        let temp = TempDir::new().expect("temp root");
        let error = load_or_create_worktree_state_with_sources(
            temp.path(),
            || Err(io::Error::other("synthetic entropy failure")),
            || Ok("alpha-host".into()),
        )
        .expect_err("entropy failure");
        assert_eq!(error.category(), "dev-worktree-state-identity-failed");
        assert!(!temp.path().join(".runtime").exists());

        let temp = TempDir::new().expect("temp root");
        let error = load_or_create_worktree_state_with_sources(
            temp.path(),
            || Ok(IDENTITY_BYTES),
            || Err(io::Error::other("synthetic hostname failure")),
        )
        .expect_err("hostname failure");
        assert_eq!(error.category(), "dev-worktree-state-hostname-failed");
        assert!(!temp.path().join(".runtime").exists());
    }

    #[test]
    fn atomic_writer_traces_requested_parent_mode_and_exact_same_directory_order() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let expected_parent = temp.path().join(".runtime/shopify");
        let mut events = Vec::new();

        write_worktree_state_with_hook(temp.path(), &state, |event, paths| {
            assert_eq!(paths.state(), state_path(temp.path()));
            if let Some(temporary) = paths.temporary() {
                assert_eq!(temporary.parent(), Some(expected_parent.as_path()));
                let name = temporary
                    .file_name()
                    .expect("temporary file name")
                    .to_string_lossy();
                let suffix = name
                    .strip_prefix(".worktree-dev.json.tmp-")
                    .expect("temporary prefix");
                assert_eq!(suffix.len(), 32);
                assert!(
                    suffix
                        .bytes()
                        .all(|byte| { byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) })
                );
            }
            if matches!(event, WorktreeStateWriteEvent::ModeSet { .. }) {
                assert_eq!(
                    fs::symlink_metadata(paths.temporary().expect("temporary path"))
                        .expect("temporary metadata")
                        .mode()
                        & 0o7777,
                    0o644
                );
            }
            events.push(event.clone());
            Ok(())
        })
        .expect("atomic write");

        assert_eq!(
            events,
            vec![
                WorktreeStateWriteEvent::ParentDirectoryCreateRequested {
                    relative: ".runtime".into(),
                    mode: 0o755,
                },
                WorktreeStateWriteEvent::ParentDirectoryCreateRequested {
                    relative: ".runtime/shopify".into(),
                    mode: 0o755,
                },
                WorktreeStateWriteEvent::TempCreated,
                WorktreeStateWriteEvent::BytesWritten,
                WorktreeStateWriteEvent::ModeSet { mode: 0o644 },
                WorktreeStateWriteEvent::FileSynced,
                WorktreeStateWriteEvent::FileClosed,
                WorktreeStateWriteEvent::BeforeTargetIdentityVerification,
                WorktreeStateWriteEvent::TargetIdentityVerified,
                WorktreeStateWriteEvent::BeforeRename,
                WorktreeStateWriteEvent::Renamed,
            ]
        );
    }

    #[test]
    fn sync_and_close_primitives_run_before_their_hooks_and_target_proof() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let trace = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingFileOperations::new(Rc::clone(&trace), None);
        let hook_trace = Rc::clone(&trace);

        write_worktree_state_with_hook_and_operations(
            temp.path(),
            &state,
            &mut operations,
            |event, _| {
                hook_trace
                    .borrow_mut()
                    .push(TransactionTrace::Hook(event.clone()));
                Ok(())
            },
        )
        .expect("atomic write");

        let relevant = trace
            .borrow()
            .iter()
            .filter(|entry| {
                matches!(
                    entry,
                    TransactionTrace::SyncAll
                        | TransactionTrace::Close
                        | TransactionTrace::Hook(WorktreeStateWriteEvent::ModeSet { .. })
                        | TransactionTrace::Hook(WorktreeStateWriteEvent::FileSynced)
                        | TransactionTrace::Hook(WorktreeStateWriteEvent::FileClosed)
                        | TransactionTrace::Hook(
                            WorktreeStateWriteEvent::BeforeTargetIdentityVerification
                        )
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            relevant,
            vec![
                TransactionTrace::Hook(WorktreeStateWriteEvent::ModeSet { mode: 0o644 }),
                TransactionTrace::SyncAll,
                TransactionTrace::Hook(WorktreeStateWriteEvent::FileSynced),
                TransactionTrace::Close,
                TransactionTrace::Hook(WorktreeStateWriteEvent::FileClosed),
                TransactionTrace::Hook(WorktreeStateWriteEvent::BeforeTargetIdentityVerification),
            ]
        );
    }

    #[test]
    fn production_adapter_delegates_mode_sync_and_close_and_propagates_failures() {
        let temp = TempDir::new().expect("temp root");
        let directory =
            Dir::open_ambient_dir(temp.path(), ambient_authority()).expect("open temp capability");
        let trace = Rc::new(RefCell::new(Vec::new()));
        let mut operations =
            ProductionStateFileOperations::with_primitives(RecordingStatePrimitives {
                trace: Rc::clone(&trace),
                failure: None,
            });
        operations
            .create_parent_directory(&directory, OsStr::new("child"), 0o755)
            .expect("create parent");
        let file = cap_std::fs::File::from_std(tempfile::tempfile().expect("temporary file"));
        operations.sync_all(&file).expect("sync file");
        operations.close(file).expect("close file");
        assert_eq!(
            *trace.borrow(),
            vec![
                TransactionTrace::ParentDirectoryCreate {
                    name: "child".into(),
                    mode: 0o755,
                },
                TransactionTrace::SyncAll,
                TransactionTrace::Close,
            ]
        );

        let mut sync_failure =
            ProductionStateFileOperations::with_primitives(RecordingStatePrimitives {
                trace: Rc::new(RefCell::new(Vec::new())),
                failure: Some(PrimitiveFailure::Sync),
            });
        let file = cap_std::fs::File::from_std(tempfile::tempfile().expect("temporary file"));
        let error = sync_failure.sync_all(&file).expect_err("sync failure");
        assert_eq!(error.kind(), io::ErrorKind::Other);

        let mut close_failure =
            ProductionStateFileOperations::with_primitives(RecordingStatePrimitives {
                trace: Rc::new(RefCell::new(Vec::new())),
                failure: Some(PrimitiveFailure::Close),
            });
        let file = cap_std::fs::File::from_std(tempfile::tempfile().expect("temporary file"));
        assert_eq!(
            close_failure.close(file).expect_err("close failure"),
            "synthetic primitive close failure"
        );
    }

    const PARENT_MODE_CHILD_ROOT: &str =
        "SHOPIFY_THEME_COMPOSER_TEST_WORKTREE_STATE_PARENT_MODE_ROOT";

    #[test]
    fn production_parent_mode_child() {
        let Some(root) = std::env::var_os(PARENT_MODE_CHILD_ROOT) else {
            return;
        };
        rustix::process::umask(rustix::fs::Mode::empty());
        write_worktree_state(PathBuf::from(&root), &synthetic_state()).expect("write state");
        for relative in [".runtime", STATE_PARENT_RELATIVE] {
            assert_eq!(
                fs::symlink_metadata(PathBuf::from(&root).join(relative))
                    .expect("created parent metadata")
                    .mode()
                    & 0o7777,
                0o755,
                "production parent primitive for {relative} must request 0755"
            );
        }
    }

    #[test]
    fn production_parent_builder_requests_0755_in_an_isolated_zero_umask_child() {
        let temp = TempDir::new().expect("temp root");
        let output = Command::new(std::env::current_exe().expect("current test executable"))
            .arg("--exact")
            .arg("dev::worktree_state::tests::production_parent_mode_child")
            .arg("--nocapture")
            .env(PARENT_MODE_CHILD_ROOT, temp.path())
            .output()
            .expect("run isolated parent-mode child");
        assert!(
            output.status.success(),
            "isolated parent-mode child failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn parent_creation_passes_0755_to_the_actual_operation_independent_of_hook_event() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let trace = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingFileOperations::new(Rc::clone(&trace), None);
        let hook_trace = Rc::clone(&trace);

        write_worktree_state_with_hook_and_operations(
            temp.path(),
            &state,
            &mut operations,
            |event, _| {
                if matches!(
                    event,
                    WorktreeStateWriteEvent::ParentDirectoryCreateRequested { .. }
                ) {
                    hook_trace
                        .borrow_mut()
                        .push(TransactionTrace::Hook(event.clone()));
                }
                Ok(())
            },
        )
        .expect("state write");

        let parent_creation = trace
            .borrow()
            .iter()
            .filter(|entry| {
                matches!(
                    entry,
                    TransactionTrace::Hook(
                        WorktreeStateWriteEvent::ParentDirectoryCreateRequested { .. }
                    ) | TransactionTrace::ParentDirectoryCreate { .. }
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            parent_creation,
            vec![
                TransactionTrace::Hook(WorktreeStateWriteEvent::ParentDirectoryCreateRequested {
                    relative: ".runtime".into(),
                    mode: 0o755,
                }),
                TransactionTrace::ParentDirectoryCreate {
                    name: ".runtime".into(),
                    mode: 0o755,
                },
                TransactionTrace::Hook(WorktreeStateWriteEvent::ParentDirectoryCreateRequested {
                    relative: ".runtime/shopify".into(),
                    mode: 0o755,
                }),
                TransactionTrace::ParentDirectoryCreate {
                    name: "shopify".into(),
                    mode: 0o755,
                },
            ]
        );
    }

    #[test]
    fn create_new_collision_retries_without_changing_the_occupied_candidate() {
        let temp = TempDir::new().expect("temp root");
        let parent = temp.path().join(STATE_PARENT_RELATIVE);
        fs::create_dir_all(&parent).expect("state parent");
        let first = parent.join(format!(".worktree-dev.json.tmp-{}", "11".repeat(16)));
        let sentinel = b"occupied candidate sentinel\n";
        fs::write(&first, sentinel).expect("occupied first candidate");
        let state = synthetic_state();
        let trace = Rc::new(RefCell::new(Vec::new()));
        let mut operations = RecordingFileOperations::with_temporary_names(
            Rc::clone(&trace),
            [[0x11; 16], [0x22; 16]],
        );

        write_worktree_state_with_hook_and_operations(
            temp.path(),
            &state,
            &mut operations,
            |_, _| Ok(()),
        )
        .expect("collision retry succeeds");

        assert_eq!(fs::read(&first).expect("sentinel remains"), sentinel);
        assert_eq!(
            fs::read(state_path(temp.path())).expect("published state"),
            render_worktree_state(&state).expect("rendered state")
        );
        assert!(
            !parent
                .join(format!(".worktree-dev.json.tmp-{}", "22".repeat(16)))
                .exists()
        );
    }

    #[test]
    fn sync_primitive_failure_stops_before_synced_hook_and_cleans_proven_temp() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let trace = Rc::new(RefCell::new(Vec::new()));
        let mut operations =
            RecordingFileOperations::new(Rc::clone(&trace), Some(PrimitiveFailure::Sync));
        let hook_trace = Rc::clone(&trace);

        let error = write_worktree_state_with_hook_and_operations(
            temp.path(),
            &state,
            &mut operations,
            |event, _| {
                hook_trace
                    .borrow_mut()
                    .push(TransactionTrace::Hook(event.clone()));
                Ok(())
            },
        )
        .expect_err("sync failure");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert!(trace.borrow().contains(&TransactionTrace::SyncAll));
        assert!(
            !trace
                .borrow()
                .contains(&TransactionTrace::Hook(WorktreeStateWriteEvent::FileSynced))
        );
        assert!(!trace.borrow().contains(&TransactionTrace::Close));
        assert!(!state_path(temp.path()).exists());
        assert_eq!(
            fs::read_dir(temp.path().join(STATE_PARENT_RELATIVE))
                .expect("state parent")
                .count(),
            0
        );
    }

    #[test]
    fn close_primitive_failure_stops_before_closed_hook_and_cleans_proven_temp() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let trace = Rc::new(RefCell::new(Vec::new()));
        let mut operations =
            RecordingFileOperations::new(Rc::clone(&trace), Some(PrimitiveFailure::Close));
        let hook_trace = Rc::clone(&trace);

        let error = write_worktree_state_with_hook_and_operations(
            temp.path(),
            &state,
            &mut operations,
            |event, _| {
                hook_trace
                    .borrow_mut()
                    .push(TransactionTrace::Hook(event.clone()));
                Ok(())
            },
        )
        .expect_err("close failure");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert!(trace.borrow().contains(&TransactionTrace::SyncAll));
        assert!(
            trace
                .borrow()
                .contains(&TransactionTrace::Hook(WorktreeStateWriteEvent::FileSynced))
        );
        assert!(trace.borrow().contains(&TransactionTrace::Close));
        assert!(
            !trace
                .borrow()
                .contains(&TransactionTrace::Hook(WorktreeStateWriteEvent::FileClosed))
        );
        assert!(!state_path(temp.path()).exists());
        assert_eq!(
            fs::read_dir(temp.path().join(STATE_PARENT_RELATIVE))
                .expect("state parent")
                .count(),
            0
        );
    }

    #[test]
    fn target_created_after_initial_missing_observation_is_not_overwritten() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let occupant = b"concurrent occupant\n";

        let error = write_worktree_state_with_hook(temp.path(), &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::BeforeTargetIdentityVerification {
                fs::write(paths.state(), occupant).map_err(|error| error.to_string())?;
            }
            Ok(())
        })
        .expect_err("concurrent target must fail closed");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert_eq!(
            fs::read(state_path(temp.path())).expect("occupant remains"),
            occupant
        );
        assert_eq!(
            fs::read_dir(temp.path().join(".runtime/shopify"))
                .expect("state parent")
                .count(),
            1
        );
    }

    #[test]
    fn target_identity_replacement_after_initial_regular_observation_is_not_overwritten() {
        let temp = TempDir::new().expect("temp root");
        let root = temp.path();
        let state = deterministic_state(root, "alpha-host");
        let detached = root.join("detached-prior.json");
        let replacement = b"replacement state\n";

        let error = write_worktree_state_with_hook(root, &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::BeforeTargetIdentityVerification {
                fs::rename(paths.state(), &detached).map_err(|error| error.to_string())?;
                fs::write(paths.state(), replacement).map_err(|error| error.to_string())?;
            }
            Ok(())
        })
        .expect_err("replacement identity must fail closed");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert_eq!(
            fs::read(state_path(root)).expect("replacement remains"),
            replacement
        );
        assert!(detached.is_file());
    }

    #[test]
    fn target_created_at_before_rename_is_rejected_by_the_late_gate() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let occupant = b"late concurrent occupant\n";

        let error = write_worktree_state_with_hook(temp.path(), &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::BeforeRename {
                fs::write(paths.state(), occupant).map_err(|error| error.to_string())?;
            }
            Ok(())
        })
        .expect_err("late concurrent target must fail closed");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert_eq!(
            fs::read(state_path(temp.path())).expect("late occupant remains"),
            occupant
        );
        assert_eq!(
            fs::read_dir(temp.path().join(STATE_PARENT_RELATIVE))
                .expect("state parent")
                .count(),
            1
        );
    }

    #[test]
    fn target_replaced_at_before_rename_is_rejected_by_the_late_gate() {
        let temp = TempDir::new().expect("temp root");
        let root = temp.path();
        let state = deterministic_state(root, "alpha-host");
        let detached = root.join("detached-late-prior.json");
        let replacement = b"late replacement state\n";

        let error = write_worktree_state_with_hook(root, &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::BeforeRename {
                fs::rename(paths.state(), &detached).map_err(|error| error.to_string())?;
                fs::write(paths.state(), replacement).map_err(|error| error.to_string())?;
            }
            Ok(())
        })
        .expect_err("late replacement identity must fail closed");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert_eq!(
            fs::read(state_path(root)).expect("late replacement remains"),
            replacement
        );
        assert!(detached.is_file());
    }

    #[test]
    fn pre_rename_failure_never_removes_an_unproven_temp_replacement() {
        let temp = TempDir::new().expect("temp root");
        let root = temp.path();
        let state = synthetic_state();
        let detached = root.join("detached-created-temp");
        let attacker = b"unproven replacement\n";
        let mut replacement_path = None;

        let error = write_worktree_state_with_hook(root, &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::BeforeRename {
                let temporary = paths.temporary().expect("temporary path");
                fs::rename(temporary, &detached).map_err(|error| error.to_string())?;
                fs::write(temporary, attacker).map_err(|error| error.to_string())?;
                replacement_path = Some(temporary.to_path_buf());
                return Err("synthetic pre-rename failure".to_owned());
            }
            Ok(())
        })
        .expect_err("pre-rename failure");

        let replacement_path = replacement_path.expect("replacement path recorded");
        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert_eq!(
            fs::read(&replacement_path).expect("replacement remains"),
            attacker
        );
        assert!(detached.is_file());
        assert!(!state_path(root).exists());
    }

    #[test]
    fn pre_rename_same_identity_byte_drift_is_rejected_before_commit() {
        let temp = TempDir::new().expect("temp root");
        let root = temp.path();
        let state = synthetic_state();

        let error = write_worktree_state_with_hook(root, &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::BeforeRename {
                fs::write(
                    paths.temporary().expect("temporary path"),
                    b"mutated bytes\n",
                )
                .map_err(|error| error.to_string())?;
            }
            Ok(())
        })
        .expect_err("same-identity temporary drift must fail closed");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert!(!state_path(root).exists());
        assert_eq!(
            fs::read_dir(root.join(STATE_PARENT_RELATIVE))
                .expect("state parent")
                .count(),
            0
        );
    }

    #[test]
    fn failure_after_rename_retains_the_committed_state_and_never_cleans_target() {
        let temp = TempDir::new().expect("temp root");
        let root = temp.path();
        let state = synthetic_state();
        let expected = render_worktree_state(&state).expect("render expected state");

        let error = write_worktree_state_with_hook(root, &state, |event, _| {
            if event == &WorktreeStateWriteEvent::Renamed {
                return Err("synthetic post-rename failure".to_owned());
            }
            Ok(())
        })
        .expect_err("post-rename failure");

        assert_eq!(error.category(), "dev-worktree-state-write-failed");
        assert_eq!(
            fs::read(state_path(root)).expect("committed state retained"),
            expected
        );
        assert_eq!(
            fs::read_dir(root.join(STATE_PARENT_RELATIVE))
                .expect("state parent")
                .count(),
            1
        );
    }

    #[test]
    fn successive_writes_use_distinct_random_same_directory_temp_names() {
        let temp = TempDir::new().expect("temp root");
        let state = synthetic_state();
        let mut first = None;
        write_worktree_state_with_hook(temp.path(), &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::TempCreated {
                first = paths.temporary().map(Path::to_path_buf);
            }
            Ok(())
        })
        .expect("first write");
        let mut second = None;
        write_worktree_state_with_hook(temp.path(), &state, |event, paths| {
            if event == &WorktreeStateWriteEvent::TempCreated {
                second = paths.temporary().map(Path::to_path_buf);
            }
            Ok(())
        })
        .expect("second write");

        assert_ne!(first.expect("first temp"), second.expect("second temp"));
    }

    #[test]
    fn parent_create_race_rejects_symlink_without_mutating_external_target() {
        let temp = TempDir::new().expect("temp root");
        let outside = TempDir::new().expect("outside root");
        let sentinel = outside.path().join("sentinel.txt");
        fs::write(&sentinel, b"outside remains unchanged\n").expect("outside sentinel");
        let mut permissions = fs::symlink_metadata(outside.path())
            .expect("outside metadata")
            .permissions();
        permissions.set_mode(0o701);
        fs::set_permissions(outside.path(), permissions).expect("outside mode");
        let before_mode = fs::symlink_metadata(outside.path())
            .expect("outside metadata")
            .mode()
            & 0o7777;
        let state = synthetic_state();

        let error = write_worktree_state_with_hook(temp.path(), &state, |event, _| {
            if event
                == &(WorktreeStateWriteEvent::ParentDirectoryCreateRequested {
                    relative: ".runtime".into(),
                    mode: 0o755,
                })
            {
                symlink(outside.path(), temp.path().join(".runtime"))
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        })
        .expect_err("raced ancestor symlink must fail closed");

        assert_eq!(error.category(), "dev-worktree-state-path-unsafe");
        assert_eq!(
            fs::symlink_metadata(outside.path())
                .expect("outside metadata")
                .mode()
                & 0o7777,
            before_mode
        );
        assert_eq!(
            fs::read(sentinel).expect("outside sentinel"),
            b"outside remains unchanged\n"
        );
    }
}
