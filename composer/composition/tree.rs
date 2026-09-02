//! Theme 文件树冻结与稳定 hash 合同。

#[cfg(unix)]
use cap_std::ambient_authority;
#[cfg(unix)]
use cap_std::fs::{Dir, Metadata};
use sha2::{Digest, Sha256};
use std::fmt;
#[cfg(unix)]
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

pub const ALLOWED_ROOTS: [&str; 8] = [
    "assets",
    "blocks",
    "config",
    "layout",
    "locales",
    "sections",
    "snippets",
    "templates",
];
pub const HASH_ALGORITHM: &str = "theme-tree-sha256-v2";

pub(crate) fn is_canonical_overlay_payload_path(path: &str) -> bool {
    let mut segments = path.split('/');
    let Some(root) = segments.next() else {
        return false;
    };
    if !ALLOWED_ROOTS.contains(&root) || !is_canonical_overlay_segment(root) {
        return false;
    }
    let mut has_filename = false;
    for segment in segments {
        if !is_canonical_overlay_segment(segment) {
            return false;
        }
        has_filename = true;
    }
    has_filename
}

fn is_canonical_overlay_segment(segment: &str) -> bool {
    let mut chars = segment.bytes();
    match chars.next() {
        Some(first)
            if first.is_ascii_alphanumeric() || matches!(first, b'_' | b'@' | b'+' | b'-') => {}
        _ => return false,
    }
    chars.all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'@' | b'+' | b'-' | b'.')
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TreeKind {
    Source,
    Overlay,
    Store,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrozenFile {
    pub path: String,
    pub bytes: Vec<u8>,
    pub mode: u32,
}

impl FrozenFile {
    pub fn sha256(&self) -> String {
        hex_digest(&self.bytes)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrozenTree {
    pub files: Vec<FrozenFile>,
    pub root_sha256: Option<String>,
}

#[cfg(unix)]
pub(crate) struct OpenedTreeScan {
    pub tree: FrozenTree,
    pub directories: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OverlayInventory {
    pub manifest_json: Vec<u8>,
    pub patches_json: Vec<u8>,
    pub payloads: Vec<String>,
}

#[derive(Debug)]
pub struct TreeError {
    category: &'static str,
    context: String,
}

impl TreeError {
    fn new(category: &'static str, context: impl Into<String>) -> Self {
        Self {
            category,
            context: context.into(),
        }
    }

    pub fn category(&self) -> &'static str {
        self.category
    }
}

impl fmt::Display for TreeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category, self.context)
    }
}

impl std::error::Error for TreeError {}

pub fn freeze_tree(root: &Path, kind: TreeKind) -> Result<FrozenTree, TreeError> {
    let mut scanner = Scanner {
        kind,
        #[cfg(test)]
        hook: None,
        #[cfg(not(test))]
        lifetime: std::marker::PhantomData,
    };
    scanner.freeze(root)
}

/// Freezes a theme tree while binding every directory component below a real
/// project root. This preserves the deploy readback boundary: an absolute
/// path outside the project, a symlinked ancestor, or an ancestor replacement
/// cannot redirect the scan to a different tree.
pub fn freeze_tree_contained(
    project_root: &Path,
    theme_root: &Path,
    kind: TreeKind,
) -> Result<FrozenTree, TreeError> {
    #[cfg(not(unix))]
    {
        let _ = (project_root, theme_root);
        return Err(TreeError::new(
            kind.error_category(),
            "contained filesystem identity is unsupported",
        ));
    }

    #[cfg(unix)]
    {
        let project = absolute_clean_path(project_root, None)
            .map_err(|reason| TreeError::new(kind.error_category(), reason))?;
        let theme = absolute_clean_path(theme_root, Some(&project))
            .map_err(|reason| TreeError::new(kind.error_category(), reason))?;
        let relative = theme.strip_prefix(&project).map_err(|_| {
            TreeError::new(
                kind.error_category(),
                "theme root must stay below project root",
            )
        })?;
        let segments = relative
            .components()
            .map(|component| match component {
                Component::Normal(segment) => Ok(segment.to_owned()),
                _ => Err(TreeError::new(
                    kind.error_category(),
                    "theme root contains an unsafe path segment",
                )),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if segments.is_empty() {
            return Err(TreeError::new(
                kind.error_category(),
                "theme root must stay below project root",
            ));
        }

        let project_before = std::fs::symlink_metadata(&project)
            .map(Metadata::from_just_metadata)
            .map_err(|error| {
                TreeError::new(
                    kind.error_category(),
                    format!("project root: inspect: {error}"),
                )
            })?;
        if project_before.is_symlink() || !project_before.is_dir() {
            return Err(TreeError::new(
                kind.error_category(),
                "project root must be a real directory",
            ));
        }
        let mut current =
            Dir::open_ambient_dir(&project, ambient_authority()).map_err(|error| {
                TreeError::new(
                    kind.error_category(),
                    format!("project root: open: {error}"),
                )
            })?;
        let project_opened = current.dir_metadata().map_err(|error| {
            TreeError::new(
                kind.error_category(),
                format!("project root: inspect opened handle: {error}"),
            )
        })?;
        ensure_same_metadata(&project_before, &project_opened).map_err(|reason| {
            TreeError::new(
                kind.error_category(),
                format!("project root changed during open: {reason}"),
            )
        })?;

        let mut current_info = project_opened;
        let mut traversed = PathBuf::new();
        for segment in &segments {
            traversed.push(segment);
            let before = current.symlink_metadata(segment).map_err(|error| {
                TreeError::new(
                    kind.error_category(),
                    format!(
                        "theme root segment {}: inspect: {error}",
                        traversed.display()
                    ),
                )
            })?;
            if before.is_symlink() || !before.is_dir() {
                return Err(TreeError::new(
                    kind.error_category(),
                    format!(
                        "theme root segment {} must be a real directory",
                        traversed.display()
                    ),
                ));
            }
            let next = current.open_dir(segment).map_err(|error| {
                TreeError::new(
                    kind.error_category(),
                    format!("theme root segment {}: open: {error}", traversed.display()),
                )
            })?;
            let opened = next.dir_metadata().map_err(|error| {
                TreeError::new(
                    kind.error_category(),
                    format!(
                        "theme root segment {}: inspect opened handle: {error}",
                        traversed.display()
                    ),
                )
            })?;
            let after = current.symlink_metadata(segment).map_err(|error| {
                TreeError::new(
                    kind.error_category(),
                    format!(
                        "theme root segment {}: verify path: {error}",
                        traversed.display()
                    ),
                )
            })?;
            ensure_same_metadata(&before, &opened).map_err(|reason| {
                TreeError::new(
                    kind.error_category(),
                    format!(
                        "theme root segment {} changed during open: {reason}",
                        traversed.display()
                    ),
                )
            })?;
            ensure_same_metadata(&before, &after).map_err(|reason| {
                TreeError::new(
                    kind.error_category(),
                    format!(
                        "theme root segment {} changed during open: {reason}",
                        traversed.display()
                    ),
                )
            })?;
            current = next;
            current_info = opened;
        }

        let mut scanner = Scanner {
            kind,
            #[cfg(test)]
            hook: None,
            #[cfg(not(test))]
            lifetime: std::marker::PhantomData,
        };
        let frozen = scanner.freeze_opened(&current, &current_info)?.tree;

        let mut public_path = project.clone();
        let public_project = std::fs::symlink_metadata(&public_path)
            .map(Metadata::from_just_metadata)
            .map_err(|error| {
                TreeError::new(
                    kind.error_category(),
                    format!("project root: verify after scan: {error}"),
                )
            })?;
        if public_project.is_symlink() || !public_project.is_dir() {
            return Err(TreeError::new(
                kind.error_category(),
                "project root must remain a real directory",
            ));
        }
        for segment in &segments {
            public_path.push(segment);
            let public = std::fs::symlink_metadata(&public_path)
                .map(Metadata::from_just_metadata)
                .map_err(|error| {
                    TreeError::new(
                        kind.error_category(),
                        format!("theme root public path: verify: {error}"),
                    )
                })?;
            if public.is_symlink() || !public.is_dir() {
                return Err(TreeError::new(
                    kind.error_category(),
                    "theme root public path must remain a real directory",
                ));
            }
            if public_path == theme && !same_file_identity(&current_info, &public) {
                return Err(TreeError::new(
                    kind.error_category(),
                    "theme root public identity changed during scan",
                ));
            }
        }
        let opened_after = current.dir_metadata().map_err(|error| {
            TreeError::new(
                kind.error_category(),
                format!("theme root opened identity: verify: {error}"),
            )
        })?;
        if !same_file_identity(&current_info, &opened_after) {
            return Err(TreeError::new(
                kind.error_category(),
                "opened theme root identity changed during scan",
            ));
        }
        Ok(frozen)
    }
}

fn absolute_clean_path(path: &Path, relative_base: Option<&Path>) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(base) = relative_base {
        base.join(path)
    } else {
        std::env::current_dir()
            .map_err(|error| format!("resolve current directory: {error}"))?
            .join(path)
    };
    let mut clean = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => clean.push(prefix.as_os_str()),
            Component::RootDir => clean.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = clean.pop();
            }
            Component::Normal(segment) => clean.push(segment),
        }
    }
    Ok(clean)
}

#[cfg(unix)]
fn same_file_identity(left: &Metadata, right: &Metadata) -> bool {
    use cap_std::fs::MetadataExt;

    left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(unix)]
pub(crate) fn freeze_opened_tree(
    directory: &Dir,
    kind: TreeKind,
) -> Result<OpenedTreeScan, TreeError> {
    let before = directory.dir_metadata().map_err(|error| {
        TreeError::new(
            kind.error_category(),
            format!("root: inspect opened handle: {error}"),
        )
    })?;
    if !before.is_dir() {
        return Err(TreeError::new(
            kind.error_category(),
            "root: opened handle is not a directory",
        ));
    }
    let mut scanner = Scanner {
        kind,
        #[cfg(test)]
        hook: None,
        #[cfg(not(test))]
        lifetime: std::marker::PhantomData,
    };
    scanner.freeze_opened(directory, &before)
}

pub(crate) fn inspect_overlay(root: &Path) -> Result<OverlayInventory, TreeError> {
    #[cfg(not(unix))]
    {
        let _ = root;
        return Err(TreeError::new(
            "overlay-layer-invalid",
            "equivalent filesystem identity is unsupported",
        ));
    }

    #[cfg(unix)]
    {
        let pre = std::fs::symlink_metadata(root)
            .map(Metadata::from_just_metadata)
            .map_err(|error| {
                TreeError::new("overlay-layer-invalid", format!("root: inspect: {error}"))
            })?;
        if pre.is_symlink() || !pre.is_dir() {
            return Err(TreeError::new(
                "overlay-layer-invalid",
                "root: must be a non-symlink directory",
            ));
        }
        let directory = Dir::open_ambient_dir(root, ambient_authority()).map_err(|error| {
            TreeError::new("overlay-layer-invalid", format!("root: open: {error}"))
        })?;
        let opened = directory.dir_metadata().map_err(|error| {
            TreeError::new(
                "overlay-layer-invalid",
                format!("root: inspect opened handle: {error}"),
            )
        })?;
        ensure_same_metadata(&pre, &opened).map_err(|reason| {
            TreeError::new(
                "overlay-layer-invalid",
                format!("root: changed during open: {reason}"),
            )
        })?;

        let mut inspector = OverlayInspector {
            manifest_json: None,
            patches_json: None,
            payloads: Vec::new(),
        };
        inspector.scan_directory(&directory, "")?;

        let final_handle = directory.dir_metadata().map_err(|error| {
            TreeError::new(
                "overlay-layer-invalid",
                format!("root: verify final handle: {error}"),
            )
        })?;
        let final_path = std::fs::symlink_metadata(root)
            .map(Metadata::from_just_metadata)
            .map_err(|error| {
                TreeError::new(
                    "overlay-layer-invalid",
                    format!("root: verify final path: {error}"),
                )
            })?;
        ensure_same_metadata(&pre, &final_handle).map_err(|reason| {
            TreeError::new(
                "overlay-layer-invalid",
                format!("root: handle changed during scan: {reason}"),
            )
        })?;
        ensure_same_metadata(&pre, &final_path).map_err(|reason| {
            TreeError::new(
                "overlay-layer-invalid",
                format!("root: path changed during scan: {reason}"),
            )
        })?;

        let manifest_json = inspector.manifest_json.ok_or_else(|| {
            TreeError::new(
                "overlay-layer-invalid",
                "manifest.json: required control file is missing",
            )
        })?;
        let patches_json = inspector.patches_json.ok_or_else(|| {
            TreeError::new(
                "overlay-layer-invalid",
                "patches.json: required control file is missing",
            )
        })?;
        inspector
            .payloads
            .sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
        Ok(OverlayInventory {
            manifest_json,
            patches_json,
            payloads: inspector.payloads,
        })
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OverlayHookPoint {
    AfterControlOpen,
}

#[cfg(test)]
type OverlayTestHook = Box<dyn FnMut(OverlayHookPoint, &str)>;

#[cfg(test)]
thread_local! {
    static OVERLAY_TEST_HOOK: std::cell::RefCell<Option<OverlayTestHook>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn inspect_overlay_with_hook<F>(root: &Path, hook: F) -> Result<OverlayInventory, TreeError>
where
    F: FnMut(OverlayHookPoint, &str) + 'static,
{
    OVERLAY_TEST_HOOK.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "overlay test hook is already installed"
        );
        *slot.borrow_mut() = Some(Box::new(hook));
    });
    let result = inspect_overlay(root);
    OVERLAY_TEST_HOOK.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
    result
}

#[cfg(unix)]
struct OverlayInspector {
    manifest_json: Option<Vec<u8>>,
    patches_json: Option<Vec<u8>>,
    payloads: Vec<String>,
}

#[cfg(unix)]
impl OverlayInspector {
    fn scan_directory(&mut self, directory: &Dir, parent: &str) -> Result<(), TreeError> {
        let entries = directory
            .entries()
            .map_err(|error| self.io_error(parent, "list", error))?;
        let mut entries = entries
            .map(|entry| {
                entry
                    .map(|entry| (entry.file_name(), entry))
                    .map_err(|error| self.io_error(parent, "read entry", error))
            })
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort_by(|left, right| os_bytes(&left.0).cmp(os_bytes(&right.0)));

        for (name, entry) in entries {
            let segment = name
                .to_str()
                .ok_or_else(|| self.error(parent, "non-UTF-8 path segment"))?;
            let relative = join_path(parent, segment);
            let pre = directory
                .symlink_metadata(&name)
                .map_err(|error| self.io_error(&relative, "inspect", error))?;
            if pre.is_symlink() {
                return Err(self.error(&relative, "symlink is forbidden"));
            }

            if parent.is_empty() && matches!(segment, "manifest.json" | "patches.json") {
                if !pre.is_file() {
                    return Err(self.error(&relative, "control file must be regular"));
                }
                let bytes = self.read_control(directory, &name, &entry, &pre, &relative)?;
                match segment {
                    "manifest.json" => self.manifest_json = Some(bytes),
                    "patches.json" => self.patches_json = Some(bytes),
                    _ => unreachable!("matched control file name"),
                }
                continue;
            }

            validate_segment(segment).map_err(|reason| self.error(&relative, reason))?;
            if parent.is_empty() && !ALLOWED_ROOTS.contains(&segment) {
                return Err(self.error(&relative, "top-level entry is not an allowed root"));
            }
            if pre.is_dir() {
                let child = entry
                    .open_dir()
                    .map_err(|error| self.io_error(&relative, "open directory", error))?;
                let opened = child
                    .dir_metadata()
                    .map_err(|error| self.io_error(&relative, "inspect directory handle", error))?;
                ensure_same_metadata(&pre, &opened).map_err(|reason| {
                    self.error(
                        &relative,
                        format!("directory changed during open: {reason}"),
                    )
                })?;
                self.scan_directory(&child, &relative)?;
                let post_handle = child
                    .dir_metadata()
                    .map_err(|error| self.io_error(&relative, "verify directory handle", error))?;
                let post_path = directory
                    .symlink_metadata(&name)
                    .map_err(|error| self.io_error(&relative, "verify directory path", error))?;
                ensure_same_metadata(&pre, &post_handle).map_err(|reason| {
                    self.error(&relative, format!("directory handle changed: {reason}"))
                })?;
                ensure_same_metadata(&pre, &post_path).map_err(|reason| {
                    self.error(&relative, format!("directory path changed: {reason}"))
                })?;
            } else if pre.is_file() {
                if parent.is_empty() {
                    return Err(self.error(&relative, "top-level ordinary file is forbidden"));
                }
                if !is_canonical_overlay_payload_path(&relative) {
                    return Err(self.error(&relative, "invalid canonical overlay payload path"));
                }
                let post_path = directory
                    .symlink_metadata(&name)
                    .map_err(|error| self.io_error(&relative, "verify payload path", error))?;
                ensure_same_metadata(&pre, &post_path).map_err(|reason| {
                    self.error(
                        &relative,
                        format!("payload changed during inspect: {reason}"),
                    )
                })?;
                self.payloads.push(relative);
            } else {
                return Err(self.error(&relative, "non-regular filesystem entry is forbidden"));
            }
        }
        Ok(())
    }

    fn read_control(
        &self,
        directory: &Dir,
        name: &std::ffi::OsStr,
        entry: &cap_std::fs::DirEntry,
        before: &Metadata,
        relative: &str,
    ) -> Result<Vec<u8>, TreeError> {
        let mut opened = entry
            .open()
            .map_err(|error| self.io_error(relative, "open", error))?;
        #[cfg(test)]
        call_overlay_hook(OverlayHookPoint::AfterControlOpen, relative);
        let opened_metadata = opened
            .metadata()
            .map_err(|error| self.io_error(relative, "inspect file handle", error))?;
        ensure_same_metadata(before, &opened_metadata).map_err(|reason| {
            self.error(relative, format!("file changed during open: {reason}"))
        })?;
        self.verify_control_path(directory, name, before, relative, "after open")?;
        let mut bytes = Vec::new();
        opened
            .read_to_end(&mut bytes)
            .map_err(|error| self.io_error(relative, "read file", error))?;
        let post = opened
            .metadata()
            .map_err(|error| self.io_error(relative, "verify file handle", error))?;
        ensure_same_metadata(before, &post).map_err(|reason| {
            self.error(relative, format!("file changed during read: {reason}"))
        })?;
        self.verify_control_path(directory, name, before, relative, "after read")?;
        Ok(bytes)
    }

    fn verify_control_path(
        &self,
        directory: &Dir,
        name: &std::ffi::OsStr,
        before: &Metadata,
        relative: &str,
        stage: &str,
    ) -> Result<(), TreeError> {
        let current = directory
            .symlink_metadata(name)
            .map_err(|error| self.io_error(relative, "verify control path", error))?;
        ensure_same_metadata(before, &current).map_err(|reason| {
            self.error(relative, format!("control path changed {stage}: {reason}"))
        })
    }

    fn error(&self, path: impl AsRef<str>, reason: impl AsRef<str>) -> TreeError {
        TreeError::new(
            "overlay-layer-invalid",
            format!("{}: {}", display_path(path.as_ref()), reason.as_ref()),
        )
    }

    fn io_error(&self, path: impl AsRef<str>, action: &str, error: std::io::Error) -> TreeError {
        self.error(path, format!("{action}: {error}"))
    }
}

#[cfg(test)]
fn call_overlay_hook(point: OverlayHookPoint, relative: &str) {
    OVERLAY_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_deref_mut() {
            hook(point, relative);
        }
    });
}

pub fn root_hash(files: &[FrozenFile]) -> Result<String, TreeError> {
    if files.is_empty() {
        return Err(TreeError::new("tree-hash-invalid", "empty artifact"));
    }

    let mut ordered: Vec<&FrozenFile> = files.iter().collect();
    ordered.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
    for file in &ordered {
        validate_artifact_path(&file.path)
            .map_err(|context| TreeError::new("tree-hash-invalid", context))?;
        if !matches!(file.mode, 0o100644 | 0o100755) {
            return Err(TreeError::new(
                "tree-hash-invalid",
                format!("unsupported mode for {}", file.path),
            ));
        }
    }
    let mut previous_paths = std::collections::HashSet::new();
    for file in &ordered {
        let current = file.path.as_str();
        if !previous_paths.insert(current) {
            return Err(TreeError::new(
                "tree-hash-invalid",
                format!("duplicate path {current}"),
            ));
        }
        for (separator, _) in current.match_indices('/') {
            let ancestor = &current[..separator];
            if previous_paths.contains(ancestor) {
                return Err(TreeError::new(
                    "tree-hash-invalid",
                    format!("file/path prefix collision {ancestor}"),
                ));
            }
        }
    }

    let mut stream = Sha256::new();
    stream.update(HASH_ALGORITHM.as_bytes());
    stream.update(b"\n");
    for file in ordered {
        stream.update(file.path.as_bytes());
        stream.update(b"\0");
        stream.update(format!("{:o}", file.mode).as_bytes());
        stream.update(b"\0");
        stream.update(file.sha256().as_bytes());
        stream.update(b"\n");
    }
    Ok(format!("{:x}", stream.finalize()))
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HookPoint {
    BeforeDirectoryOpen,
    BeforeFileOpen,
    AfterFileOpen,
    AfterFirstRead,
    AfterVerificationRead,
    AfterDirectoryRecursion,
    BeforeFinalRootVerification,
}

#[cfg(test)]
type TestHook<'a> = dyn FnMut(HookPoint, &str) + 'a;

#[cfg(test)]
fn freeze_tree_with_hook<F>(
    root: &Path,
    kind: TreeKind,
    mut hook: F,
) -> Result<FrozenTree, TreeError>
where
    F: FnMut(HookPoint, &str),
{
    Scanner {
        kind,
        hook: Some(&mut hook),
    }
    .freeze(root)
}

struct Scanner<'a> {
    kind: TreeKind,
    #[cfg(test)]
    hook: Option<&'a mut TestHook<'a>>,
    #[cfg(not(test))]
    lifetime: std::marker::PhantomData<&'a ()>,
}

impl Scanner<'_> {
    fn freeze(&mut self, root: &Path) -> Result<FrozenTree, TreeError> {
        #[cfg(not(unix))]
        return Err(self.error("root", "equivalent filesystem identity is unsupported"));

        #[cfg(unix)]
        {
            let pre = std::fs::symlink_metadata(root)
                .map(Metadata::from_just_metadata)
                .map_err(|error| self.io_error("root", "inspect", error))?;
            if pre.is_symlink() || !pre.is_dir() {
                return Err(self.error("root", "must be a non-symlink directory"));
            }

            let directory = Dir::open_ambient_dir(root, ambient_authority())
                .map_err(|error| self.io_error("root", "open", error))?;
            let opened = directory
                .dir_metadata()
                .map_err(|error| self.io_error("root", "inspect opened handle", error))?;
            ensure_same_metadata(&pre, &opened)
                .map_err(|reason| self.error("root", format!("changed during open: {reason}")))?;

            let post_open = std::fs::symlink_metadata(root)
                .map(Metadata::from_just_metadata)
                .map_err(|error| self.io_error("root", "verify path after open", error))?;
            ensure_same_metadata(&pre, &post_open)
                .map_err(|reason| self.error("root", format!("changed after open: {reason}")))?;

            let result = self.freeze_opened(&directory, &pre)?;
            let final_path = std::fs::symlink_metadata(root)
                .map(Metadata::from_just_metadata)
                .map_err(|error| self.io_error("root", "verify final path", error))?;
            ensure_same_metadata(&pre, &final_path).map_err(|reason| {
                self.error("root", format!("path changed during scan: {reason}"))
            })?;
            Ok(result.tree)
        }
    }

    #[cfg(unix)]
    fn freeze_opened(
        &mut self,
        directory: &Dir,
        before: &Metadata,
    ) -> Result<OpenedTreeScan, TreeError> {
        let mut files = Vec::new();
        let mut directories = Vec::new();
        self.scan_directory(directory, "", &mut files, &mut directories)?;
        #[cfg(test)]
        self.call_hook(HookPoint::BeforeFinalRootVerification, "");

        let final_handle = directory
            .dir_metadata()
            .map_err(|error| self.io_error("root", "verify final handle", error))?;
        ensure_same_metadata(before, &final_handle)
            .map_err(|reason| self.error("root", format!("handle changed: {reason}")))?;
        files.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
        directories.sort_by(|left, right| left.as_bytes().cmp(right.as_bytes()));
        if self.kind == TreeKind::Source && files.is_empty() {
            return Err(self.error("root", "source tree is empty"));
        }
        let root_sha256 = if files.is_empty() {
            None
        } else {
            Some(root_hash(&files)?)
        };
        Ok(OpenedTreeScan {
            tree: FrozenTree { files, root_sha256 },
            directories,
        })
    }

    #[cfg(unix)]
    fn scan_directory(
        &mut self,
        directory: &Dir,
        parent: &str,
        files: &mut Vec<FrozenFile>,
        directories: &mut Vec<String>,
    ) -> Result<(), TreeError> {
        let entries = directory
            .entries()
            .map_err(|error| self.io_error(display_path(parent), "list", error))?;
        let mut entries = entries
            .map(|entry| {
                entry
                    .map(|entry| (entry.file_name(), entry))
                    .map_err(|error| self.io_error(display_path(parent), "read entry", error))
            })
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort_by(|left, right| os_bytes(&left.0).cmp(os_bytes(&right.0)));

        for (name, entry) in entries {
            let segment = name
                .to_str()
                .ok_or_else(|| self.error(display_path(parent), "non-UTF-8 path segment"))?;
            if self.kind == TreeKind::Overlay
                && parent.is_empty()
                && matches!(segment, "manifest.json" | "patches.json")
            {
                let metadata = directory
                    .symlink_metadata(&name)
                    .map_err(|error| self.io_error(segment, "inspect control", error))?;
                if metadata.is_symlink() || !metadata.is_file() {
                    return Err(self.error(segment, "control file must be regular"));
                }
                continue;
            }
            validate_segment(segment)
                .map_err(|reason| self.error(join_path(parent, segment), reason))?;
            let relative = join_path(parent, segment);
            if parent.is_empty() && !ALLOWED_ROOTS.contains(&segment) {
                return Err(self.error(&relative, "top-level entry is not an allowed root"));
            }

            let pre = directory
                .symlink_metadata(&name)
                .map_err(|error| self.io_error(&relative, "inspect", error))?;
            if pre.is_symlink() {
                return Err(self.error(&relative, "symlink is forbidden"));
            }
            if pre.is_dir() {
                directories.push(relative.clone());
                #[cfg(test)]
                self.call_hook(HookPoint::BeforeDirectoryOpen, &relative);
                let child = entry
                    .open_dir()
                    .map_err(|error| self.io_error(&relative, "open directory", error))?;
                let opened = child
                    .dir_metadata()
                    .map_err(|error| self.io_error(&relative, "inspect directory handle", error))?;
                ensure_same_metadata(&pre, &opened).map_err(|reason| {
                    self.error(
                        &relative,
                        format!("directory changed during open: {reason}"),
                    )
                })?;
                self.scan_directory(&child, &relative, files, directories)?;
                #[cfg(test)]
                self.call_hook(HookPoint::AfterDirectoryRecursion, &relative);
                let post_handle = child
                    .dir_metadata()
                    .map_err(|error| self.io_error(&relative, "verify directory handle", error))?;
                let post_path = directory
                    .symlink_metadata(&name)
                    .map_err(|error| self.io_error(&relative, "verify directory path", error))?;
                ensure_same_metadata(&pre, &post_handle).map_err(|reason| {
                    self.error(&relative, format!("directory handle changed: {reason}"))
                })?;
                ensure_same_metadata(&pre, &post_path).map_err(|reason| {
                    self.error(&relative, format!("directory path changed: {reason}"))
                })?;
            } else if pre.is_file() {
                if parent.is_empty() {
                    return Err(self.error(&relative, "top-level ordinary file is forbidden"));
                }
                #[cfg(test)]
                self.call_hook(HookPoint::BeforeFileOpen, &relative);
                let mut opened = entry
                    .open()
                    .map_err(|error| self.io_error(&relative, "open file", error))?;
                let opened_metadata = opened
                    .metadata()
                    .map_err(|error| self.io_error(&relative, "inspect file handle", error))?;
                ensure_same_metadata(&pre, &opened_metadata).map_err(|reason| {
                    self.error(&relative, format!("file changed during open: {reason}"))
                })?;
                #[cfg(test)]
                self.call_hook(HookPoint::AfterFileOpen, &relative);

                let mut bytes = Vec::new();
                opened
                    .read_to_end(&mut bytes)
                    .map_err(|error| self.io_error(&relative, "read file", error))?;
                if bytes.len() as u64 != pre.len() {
                    return Err(self.error(&relative, "file size changed during read"));
                }
                let first_read_metadata = opened.metadata().map_err(|error| {
                    self.io_error(&relative, "verify first read metadata", error)
                })?;
                ensure_same_metadata(&pre, &first_read_metadata).map_err(|reason| {
                    self.error(
                        &relative,
                        format!("file changed during first read: {reason}"),
                    )
                })?;

                #[cfg(test)]
                self.call_hook(HookPoint::AfterFirstRead, &relative);
                opened
                    .seek(SeekFrom::Start(0))
                    .map_err(|error| self.io_error(&relative, "rewind file", error))?;
                let mut verification = Vec::new();
                opened
                    .read_to_end(&mut verification)
                    .map_err(|error| self.io_error(&relative, "verify file bytes", error))?;
                #[cfg(test)]
                self.call_hook(HookPoint::AfterVerificationRead, &relative);
                let second_read_metadata = opened.metadata().map_err(|error| {
                    self.io_error(&relative, "verify second read metadata", error)
                })?;
                let post_path = directory
                    .symlink_metadata(&name)
                    .map_err(|error| self.io_error(&relative, "verify file path", error))?;
                ensure_same_metadata(&pre, &second_read_metadata).map_err(|reason| {
                    self.error(
                        &relative,
                        format!("file changed during second read: {reason}"),
                    )
                })?;
                ensure_same_metadata(&pre, &post_path).map_err(|reason| {
                    self.error(&relative, format!("file path changed after read: {reason}"))
                })?;
                if bytes != verification {
                    return Err(self.error(&relative, "file bytes changed between reads"));
                }

                files.push(FrozenFile {
                    path: relative,
                    bytes,
                    mode: normalized_mode(&pre),
                });
            } else {
                return Err(self.error(&relative, "non-regular filesystem entry is forbidden"));
            }
        }
        Ok(())
    }

    fn error(&self, path: impl AsRef<str>, reason: impl AsRef<str>) -> TreeError {
        TreeError::new(
            self.kind.error_category(),
            format!("{}: {}", path.as_ref(), reason.as_ref()),
        )
    }

    fn io_error(&self, path: impl AsRef<str>, action: &str, error: std::io::Error) -> TreeError {
        self.error(path, format!("{action}: {error}"))
    }

    #[cfg(test)]
    fn call_hook(&mut self, point: HookPoint, relative: &str) {
        if let Some(hook) = self.hook.as_deref_mut() {
            hook(point, relative);
        }
    }
}

impl TreeKind {
    fn error_category(self) -> &'static str {
        match self {
            Self::Source => "source-layer-invalid",
            Self::Overlay => "overlay-layer-invalid",
            Self::Store => "store-layer-invalid",
        }
    }
}

fn validate_artifact_path(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("empty path".to_owned());
    }
    if path.starts_with('/') {
        return Err(format!("absolute path {path}"));
    }
    if path.contains('\\') {
        return Err(format!("backslash path {path}"));
    }
    if path.contains(['\0', '\n']) {
        return Err("path contains control byte".to_owned());
    }
    let segments: Vec<_> = path.split('/').collect();
    if segments.len() < 2 || !ALLOWED_ROOTS.contains(&segments[0]) {
        return Err(format!("path is outside allowed roots {path}"));
    }
    for segment in segments {
        validate_segment(segment).map_err(|reason| format!("{path}: {reason}"))?;
    }
    Ok(())
}

fn validate_segment(segment: &str) -> Result<(), &'static str> {
    if segment.is_empty() {
        return Err("empty path segment");
    }
    if matches!(segment, "." | "..") {
        return Err("dot path segment is forbidden");
    }
    if segment.starts_with('.') {
        return Err("hidden path segment is forbidden");
    }
    if segment.contains(['\0', '\n', '\\', '/']) {
        return Err("non-canonical path segment");
    }
    if matches!(
        segment.to_ascii_lowercase().as_str(),
        "node_modules" | "cache" | "tmp" | "logs" | "log"
    ) {
        return Err("generated or dependency segment is forbidden");
    }
    Ok(())
}

pub(crate) fn is_store_data_path(path: &str) -> bool {
    if path == "config/settings_data.json" {
        return true;
    }
    let segments: Vec<_> = path.split('/').collect();
    match segments.as_slice() {
        ["sections" | "locales", file] => file.ends_with(".json"),
        ["templates", rest @ ..] => {
            !rest.is_empty() && rest.last().is_some_and(|file| file.ends_with(".json"))
        }
        _ => false,
    }
}

fn join_path(parent: &str, segment: &str) -> String {
    if parent.is_empty() {
        segment.to_owned()
    } else {
        format!("{parent}/{segment}")
    }
}

fn display_path(path: &str) -> &str {
    if path.is_empty() { "root" } else { path }
}

fn hex_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(unix)]
fn os_bytes(value: &std::ffi::OsStr) -> &[u8] {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes()
}

#[cfg(unix)]
pub(crate) fn ensure_same_metadata(
    before: &Metadata,
    after: &Metadata,
) -> Result<(), &'static str> {
    use cap_std::fs::MetadataExt;

    if before.file_type() != after.file_type() {
        return Err("type changed");
    }
    if before.dev() != after.dev() || before.ino() != after.ino() {
        return Err("identity changed");
    }
    if before.mode() != after.mode() {
        return Err("mode changed");
    }
    if before.size() != after.size() {
        return Err("size changed");
    }
    if before.mtime() != after.mtime() || before.mtime_nsec() != after.mtime_nsec() {
        return Err("mtime changed");
    }
    Ok(())
}

#[cfg(unix)]
fn normalized_mode(metadata: &Metadata) -> u32 {
    use cap_std::fs::MetadataExt;

    if metadata.mode() & 0o111 == 0 {
        0o100644
    } else {
        0o100755
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn file(path: &str, bytes: &[u8], mode: u32) -> FrozenFile {
        FrozenFile {
            path: path.to_owned(),
            bytes: bytes.to_vec(),
            mode,
        }
    }

    fn write(root: &Path, path: &str, bytes: &[u8]) {
        let destination = root.join(path);
        fs::create_dir_all(destination.parent().expect("fixture file has parent"))
            .expect("create fixture parent");
        fs::write(destination, bytes).expect("write fixture");
    }

    #[cfg(unix)]
    fn restore_modified(path: &Path, modified: std::time::SystemTime) {
        fs::File::open(path)
            .expect("open directory for time restoration")
            .set_times(fs::FileTimes::new().set_modified(modified))
            .expect("restore directory mtime");
    }

    fn assert_category(result: Result<FrozenTree, TreeError>, category: &str) {
        let error = result.expect_err("fixture must be rejected");
        assert_eq!(error.category(), category, "{error}");
    }

    fn assert_overlay_category(result: Result<OverlayInventory, TreeError>, category: &str) {
        let error = result.expect_err("overlay fixture must be rejected");
        assert_eq!(error.category(), category, "{error}");
    }

    #[test]
    fn overlay_inventory_rejects_payloads_outside_the_exact_canonical_shape() {
        for path in [
            "assets/has space.js",
            "assets/non-ascii-é.js",
            "assets/cr\r.js",
        ] {
            let temp = tempfile::tempdir().expect("create overlay fixture");
            write(temp.path(), "manifest.json", br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#);
            write(
                temp.path(),
                "patches.json",
                br#"{"version":2,"patches":[]}"#,
            );
            write(temp.path(), path, b"payload");
            assert_overlay_category(inspect_overlay(temp.path()), "overlay-layer-invalid");
        }
    }

    #[cfg(unix)]
    #[test]
    fn overlay_control_path_replacement_with_same_inode_symlink_is_rejected() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("create overlay fixture");
        write(temp.path(), "manifest.json", br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#);
        write(
            temp.path(),
            "patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        write(temp.path(), "assets/a.js", b"payload");
        let root = temp.path().to_path_buf();
        let modified = fs::metadata(&root)
            .expect("inspect root")
            .modified()
            .expect("read root modified time");
        let result = inspect_overlay_with_hook(temp.path(), move |point, relative| {
            if point == OverlayHookPoint::AfterControlOpen && relative == "manifest.json" {
                let original = root.join("manifest.json");
                let sibling = root.join("manifest-original.json");
                fs::rename(&original, &sibling).expect("move original control");
                symlink(&sibling, &original).expect("replace control with same-inode symlink");
                restore_modified(&root, modified);
            }
        });
        assert_overlay_category(result, "overlay-layer-invalid");
    }

    #[test]
    fn freezes_only_allowed_roots_in_utf8_byte_order() {
        let temp = tempfile::tempdir().expect("create fixture");
        for root in ALLOWED_ROOTS.iter().rev() {
            write(temp.path(), &format!("{root}/b"), root.as_bytes());
        }

        let tree = freeze_tree(temp.path(), TreeKind::Source).expect("freeze source");
        let paths: Vec<_> = tree.files.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "assets/b",
                "blocks/b",
                "config/b",
                "layout/b",
                "locales/b",
                "sections/b",
                "snippets/b",
                "templates/b",
            ]
        );
    }

    #[test]
    fn rejects_top_level_unknown_and_control_files() {
        for name in [
            "ordinary.liquid",
            "unknown/a",
            "manifest.json",
            "patches.json",
        ] {
            let temp = tempfile::tempdir().expect("create fixture");
            write(temp.path(), name, b"x");
            assert_category(
                freeze_tree(temp.path(), TreeKind::Source),
                "source-layer-invalid",
            );
        }
    }

    #[test]
    fn rejects_hidden_and_generated_segments_case_insensitively() {
        for segment in [".hidden", "NODE_MODULES", "Cache", "TMP", "logs", "Log"] {
            let temp = tempfile::tempdir().expect("create fixture");
            write(temp.path(), &format!("assets/{segment}/a"), b"x");
            assert_category(
                freeze_tree(temp.path(), TreeKind::Source),
                "source-layer-invalid",
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_non_utf8_path() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let temp = tempfile::tempdir().expect("create fixture");
        fs::create_dir(temp.path().join("assets")).expect("create allowed root");
        fs::write(
            temp.path()
                .join("assets")
                .join(OsString::from_vec(vec![0xff])),
            b"x",
        )
        .expect("write non-UTF-8 fixture");
        assert_category(
            freeze_tree(temp.path(), TreeKind::Source),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_root_directory_and_file_symlinks() {
        use std::os::unix::fs::symlink;

        let target = tempfile::tempdir().expect("create target");
        write(target.path(), "assets/a", b"x");
        let parent = tempfile::tempdir().expect("create parent");
        let root_link = parent.path().join("root-link");
        symlink(target.path(), &root_link).expect("create root symlink");
        assert_category(
            freeze_tree(&root_link, TreeKind::Source),
            "source-layer-invalid",
        );

        let directory_case = tempfile::tempdir().expect("create fixture");
        let outside = tempfile::tempdir().expect("create outside");
        symlink(outside.path(), directory_case.path().join("assets"))
            .expect("create directory symlink");
        assert_category(
            freeze_tree(directory_case.path(), TreeKind::Source),
            "source-layer-invalid",
        );

        let file_case = tempfile::tempdir().expect("create fixture");
        fs::create_dir(file_case.path().join("assets")).expect("create allowed root");
        symlink(
            target.path().join("assets/a"),
            file_case.path().join("assets/a"),
        )
        .expect("create file symlink");
        assert_category(
            freeze_tree(file_case.path(), TreeKind::Source),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_regular_leaf() {
        use std::os::unix::net::UnixListener;

        let temp = tempfile::tempdir().expect("create fixture");
        fs::create_dir(temp.path().join("assets")).expect("create allowed root");
        let _listener =
            UnixListener::bind(temp.path().join("assets/socket")).expect("create socket fixture");
        assert_category(
            freeze_tree(temp.path(), TreeKind::Source),
            "source-layer-invalid",
        );
    }

    #[test]
    fn source_must_be_nonempty_but_explicit_layers_may_be_empty() {
        let temp = tempfile::tempdir().expect("create fixture");
        assert_category(
            freeze_tree(temp.path(), TreeKind::Source),
            "source-layer-invalid",
        );
        assert!(
            freeze_tree(temp.path(), TreeKind::Overlay)
                .unwrap()
                .files
                .is_empty()
        );
        assert!(
            freeze_tree(temp.path(), TreeKind::Store)
                .unwrap()
                .files
                .is_empty()
        );
    }

    #[test]
    fn store_scanner_freezes_allowed_roots_and_defers_governance_to_plan() {
        for path in [
            "config/settings_data.json",
            "sections/header.json",
            "locales/en.json",
            "templates/product.json",
            "templates/custom/product.json",
        ] {
            let temp = tempfile::tempdir().expect("create fixture");
            write(temp.path(), path, b"not parsed here");
            assert_eq!(
                freeze_tree(temp.path(), TreeKind::Store)
                    .expect("accepted store data path")
                    .files[0]
                    .path,
                path
            );
        }

        for path in [
            "config/settings_schema.json",
            "sections/group/header.json",
            "locales/nested/en.json",
            "assets/app.json",
            "templates/product.liquid",
            "layout/theme.liquid",
        ] {
            let temp = tempfile::tempdir().expect("create fixture");
            write(temp.path(), path, b"x");
            assert_eq!(
                freeze_tree(temp.path(), TreeKind::Store)
                    .expect("store scanner defers path governance")
                    .files[0]
                    .path,
                path
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn normalizes_any_executable_bit_to_git_mode() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("create fixture");
        write(temp.path(), "sections/a.liquid", b"a");
        write(temp.path(), "sections/b.liquid", b"b");
        fs::set_permissions(
            temp.path().join("sections/a.liquid"),
            fs::Permissions::from_mode(0o601),
        )
        .expect("set executable fixture mode");
        fs::set_permissions(
            temp.path().join("sections/b.liquid"),
            fs::Permissions::from_mode(0o600),
        )
        .expect("set regular fixture mode");

        let tree = freeze_tree(temp.path(), TreeKind::Source).expect("freeze source");
        assert_eq!(tree.files[0].mode, 0o100755);
        assert_eq!(tree.files[1].mode, 0o100644);
    }

    #[test]
    fn hashes_file_bytes_and_theme_tree_v2_with_literal_values() {
        let entry = file("sections/a.liquid", b"x", 0o100644);
        assert_eq!(
            entry.sha256(),
            "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"
        );
        assert_eq!(
            root_hash(&[entry]).expect("hash one-file tree"),
            "63d94fdb151e685e792a99fa3e43bca32874a957992d0b1c6bfd34e122b79e3d"
        );
    }

    #[test]
    fn hash_sorts_paths_and_rejects_realistic_mutations() {
        let a = file("assets/a", b"a", 0o100644);
        let b = file("sections/b", b"b", 0o100755);
        assert_eq!(
            root_hash(&[b.clone(), a.clone()]).expect("hash unsorted input"),
            root_hash(&[a.clone(), b.clone()]).expect("hash sorted input")
        );

        let cases = [
            Vec::new(),
            vec![a.clone(), a.clone()],
            vec![
                file("assets/a", b"a", 0o100644),
                file("assets/a/b", b"b", 0o100644),
            ],
            vec![file("assets\\a", b"a", 0o100644)],
            vec![file("assets/a", b"a", 0o100600)],
        ];
        for files in cases {
            assert!(
                root_hash(&files).is_err(),
                "mutation must be rejected: {files:?}"
            );
        }
    }

    #[test]
    fn hash_rejects_nonadjacent_ancestor_file_prefix_collision() {
        let files = [
            file("assets/a", b"a", 0o100644),
            file("assets/a-aux", b"aux", 0o100644),
            file("assets/a/b", b"b", 0o100644),
        ];

        assert!(root_hash(&files).is_err());
    }

    #[test]
    fn hash_accepts_canonical_path_containing_carriage_return() {
        let files = [file("assets/a\rb", b"x", 0o100644)];

        assert!(root_hash(&files).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn detects_file_replacement_between_metadata_and_open() {
        let temp = tempfile::tempdir().expect("create fixture");
        write(temp.path(), "assets/a", b"old");
        let path = temp.path().join("assets/a");
        assert_category(
            freeze_tree_with_hook(temp.path(), TreeKind::Source, move |point, relative| {
                if point == HookPoint::BeforeFileOpen && relative == "assets/a" {
                    fs::rename(&path, path.with_extension("old")).expect("move original");
                    fs::write(&path, b"new").expect("replace file");
                }
            }),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn detects_file_path_replacement_after_successful_open() {
        let parent = tempfile::tempdir().expect("create parent");
        let root = parent.path().join("root");
        let outside = parent.path().join("outside");
        fs::create_dir(&root).expect("create root");
        fs::create_dir(&outside).expect("create outside");
        write(&root, "assets/a", b"old");
        fs::write(outside.join("replacement"), b"new").expect("write replacement");
        let public_path = root.join("assets/a");
        let directory = root.join("assets");
        let modified = fs::metadata(&directory)
            .and_then(|metadata| metadata.modified())
            .expect("read directory mtime");

        assert_category(
            freeze_tree_with_hook(&root, TreeKind::Source, move |point, relative| {
                if point == HookPoint::AfterFileOpen && relative == "assets/a" {
                    fs::rename(outside.join("replacement"), &public_path)
                        .expect("replace public file path");
                    restore_modified(&directory, modified);
                }
            }),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn detects_file_path_replacement_after_verification_read() {
        let parent = tempfile::tempdir().expect("create parent");
        let root = parent.path().join("root");
        let outside = parent.path().join("outside");
        fs::create_dir(&root).expect("create root");
        fs::create_dir(&outside).expect("create outside");
        write(&root, "assets/a", b"old");
        fs::write(outside.join("replacement"), b"new").expect("write replacement");
        let public_path = root.join("assets/a");
        let directory = root.join("assets");
        let modified = fs::metadata(&directory)
            .and_then(|metadata| metadata.modified())
            .expect("read directory mtime");

        assert_category(
            freeze_tree_with_hook(&root, TreeKind::Source, move |point, relative| {
                if point == HookPoint::AfterVerificationRead && relative == "assets/a" {
                    fs::rename(outside.join("replacement"), &public_path)
                        .expect("replace public file path");
                    restore_modified(&directory, modified);
                }
            }),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn detects_directory_swap_between_metadata_and_open() {
        let temp = tempfile::tempdir().expect("create fixture");
        write(temp.path(), "assets/a", b"old");
        let directory = temp.path().join("assets");
        assert_category(
            freeze_tree_with_hook(temp.path(), TreeKind::Source, move |point, relative| {
                if point == HookPoint::BeforeDirectoryOpen && relative == "assets" {
                    fs::rename(&directory, directory.with_extension("old"))
                        .expect("move original directory");
                    fs::create_dir(&directory).expect("replace directory");
                    fs::write(directory.join("a"), b"new").expect("write replacement");
                }
            }),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn detects_directory_path_replacement_after_recursion() {
        let parent = tempfile::tempdir().expect("create parent");
        let root = parent.path().join("root");
        let outside = parent.path().join("outside");
        let replacement = outside.join("replacement");
        fs::create_dir(&root).expect("create root");
        fs::create_dir_all(&replacement).expect("create replacement directory");
        write(&root, "assets/a", b"old");
        fs::write(replacement.join("a"), b"new").expect("write replacement file");
        let public_path = root.join("assets");
        let moved_path = outside.join("original");
        let hook_root = root.clone();
        let modified = fs::metadata(&root)
            .and_then(|metadata| metadata.modified())
            .expect("read root mtime");

        assert_category(
            freeze_tree_with_hook(&root, TreeKind::Source, move |point, relative| {
                if point == HookPoint::AfterDirectoryRecursion && relative == "assets" {
                    fs::rename(&public_path, &moved_path).expect("move public directory");
                    fs::rename(&replacement, &public_path).expect("replace public directory");
                    restore_modified(&hook_root, modified);
                }
            }),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn detects_change_between_verification_reads() {
        let temp = tempfile::tempdir().expect("create fixture");
        write(temp.path(), "assets/a", b"old");
        let path = temp.path().join("assets/a");
        assert_category(
            freeze_tree_with_hook(temp.path(), TreeKind::Source, move |point, relative| {
                if point == HookPoint::AfterFirstRead && relative == "assets/a" {
                    fs::write(&path, b"new").expect("mutate open file");
                }
            }),
            "source-layer-invalid",
        );
    }

    #[cfg(unix)]
    #[test]
    fn detects_root_replacement_at_final_verification() {
        let parent = tempfile::tempdir().expect("create parent");
        let root = parent.path().join("root");
        fs::create_dir(&root).expect("create root");
        write(&root, "assets/a", b"old");
        let hook_root = root.clone();
        assert_category(
            freeze_tree_with_hook(&root, TreeKind::Source, move |point, relative| {
                if point == HookPoint::BeforeFinalRootVerification && relative.is_empty() {
                    fs::rename(&hook_root, hook_root.with_extension("old"))
                        .expect("move original root");
                    fs::create_dir(&hook_root).expect("replace root");
                }
            }),
            "source-layer-invalid",
        );
    }

    #[test]
    fn tree_error_display_keeps_category_and_relative_context() {
        let error = TreeError {
            category: "source-layer-invalid",
            context: "assets/bad".to_owned(),
        };
        assert_eq!(error.to_string(), "source-layer-invalid: assets/bad");
    }
}
