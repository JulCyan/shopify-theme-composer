//! 精确、只读的 Git repository identity resolver。

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::composition::patch_registry::PatchChange;

use super::process::{CapturedCommand, run_captured};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryIdentity {
    pub project_root: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    pub object_format: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitError {
    context: String,
}

impl GitError {
    pub(crate) fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }

    pub fn category(&self) -> &'static str {
        "patch-evaluator-unavailable"
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category(), self.context)
    }
}

impl std::error::Error for GitError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedVendorBlob {
    pub(crate) object_id: String,
    pub(crate) mode: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ResolvedPayloadBlob {
    pub(crate) object_id: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) sha256: String,
}

#[derive(Debug)]
pub(crate) enum GitObjectError {
    Unavailable(GitError),
    LocatorInvalid { context: String },
}

impl GitObjectError {
    pub(crate) fn category(&self) -> &'static str {
        match self {
            Self::Unavailable(_) => "patch-evaluator-unavailable",
            Self::LocatorInvalid { .. } => "patch-locator-invalid",
        }
    }

    fn locator_invalid(context: impl Into<String>) -> Self {
        Self::LocatorInvalid {
            context: context.into(),
        }
    }
}

impl fmt::Display for GitObjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(error) => error.fmt(formatter),
            Self::LocatorInvalid { context } => {
                write!(formatter, "{}: {context}", self.category())
            }
        }
    }
}

impl std::error::Error for GitObjectError {}

impl From<GitError> for GitObjectError {
    fn from(error: GitError) -> Self {
        Self::Unavailable(error)
    }
}

struct GitStartupState {
    identity: RepositoryIdentity,
    executable: PathBuf,
    environment: Vec<(OsString, OsString)>,
    fixed_environment: Vec<(OsString, OsString)>,
    root_identity: PathIdentity,
    git_dir_identity: PathIdentity,
    common_dir_identity: PathIdentity,
}

pub(crate) struct GitObjectResolver {
    identity: RepositoryIdentity,
    executable: PathBuf,
    environment: Vec<(OsString, OsString)>,
    fixed_environment: Vec<(OsString, OsString)>,
    root_identity: PathIdentity,
    git_dir_identity: PathIdentity,
    common_dir_identity: PathIdentity,
    cancellation: Box<dyn Fn() -> bool + Send + Sync>,
}

impl GitObjectResolver {
    pub(crate) fn open(
        root: &Path,
        cancellation: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, GitError> {
        Self::with_environment_and_identity_capability(
            root,
            std::env::vars_os().collect(),
            cancellation,
            platform_has_stable_directory_identity(),
        )
    }

    fn with_environment(
        root: &Path,
        environment: Vec<(OsString, OsString)>,
        cancellation: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, GitError> {
        Self::with_environment_and_identity_capability(
            root,
            environment,
            cancellation,
            platform_has_stable_directory_identity(),
        )
    }

    fn with_environment_and_identity_capability(
        root: &Path,
        environment: Vec<(OsString, OsString)>,
        cancellation: Box<dyn Fn() -> bool + Send + Sync>,
        has_stable_directory_identity: bool,
    ) -> Result<Self, GitError> {
        let startup = Self::capture_startup_with_environment(root, environment)?;
        if !has_stable_directory_identity {
            return Err(GitError::new(
                "stable directory identity is unavailable for Git object resolution",
            ));
        }
        let GitStartupState {
            identity,
            executable,
            environment,
            fixed_environment,
            root_identity,
            git_dir_identity,
            common_dir_identity,
        } = startup;
        Ok(Self {
            identity,
            executable,
            environment,
            fixed_environment,
            root_identity,
            git_dir_identity,
            common_dir_identity,
            cancellation,
        })
    }

    fn capture_startup_with_environment(
        root: &Path,
        environment: Vec<(OsString, OsString)>,
    ) -> Result<GitStartupState, GitError> {
        let canonical_root = root
            .canonicalize()
            .map_err(|error| GitError::new(format!("canonicalize project root: {error}")))?;
        let root_identity = PathIdentity::capture(&canonical_root, "project root")?;
        let path = environment
            .iter()
            .find(|(key, _)| key == "PATH")
            .map(|(_, value)| value);
        let executable = which::which_in("git", path, &canonical_root)
            .map_err(|error| GitError::new(format!("locate git executable: {error}")))?;
        let root_text = canonical_root.to_string_lossy().into_owned();
        let fixed_environment = fixed_git_environment();

        let top_level = run_git(
            &executable,
            vec![
                "--no-replace-objects".into(),
                "-C".into(),
                root_text.clone().into(),
                "rev-parse".into(),
                "--show-toplevel".into(),
            ],
            &environment,
            &fixed_environment,
        )?;
        let reported_root = PathBuf::from(parse_single_line(&top_level)?);
        if !reported_root.is_absolute() {
            return Err(GitError::new("project root is not absolute"));
        }
        if reported_root.as_os_str() != canonical_root.as_os_str() {
            return Err(GitError::new(format!(
                "project root mismatch: expected {}, got {}",
                canonical_root.display(),
                reported_root.display()
            )));
        }

        let git_dir = canonical_absolute_path(
            &run_git(
                &executable,
                vec![
                    "--no-replace-objects".into(),
                    "-C".into(),
                    root_text.clone().into(),
                    "rev-parse".into(),
                    "--absolute-git-dir".into(),
                ],
                &environment,
                &fixed_environment,
            )?,
            "git dir",
        )?;
        let git_dir_identity = PathIdentity::capture(&git_dir, "git dir")?;
        let common_dir = canonical_absolute_path(
            &run_git(
                &executable,
                vec![
                    "--no-replace-objects".into(),
                    "-C".into(),
                    root_text.into(),
                    "rev-parse".into(),
                    "--path-format=absolute".into(),
                    "--git-common-dir".into(),
                ],
                &environment,
                &fixed_environment,
            )?,
            "git common dir",
        )?;
        let common_dir_identity = PathIdentity::capture(&common_dir, "git common dir")?;
        let object_format = parse_single_line(&run_git(
            &executable,
            vec![
                "--no-replace-objects".into(),
                format!("--git-dir={}", common_dir.display()).into(),
                "rev-parse".into(),
                "--show-object-format=storage".into(),
            ],
            &environment,
            &fixed_environment,
        )?)?;
        if !matches!(object_format.as_str(), "sha1" | "sha256") {
            return Err(GitError::new(format!(
                "unsupported storage object format {object_format:?}"
            )));
        }

        root_identity.verify("project root")?;
        git_dir_identity.verify("git dir")?;
        common_dir_identity.verify("git common dir")?;
        Ok(GitStartupState {
            identity: RepositoryIdentity {
                project_root: canonical_root,
                git_dir,
                common_dir,
                object_format,
            },
            executable,
            environment,
            fixed_environment,
            root_identity,
            git_dir_identity,
            common_dir_identity,
        })
    }

    pub(crate) fn identity(&self) -> &RepositoryIdentity {
        &self.identity
    }

    #[allow(dead_code, reason = "Task 1C will schedule staged vendor resolution")]
    pub(crate) fn resolve_vendor(
        &self,
        change: &PatchChange,
    ) -> Result<ResolvedVendorBlob, GitObjectError> {
        self.validate_object_id(&change.old_vendor.locator.revision, "vendor revision")?;
        let expected_tree_path = format!("src/{}", change.path);
        if change.old_vendor.locator.tree_path != expected_tree_path {
            return Err(GitObjectError::locator_invalid(
                "vendor tree path does not match change path",
            ));
        }
        let revision = &change.old_vendor.locator.revision;
        let object_type = self.run_object(vec!["cat-file".into(), "-t".into(), revision.into()])?;
        if parse_locator_line(&object_type, "vendor object type")? != "commit" {
            return Err(GitObjectError::locator_invalid(
                "vendor revision is not a direct commit",
            ));
        }
        let tree = self.run_object(vec![
            "ls-tree".into(),
            "-z".into(),
            "--full-tree".into(),
            revision.into(),
            "--".into(),
            change.old_vendor.locator.tree_path.clone().into(),
        ])?;
        let (mode, object_id) =
            self.parse_tree_entry(&tree, &change.old_vendor.locator.tree_path)?;
        let bytes = self.run_object(vec![
            "cat-file".into(),
            "blob".into(),
            object_id.clone().into(),
        ])?;
        let sha256 = sha256_hex(&bytes);
        if sha256 != change.old_vendor.sha256 {
            return Err(GitObjectError::locator_invalid(
                "vendor blob sha256 does not match anchor",
            ));
        }
        self.ensure_available()?;
        Ok(ResolvedVendorBlob {
            object_id,
            mode,
            bytes,
            sha256,
        })
    }

    #[allow(dead_code, reason = "Task 1C will schedule staged payload resolution")]
    pub(crate) fn resolve_payload(
        &self,
        change: &PatchChange,
    ) -> Result<ResolvedPayloadBlob, GitObjectError> {
        let object_id = &change.current_patched.locator.object_id;
        self.validate_object_id(object_id, "payload object id")?;
        let object_type =
            self.run_object(vec!["cat-file".into(), "-t".into(), object_id.into()])?;
        if parse_locator_line(&object_type, "payload object type")? != "blob" {
            return Err(GitObjectError::locator_invalid(
                "payload object is not a direct blob",
            ));
        }
        let bytes = self.run_object(vec!["cat-file".into(), "blob".into(), object_id.into()])?;
        let sha256 = sha256_hex(&bytes);
        if sha256 != change.current_patched.sha256 {
            return Err(GitObjectError::locator_invalid(
                "payload blob sha256 does not match anchor",
            ));
        }
        self.ensure_available()?;
        Ok(ResolvedPayloadBlob {
            object_id: object_id.clone(),
            bytes,
            sha256,
        })
    }

    fn validate_object_id(&self, object_id: &str, label: &str) -> Result<(), GitObjectError> {
        let expected_length = if self.identity.object_format == "sha1" {
            40
        } else {
            64
        };
        if object_id.len() != expected_length
            || !object_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(GitObjectError::locator_invalid(format!(
                "{label} must be a full lowercase object id for storage format {}",
                self.identity.object_format
            )));
        }
        Ok(())
    }

    fn parse_tree_entry(
        &self,
        bytes: &[u8],
        requested_path: &str,
    ) -> Result<(String, String), GitObjectError> {
        let record = bytes
            .strip_suffix(b"\0")
            .filter(|record| !record.is_empty() && !record.contains(&0))
            .ok_or_else(|| {
                GitObjectError::locator_invalid("ls-tree must return exactly one final-NUL record")
            })?;
        let delimiter = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or_else(|| {
                GitObjectError::locator_invalid("ls-tree record is missing the path delimiter")
            })?;
        let metadata = &record[..delimiter];
        let path = &record[delimiter + 1..];
        if path != requested_path.as_bytes() {
            return Err(GitObjectError::locator_invalid(
                "ls-tree returned a different path",
            ));
        }
        let metadata = std::str::from_utf8(metadata)
            .map_err(|_| GitObjectError::locator_invalid("ls-tree metadata is not UTF-8"))?;
        let fields = metadata.split(' ').collect::<Vec<_>>();
        if fields.len() != 3 {
            return Err(GitObjectError::locator_invalid(
                "ls-tree metadata is malformed",
            ));
        }
        let mode = fields[0];
        if !matches!(mode, "100644" | "100755") {
            return Err(GitObjectError::locator_invalid(
                "ls-tree mode is not a file",
            ));
        }
        if fields[1] != "blob" {
            return Err(GitObjectError::locator_invalid("ls-tree type is not blob"));
        }
        self.validate_object_id(fields[2], "resolved vendor blob object id")?;
        Ok((mode.to_owned(), fields[2].to_owned()))
    }

    fn run_object(&self, args: Vec<OsString>) -> Result<Vec<u8>, GitObjectError> {
        self.ensure_available()?;
        let mut full_args = vec![
            "--no-replace-objects".into(),
            format!("--git-dir={}", self.identity.common_dir.display()).into(),
        ];
        full_args.extend(args);
        let output = run_captured(&CapturedCommand {
            executable: self.executable.clone(),
            args: full_args,
            environment: self.environment.clone(),
            remove_env_prefixes_ascii_case_insensitive: vec!["GIT_".to_owned()],
            environment_overrides: self.fixed_environment.clone(),
        })
        .map_err(|error| GitError::new(format!("launch git: {error}")))?;
        self.ensure_available()?;
        if !output.status.success() {
            return Err(GitObjectError::locator_invalid(format!(
                "git object command exited with status {}: {}",
                output.status,
                stderr_category(&output.stderr)
            )));
        }
        if !output.stderr.is_empty() {
            return Err(GitObjectError::locator_invalid(
                "git object command produced unexpected stderr: stderr captured",
            ));
        }
        Ok(output.stdout)
    }

    fn ensure_available(&self) -> Result<(), GitObjectError> {
        if (self.cancellation)() {
            return Err(GitError::new("Git object resolution cancelled").into());
        }
        self.root_identity.verify("project root")?;
        self.git_dir_identity.verify("git dir")?;
        self.common_dir_identity.verify("git common dir")?;
        Ok(())
    }
}

pub fn resolve_repository(root: &Path) -> Result<RepositoryIdentity, GitError> {
    if platform_has_stable_directory_identity() {
        GitObjectResolver::open(root, Box::new(|| false))
            .map(|resolver| resolver.identity().clone())
    } else {
        GitObjectResolver::capture_startup_with_environment(root, std::env::vars_os().collect())
            .map(|startup| startup.identity)
    }
}

#[allow(
    dead_code,
    reason = "retained startup test seam; Task 1C will consume the retained resolver instead"
)]
pub(crate) fn resolve_repository_with_environment(
    root: &Path,
    environment: Vec<(OsString, OsString)>,
) -> Result<RepositoryIdentity, GitError> {
    resolve_repository_with_environment_and_identity_capability(
        root,
        environment,
        platform_has_stable_directory_identity(),
    )
}

fn resolve_repository_with_environment_and_identity_capability(
    root: &Path,
    environment: Vec<(OsString, OsString)>,
    has_stable_directory_identity: bool,
) -> Result<RepositoryIdentity, GitError> {
    if has_stable_directory_identity {
        GitObjectResolver::with_environment(root, environment, Box::new(|| false))
            .map(|resolver| resolver.identity().clone())
    } else {
        GitObjectResolver::capture_startup_with_environment(root, environment)
            .map(|startup| startup.identity)
    }
}

const fn platform_has_stable_directory_identity() -> bool {
    cfg!(unix)
}

fn parse_locator_line<'a>(bytes: &'a [u8], label: &str) -> Result<&'a str, GitObjectError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| GitObjectError::locator_invalid(format!("{label} is not UTF-8")))?;
    let line = text.strip_suffix('\n').ok_or_else(|| {
        GitObjectError::locator_invalid(format!("{label} must end in exactly one newline"))
    })?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() || line.contains(['\n', '\r']) || line.trim() != line {
        return Err(GitObjectError::locator_invalid(format!(
            "{label} is not one exact non-empty line"
        )));
    }
    Ok(line)
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn stderr_category(stderr: &[u8]) -> &'static str {
    if stderr.is_empty() {
        "stderr empty"
    } else {
        "stderr captured"
    }
}

fn fixed_git_environment() -> Vec<(OsString, OsString)> {
    vec![
        ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
        ("GIT_NO_LAZY_FETCH".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        (
            "GIT_CONFIG_GLOBAL".into(),
            if cfg!(windows) { "NUL" } else { "/dev/null" }.into(),
        ),
    ]
}

fn run_git(
    executable: &Path,
    args: Vec<OsString>,
    environment: &[(OsString, OsString)],
    fixed_environment: &[(OsString, OsString)],
) -> Result<Vec<u8>, GitError> {
    let output = run_captured(&CapturedCommand {
        executable: executable.to_path_buf(),
        args,
        environment: environment.to_vec(),
        remove_env_prefixes_ascii_case_insensitive: vec!["GIT_".to_owned()],
        environment_overrides: fixed_environment.to_vec(),
    })
    .map_err(|error| GitError::new(format!("launch git: {error}")))?;
    if !output.status.success() {
        return Err(GitError::new(format!(
            "git command exited with status {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    if !output.stderr.is_empty() {
        return Err(GitError::new(format!(
            "git command produced unexpected stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(output.stdout)
}

fn parse_single_line(bytes: &[u8]) -> Result<String, GitError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| GitError::new(format!("git output is not UTF-8: {error}")))?;
    let line = text
        .strip_suffix('\n')
        .ok_or_else(|| GitError::new("git output must end in exactly one newline"))?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() || line.contains(['\n', '\r']) || line.trim() != line {
        return Err(GitError::new("git output is not one exact non-empty line"));
    }
    Ok(line.to_owned())
}

fn canonical_absolute_path(bytes: &[u8], label: &str) -> Result<PathBuf, GitError> {
    let raw = PathBuf::from(parse_single_line(bytes)?);
    if !raw.is_absolute() {
        return Err(GitError::new(format!("{label} is not absolute")));
    }
    let canonical = raw
        .canonicalize()
        .map_err(|error| GitError::new(format!("canonicalize {label}: {error}")))?;
    if raw.as_os_str() != canonical.as_os_str() {
        return Err(GitError::new(format!("{label} is not canonical")));
    }
    Ok(canonical)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PathIdentity {
    path: PathBuf,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl PathIdentity {
    fn capture(path: &Path, label: &str) -> Result<Self, GitError> {
        let metadata = path
            .symlink_metadata()
            .map_err(|error| GitError::new(format!("inspect {label} identity: {error}")))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(GitError::new(format!(
                "{label} is not a real non-symlink directory"
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(Self {
                path: path.to_path_buf(),
                device: metadata.dev(),
                inode: metadata.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                path: path.to_path_buf(),
            })
        }
    }

    fn verify(&self, label: &str) -> Result<(), GitError> {
        let current = Self::capture(&self.path, label)?;
        if current != *self {
            return Err(GitError::new(format!("{label} identity drift")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::patch_registry::{
        CurrentPatchedAnchor, GitBlobLocator, GitObjectLocator, OldVendorAnchor, PatchChange,
    };
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(unix)]
    fn fake_git(root: &Path, object_format: &str) -> (tempfile::TempDir, PathBuf) {
        let fixture = tempfile::tempdir().expect("create fake Git fixture");
        let bin = fixture.path().join("bin");
        let git_dir = fixture.path().join("git-dir");
        let common_dir = fixture.path().join("common-dir");
        fs::create_dir(&bin).expect("create fake bin");
        fs::create_dir(&git_dir).expect("create fake git dir");
        fs::create_dir(&common_dir).expect("create fake common dir");
        let executable = bin.join("git");
        fs::write(
            &executable,
            r#"#!/bin/sh
printf 'CALL' >> "$FAKE_GIT_RECORD"
for arg in "$@"; do printf '\t%s' "$arg" >> "$FAKE_GIT_RECORD"; done
printf '\nENV\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
  "$GIT_NO_REPLACE_OBJECTS" "$GIT_NO_LAZY_FETCH" "$GIT_TERMINAL_PROMPT" \
  "$GIT_CONFIG_NOSYSTEM" "$GIT_CONFIG_GLOBAL" "$GIT_POISON" "$gIt_MIXED" \
  >> "$FAKE_GIT_RECORD"
if [ "$FAKE_RECORD_HOST_ENV" = 1 ]; then
  printf 'HOSTENV\t%s\t%s\t%s\t%s\n' \
    "$PATH" "$FAKE_HOST_NEUTRAL" "$GIT_POISON" "$gIt_MIXED" \
    >> "$FAKE_GIT_RECORD"
fi
case "$*" in
  *"$FAKE_FAIL_MATCH"*)
    if [ -n "$FAKE_FAIL_MATCH" ]; then
      if [ -n "$FAKE_FAILURE_STDERR" ]; then
        printf '%s\n' "$FAKE_FAILURE_STDERR" >&2
      else
        printf 'forced failure\n' >&2
      fi
      exit 19
    fi
    ;;
esac
case "$*" in
  *"$FAKE_DRIFT_MATCH"*)
    if [ -n "$FAKE_DRIFT_MATCH" ]; then
      /bin/mv "$FAKE_DRIFT_TARGET" "$FAKE_DRIFT_TARGET-old"
      if [ "$FAKE_DRIFT_KIND" = "symlink" ]; then
        /bin/ln -s "$FAKE_DRIFT_TARGET-old" "$FAKE_DRIFT_TARGET"
      else
        /bin/mkdir "$FAKE_DRIFT_TARGET"
      fi
    fi
    ;;
esac
if [ "$3" = "cat-file" ] && [ "$4" = "-t" ]; then
  if [ "$5" = "$FAKE_VENDOR_REVISION" ]; then
    printf '%s\n' "$FAKE_VENDOR_TYPE"
    exit 0
  fi
  if [ "$5" = "$FAKE_PAYLOAD_OBJECT_ID" ]; then
    printf '%s\n' "$FAKE_PAYLOAD_TYPE"
    exit 0
  fi
  printf 'missing object\n' >&2
  exit 20
fi
if [ "$3" = "ls-tree" ] && [ "$4" = "-z" ]; then
  /bin/cat "$FAKE_LS_TREE_OUTPUT"
  exit 0
fi
if [ "$3" = "cat-file" ] && [ "$4" = "blob" ]; then
  if [ "$5" = "$FAKE_VENDOR_OBJECT_ID" ]; then
    /bin/cat "$FAKE_VENDOR_BLOB"
    exit 0
  fi
  if [ "$5" = "$FAKE_PAYLOAD_OBJECT_ID" ]; then
    /bin/cat "$FAKE_PAYLOAD_BLOB"
    exit 0
  fi
  printf 'missing blob\n' >&2
  exit 21
fi
case "$*" in
  *--show-toplevel) printf '%s\n%s' "$FAKE_PROJECT_ROOT" "$FAKE_EXTRA_OUTPUT" ;;
  *--absolute-git-dir) printf '%s\n%s' "$FAKE_GIT_DIR" "$FAKE_EXTRA_OUTPUT" ;;
  *--git-common-dir) printf '%s\n%s' "$FAKE_COMMON_DIR" "$FAKE_EXTRA_OUTPUT" ;;
  *--show-object-format=storage)
    if [ "$FAKE_DRIFT_GIT_DIR" = 1 ]; then
      /bin/mv "$FAKE_GIT_DIR" "$FAKE_GIT_DIR-old"
      /bin/mkdir "$FAKE_GIT_DIR"
    fi
    printf '%s\n%s' "$FAKE_OBJECT_FORMAT" "$FAKE_EXTRA_OUTPUT"
    ;;
  *) exit 91 ;;
esac
"#,
        )
        .expect("write fake Git");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Git runnable");
        let record = fixture.path().join("calls");
        let environment = vec![
            (OsString::from("PATH"), bin.into_os_string()),
            (
                OsString::from("FAKE_GIT_RECORD"),
                record.clone().into_os_string(),
            ),
            (
                OsString::from("FAKE_PROJECT_ROOT"),
                root.as_os_str().to_owned(),
            ),
            (
                OsString::from("FAKE_GIT_DIR"),
                git_dir
                    .canonicalize()
                    .expect("canonical fake git dir")
                    .into_os_string(),
            ),
            (
                OsString::from("FAKE_COMMON_DIR"),
                common_dir
                    .canonicalize()
                    .expect("canonical fake common dir")
                    .into_os_string(),
            ),
            (
                OsString::from("FAKE_OBJECT_FORMAT"),
                OsString::from(object_format),
            ),
            (OsString::from("GIT_POISON"), OsString::from("poison")),
            (OsString::from("gIt_MIXED"), OsString::from("mixed")),
        ];
        let encoded = environment
            .into_iter()
            .map(|(key, value)| format!("{}={}", key.to_string_lossy(), value.to_string_lossy()))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(fixture.path().join("environment"), encoded).expect("record test env");
        (fixture, record)
    }

    #[cfg(unix)]
    fn environment(fixture: &Path) -> Vec<(OsString, OsString)> {
        fs::read_to_string(fixture.join("environment"))
            .expect("read test env")
            .lines()
            .map(|line| {
                let (key, value) = line.split_once('=').expect("key=value");
                (OsString::from(key), OsString::from(value))
            })
            .collect()
    }

    #[cfg(unix)]
    fn set_environment(
        environment: &mut Vec<(OsString, OsString)>,
        key: &str,
        value: impl Into<OsString>,
    ) {
        environment.retain(|(existing, _)| existing != key);
        environment.push((key.into(), value.into()));
    }

    #[cfg(unix)]
    fn call_count(record: &Path) -> usize {
        fs::read_to_string(record)
            .expect("read fake Git calls")
            .lines()
            .filter(|line| line.starts_with("CALL"))
            .count()
    }

    #[cfg(unix)]
    #[test]
    fn object_resolver_fails_closed_after_startup_without_stable_directory_identity() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let result = GitObjectResolver::with_environment_and_identity_capability(
            &canonical,
            environment(fake.path()),
            Box::new(|| false),
            false,
        );

        let error = match result {
            Ok(_) => panic!("object resolver must fail closed without stable directory identity"),
            Err(error) => error,
        };

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert!(error.to_string().contains("stable directory identity"));
        assert_eq!(
            call_count(&record),
            4,
            "identity-only startup must remain exactly four calls"
        );
    }

    #[cfg(unix)]
    #[test]
    fn identity_only_startup_stays_four_calls_without_stable_directory_identity() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha1");

        let identity = resolve_repository_with_environment_and_identity_capability(
            &canonical,
            environment(fake.path()),
            false,
        )
        .expect("identity-only startup must remain available");

        assert_eq!(identity.project_root, canonical);
        assert_eq!(identity.object_format, "sha1");
        assert_eq!(call_count(&record), 4);
    }

    #[cfg(not(unix))]
    #[test]
    fn non_unix_object_resolver_platform_capability_is_fail_closed() {
        assert!(
            !platform_has_stable_directory_identity(),
            "non-Unix object resolution must not degrade to pathname equality"
        );
    }

    #[cfg(unix)]
    fn sha256_change(fixture: &Path) -> (PatchChange, Vec<(OsString, OsString)>) {
        let revision = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let vendor_object = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let payload_object = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        let tree_path = "src/sections/literal-$(touch no-shell).liquid";
        let vendor_bytes = b"vendor\0line\r\nno-final";
        let payload_bytes = b"\0payload\r\n\xfftail";
        let ls_tree = fixture.join("ls-tree-output");
        let vendor_blob = fixture.join("vendor-blob");
        let payload_blob = fixture.join("payload-blob");
        fs::write(
            &ls_tree,
            format!("100755 blob {vendor_object}\t{tree_path}\0").as_bytes(),
        )
        .expect("write ls-tree output");
        fs::write(&vendor_blob, vendor_bytes).expect("write vendor bytes");
        fs::write(&payload_blob, payload_bytes).expect("write payload bytes");

        let mut test_environment = environment(fixture);
        for (key, value) in [
            ("FAKE_VENDOR_REVISION", OsString::from(revision)),
            ("FAKE_VENDOR_TYPE", OsString::from("commit")),
            ("FAKE_VENDOR_OBJECT_ID", OsString::from(vendor_object)),
            ("FAKE_PAYLOAD_OBJECT_ID", OsString::from(payload_object)),
            ("FAKE_PAYLOAD_TYPE", OsString::from("blob")),
            ("FAKE_LS_TREE_OUTPUT", ls_tree.into_os_string()),
            ("FAKE_VENDOR_BLOB", vendor_blob.into_os_string()),
            ("FAKE_PAYLOAD_BLOB", payload_blob.into_os_string()),
        ] {
            set_environment(&mut test_environment, key, value);
        }
        (
            PatchChange {
                path: "sections/literal-$(touch no-shell).liquid".to_owned(),
                old_vendor: OldVendorAnchor {
                    locator: GitObjectLocator {
                        revision: revision.to_owned(),
                        tree_path: tree_path.to_owned(),
                    },
                    sha256: "50b287c0d543d4a91c8a34f6dd9da389e14589be44d84f721e1304a3c15084af"
                        .to_owned(),
                },
                current_patched: CurrentPatchedAnchor {
                    locator: GitBlobLocator {
                        object_id: payload_object.to_owned(),
                    },
                    sha256: "a27196fb57baf22b2432cd1bd3c5bcc3bd5e06d33af0b2220ab04ce6fb23c59e"
                        .to_owned(),
                },
            },
            test_environment,
        )
    }

    #[cfg(unix)]
    fn sha1_change(fixture: &Path) -> (PatchChange, Vec<(OsString, OsString)>) {
        let revision = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let vendor_object = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let payload_object = "cccccccccccccccccccccccccccccccccccccccc";
        let tree_path = "src/sections/sha1-binary.liquid";
        let vendor_bytes = b"vendor\0line\r\nno-final";
        let payload_bytes = b"\0payload\r\n\xfftail";
        let ls_tree = fixture.join("ls-tree-output");
        let vendor_blob = fixture.join("vendor-blob");
        let payload_blob = fixture.join("payload-blob");
        fs::write(
            &ls_tree,
            format!("100644 blob {vendor_object}\t{tree_path}\0").as_bytes(),
        )
        .expect("write ls-tree output");
        fs::write(&vendor_blob, vendor_bytes).expect("write vendor bytes");
        fs::write(&payload_blob, payload_bytes).expect("write payload bytes");

        let mut test_environment = environment(fixture);
        for (key, value) in [
            ("FAKE_VENDOR_REVISION", OsString::from(revision)),
            ("FAKE_VENDOR_TYPE", OsString::from("commit")),
            ("FAKE_VENDOR_OBJECT_ID", OsString::from(vendor_object)),
            ("FAKE_PAYLOAD_OBJECT_ID", OsString::from(payload_object)),
            ("FAKE_PAYLOAD_TYPE", OsString::from("blob")),
            ("FAKE_LS_TREE_OUTPUT", ls_tree.into_os_string()),
            ("FAKE_VENDOR_BLOB", vendor_blob.into_os_string()),
            ("FAKE_PAYLOAD_BLOB", payload_blob.into_os_string()),
        ] {
            set_environment(&mut test_environment, key, value);
        }
        (
            PatchChange {
                path: "sections/sha1-binary.liquid".to_owned(),
                old_vendor: OldVendorAnchor {
                    locator: GitObjectLocator {
                        revision: revision.to_owned(),
                        tree_path: tree_path.to_owned(),
                    },
                    sha256: "50b287c0d543d4a91c8a34f6dd9da389e14589be44d84f721e1304a3c15084af"
                        .to_owned(),
                },
                current_patched: CurrentPatchedAnchor {
                    locator: GitBlobLocator {
                        object_id: payload_object.to_owned(),
                    },
                    sha256: "a27196fb57baf22b2432cd1bd3c5bcc3bd5e06d33af0b2220ab04ce6fb23c59e"
                        .to_owned(),
                },
            },
            test_environment,
        )
    }

    #[cfg(unix)]
    #[test]
    fn resolves_sha256_vendor_and_payload_with_exact_nine_calls_and_raw_bytes() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, test_environment) = sha256_change(fake.path());
        let caller_cwd = std::env::current_dir().expect("read caller cwd");
        let shell_marker = caller_cwd.join("no-shell");
        assert!(
            !shell_marker.exists(),
            "shell marker fixture must start absent"
        );

        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");
        let vendor = resolver.resolve_vendor(&change).expect("resolve vendor");
        let payload = resolver.resolve_payload(&change).expect("resolve payload");

        assert_eq!(
            vendor.object_id,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        assert_eq!(vendor.mode, "100755");
        assert_eq!(vendor.bytes, b"vendor\0line\r\nno-final");
        assert_eq!(vendor.sha256, change.old_vendor.sha256);
        assert_eq!(payload.object_id, change.current_patched.locator.object_id);
        assert_eq!(payload.bytes, b"\0payload\r\n\xfftail");
        assert_eq!(payload.sha256, change.current_patched.sha256);
        assert_eq!(std::env::current_dir().expect("read cwd"), caller_cwd);
        assert!(
            !shell_marker.exists(),
            "literal object arguments must never be shell-expanded"
        );

        let common = fake
            .path()
            .join("common-dir")
            .canonicalize()
            .expect("canonical common dir");
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let calls = fs::read_to_string(record).expect("read fake Git calls");
        assert_eq!(
            calls,
            format!(
                "CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--show-toplevel\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--absolute-git-dir\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--path-format=absolute\t--git-common-dir\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t--git-dir={}\trev-parse\t--show-object-format=storage\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t--git-dir={}\tcat-file\t-t\t{}\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t--git-dir={}\tls-tree\t-z\t--full-tree\t{}\t--\t{}\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t--git-dir={}\tcat-file\tblob\t{}\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t--git-dir={}\tcat-file\t-t\t{}\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t--git-dir={}\tcat-file\tblob\t{}\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n",
                canonical.display(),
                canonical.display(),
                canonical.display(),
                common.display(),
                common.display(),
                change.old_vendor.locator.revision,
                common.display(),
                change.old_vendor.locator.revision,
                change.old_vendor.locator.tree_path,
                common.display(),
                vendor.object_id,
                common.display(),
                change.current_patched.locator.object_id,
                common.display(),
                change.current_patched.locator.object_id,
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolves_sha1_vendor_and_payload_with_exact_nine_calls_and_modes() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha1");
        let (change, test_environment) = sha1_change(fake.path());

        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");
        let vendor = resolver.resolve_vendor(&change).expect("resolve vendor");
        let payload = resolver.resolve_payload(&change).expect("resolve payload");

        assert_eq!(vendor.object_id, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
        assert_eq!(vendor.mode, "100644");
        assert_eq!(vendor.bytes, b"vendor\0line\r\nno-final");
        assert_eq!(
            vendor.sha256,
            "50b287c0d543d4a91c8a34f6dd9da389e14589be44d84f721e1304a3c15084af"
        );
        assert_eq!(
            payload.object_id,
            "cccccccccccccccccccccccccccccccccccccccc"
        );
        assert_eq!(payload.bytes, b"\0payload\r\n\xfftail");
        assert_eq!(
            payload.sha256,
            "a27196fb57baf22b2432cd1bd3c5bcc3bd5e06d33af0b2220ab04ce6fb23c59e"
        );

        let common = fake
            .path()
            .join("common-dir")
            .canonicalize()
            .expect("canonical common dir");
        let calls = fs::read_to_string(record).expect("read fake Git calls");
        let call_lines = calls
            .lines()
            .filter(|line| line.starts_with("CALL"))
            .collect::<Vec<_>>();
        assert_eq!(
            call_lines,
            vec![
                format!(
                    "CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--show-toplevel",
                    canonical.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--absolute-git-dir",
                    canonical.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--path-format=absolute\t--git-common-dir",
                    canonical.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t--git-dir={}\trev-parse\t--show-object-format=storage",
                    common.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t--git-dir={}\tcat-file\t-t\taaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    common.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t--git-dir={}\tls-tree\t-z\t--full-tree\taaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\t--\tsrc/sections/sha1-binary.liquid",
                    common.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t--git-dir={}\tcat-file\tblob\tbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    common.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t--git-dir={}\tcat-file\t-t\tcccccccccccccccccccccccccccccccccccccccc",
                    common.display()
                ),
                format!(
                    "CALL\t--no-replace-objects\t--git-dir={}\tcat-file\tblob\tcccccccccccccccccccccccccccccccccccccccc",
                    common.display()
                ),
            ]
        );
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        assert_eq!(
            calls
                .lines()
                .filter(|line| line.starts_with("ENV"))
                .collect::<Vec<_>>(),
            vec![format!("ENV\t1\t1\t0\t1\t{null}\t\t"); 9]
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_git_dir_replaced_by_symlink_after_captured_object_output() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, mut test_environment) = sha256_change(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_DRIFT_MATCH",
            format!("cat-file -t {}", change.old_vendor.locator.revision),
        );
        set_environment(
            &mut test_environment,
            "FAKE_DRIFT_TARGET",
            fake.path().join("git-dir").into_os_string(),
        );
        set_environment(&mut test_environment, "FAKE_DRIFT_KIND", "symlink");
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");

        let error = resolver
            .resolve_vendor(&change)
            .expect_err("symlink replacement must invalidate captured output");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(
            fs::read_to_string(record)
                .expect("read drift calls")
                .lines()
                .filter(|line| line.starts_with("CALL"))
                .count(),
            5,
            "no later locator call may run after post-call identity drift"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_storage_lowercase_full_object_ids_before_object_execution() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, test_environment) = sha256_change(fake.path());
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");

        for invalid in [
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "aaaaaaaaaaaa",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "HEAD",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaag",
        ] {
            let mut invalid_vendor = change.clone();
            invalid_vendor.old_vendor.locator.revision = invalid.to_owned();
            let error = resolver
                .resolve_vendor(&invalid_vendor)
                .expect_err("invalid vendor revision must fail before execution");
            assert_eq!(error.category(), "patch-locator-invalid", "{invalid}");

            let mut invalid_payload = change.clone();
            invalid_payload.current_patched.locator.object_id = invalid.to_owned();
            let error = resolver
                .resolve_payload(&invalid_payload)
                .expect_err("invalid payload object id must fail before execution");
            assert_eq!(error.category(), "patch-locator-invalid", "{invalid}");
        }
        let mut wrong_tree_path = change;
        wrong_tree_path.old_vendor.locator.tree_path = "src/sections/alias.liquid".to_owned();
        let error = resolver
            .resolve_vendor(&wrong_tree_path)
            .expect_err("treePath must stay exact for the change path");
        assert_eq!(error.category(), "patch-locator-invalid");
        assert_eq!(
            call_count(&record),
            4,
            "invalid ids must not execute object Git"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_vendor_noncommit_missing_and_malformed_type_as_locator_invalid() {
        for object_type in ["tag", "tree", "blob", "commit\nextra", " commit"] {
            let repository = tempfile::tempdir().expect("create repository root");
            let canonical = repository.path().canonicalize().expect("canonical root");
            let (fake, record) = fake_git(&canonical, "sha256");
            let (change, mut test_environment) = sha256_change(fake.path());
            set_environment(&mut test_environment, "FAKE_VENDOR_TYPE", object_type);
            let resolver = GitObjectResolver::with_environment(
                &canonical,
                test_environment,
                Box::new(|| false),
            )
            .expect("start fake resolver");

            let error = resolver
                .resolve_vendor(&change)
                .expect_err("vendor revision must be a direct commit");

            assert_eq!(error.category(), "patch-locator-invalid", "{object_type:?}");
            assert_eq!(call_count(&record), 5, "{object_type:?}");
        }

        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, mut test_environment) = sha256_change(fake.path());
        set_environment(&mut test_environment, "FAKE_FAIL_MATCH", "cat-file -t");
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");
        let error = resolver
            .resolve_vendor(&change)
            .expect_err("missing vendor revision must be invalid");
        assert_eq!(error.category(), "patch-locator-invalid");
        assert_eq!(call_count(&record), 5);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_malformed_vendor_tree_records_paths_types_modes_and_object_ids() {
        let object_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let requested = "src/sections/literal-$(touch no-shell).liquid";
        let valid = format!("100644 blob {object_id}\t{requested}\0");
        let cases = vec![
            ("empty", Vec::new()),
            ("missing final NUL", valid.trim_end_matches('\0').as_bytes().to_vec()),
            ("multiple records", format!("{valid}{valid}").into_bytes()),
            (
                "wrong exact path",
                format!("100644 blob {object_id}\tsrc/sections/other.liquid\0").into_bytes(),
            ),
            (
                "nonblob type",
                format!("100644 tree {object_id}\t{requested}\0").into_bytes(),
            ),
            (
                "tree mode",
                format!("040000 tree {object_id}\t{requested}\0").into_bytes(),
            ),
            (
                "symlink mode",
                format!("120000 blob {object_id}\t{requested}\0").into_bytes(),
            ),
            (
                "submodule mode",
                format!("160000 commit {object_id}\t{requested}\0").into_bytes(),
            ),
            (
                "arbitrary mode",
                format!("100600 blob {object_id}\t{requested}\0").into_bytes(),
            ),
            (
                "short object id",
                format!("100644 blob bbbbbbbbbbbb\t{requested}\0").into_bytes(),
            ),
            (
                "uppercase object id",
                format!(
                    "100644 blob BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB\t{requested}\0"
                )
                .into_bytes(),
            ),
            (
                "extra metadata field",
                format!("100644 blob {object_id} extra\t{requested}\0").into_bytes(),
            ),
            (
                "missing path delimiter",
                format!("100644 blob {object_id} {requested}\0").into_bytes(),
            ),
        ];

        for (label, output) in cases {
            let repository = tempfile::tempdir().expect("create repository root");
            let canonical = repository.path().canonicalize().expect("canonical root");
            let (fake, record) = fake_git(&canonical, "sha256");
            let (change, test_environment) = sha256_change(fake.path());
            fs::write(fake.path().join("ls-tree-output"), output).expect("replace ls-tree output");
            let resolver = GitObjectResolver::with_environment(
                &canonical,
                test_environment,
                Box::new(|| false),
            )
            .expect("start fake resolver");

            let error = resolver
                .resolve_vendor(&change)
                .expect_err("malformed tree result must fail");

            assert_eq!(error.category(), "patch-locator-invalid", "{label}");
            assert_eq!(call_count(&record), 6, "{label}");
        }

        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, mut test_environment) = sha256_change(fake.path());
        set_environment(&mut test_environment, "FAKE_FAIL_MATCH", "ls-tree");
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");
        let error = resolver
            .resolve_vendor(&change)
            .expect_err("missing vendor path must be invalid");
        assert_eq!(error.category(), "patch-locator-invalid");
        assert_eq!(call_count(&record), 6);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_payload_nonblob_missing_and_malformed_type_as_locator_invalid() {
        for object_type in ["commit", "tag", "tree", "blob\nextra", " blob"] {
            let repository = tempfile::tempdir().expect("create repository root");
            let canonical = repository.path().canonicalize().expect("canonical root");
            let (fake, record) = fake_git(&canonical, "sha256");
            let (change, mut test_environment) = sha256_change(fake.path());
            set_environment(&mut test_environment, "FAKE_PAYLOAD_TYPE", object_type);
            let resolver = GitObjectResolver::with_environment(
                &canonical,
                test_environment,
                Box::new(|| false),
            )
            .expect("start fake resolver");

            let error = resolver
                .resolve_payload(&change)
                .expect_err("payload object must be a direct blob");

            assert_eq!(error.category(), "patch-locator-invalid", "{object_type:?}");
            assert_eq!(call_count(&record), 5, "{object_type:?}");
        }

        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, mut test_environment) = sha256_change(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_FAIL_MATCH",
            change.current_patched.locator.object_id.clone(),
        );
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");
        let error = resolver
            .resolve_payload(&change)
            .expect_err("missing payload object must be invalid");
        assert_eq!(error.category(), "patch-locator-invalid");
        assert_eq!(call_count(&record), 5);
    }

    #[cfg(unix)]
    #[test]
    fn hashes_exact_vendor_and_payload_bytes_instead_of_trusting_anchor_text() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, test_environment) = sha256_change(fake.path());
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");

        let mut wrong_vendor = change.clone();
        wrong_vendor.old_vendor.sha256 =
            "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".to_owned();
        let error = resolver
            .resolve_vendor(&wrong_vendor)
            .expect_err("vendor raw byte mismatch must fail");
        assert_eq!(error.category(), "patch-locator-invalid");

        let mut wrong_payload = change;
        wrong_payload.current_patched.sha256 =
            "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".to_owned();
        let error = resolver
            .resolve_payload(&wrong_payload)
            .expect_err("payload raw byte mismatch must fail");
        assert_eq!(error.category(), "patch-locator-invalid");
        assert_eq!(call_count(&record), 9);
    }

    #[cfg(unix)]
    #[test]
    fn cancellation_before_and_after_output_is_unavailable_and_stops_later_calls() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, test_environment) = sha256_change(fake.path());
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| true))
                .expect("startup is captured before object cancellation");
        let error = resolver
            .resolve_vendor(&change)
            .expect_err("pre-call cancellation must fail");
        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(call_count(&record), 4);

        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, test_environment) = sha256_change(fake.path());
        let checks = Arc::new(AtomicUsize::new(0));
        let cancellation_checks = Arc::clone(&checks);
        let resolver = GitObjectResolver::with_environment(
            &canonical,
            test_environment,
            Box::new(move || cancellation_checks.fetch_add(1, Ordering::SeqCst) + 1 == 2),
        )
        .expect("start fake resolver");
        let error = resolver
            .resolve_payload(&change)
            .expect_err("post-output cancellation must invalidate captured bytes");
        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(call_count(&record), 5);
    }

    #[cfg(unix)]
    #[test]
    fn frozen_common_dir_ignores_later_worktree_pointer_changes() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, test_environment) = sha256_change(fake.path());
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");
        let changed_common = tempfile::tempdir().expect("create changed common pointer target");
        fs::write(
            fake.path().join("git-dir").join("commondir"),
            changed_common.path().as_os_str().as_encoded_bytes(),
        )
        .expect("change mutable worktree commondir pointer");

        resolver
            .resolve_vendor(&change)
            .expect("resolve frozen vendor");
        resolver
            .resolve_payload(&change)
            .expect("resolve frozen payload");

        assert_eq!(call_count(&record), 9);
        assert!(
            fs::read_to_string(record)
                .expect("read frozen calls")
                .lines()
                .filter(|line| line.starts_with("CALL"))
                .skip(4)
                .all(|line| line.contains(&format!(
                    "--git-dir={}",
                    fake.path()
                        .join("common-dir")
                        .canonicalize()
                        .expect("canonical common dir")
                        .display()
                )) && !line.contains("\t-C\t")),
            "object commands must select only the frozen common dir"
        );
    }

    const HOST_ENV_CHILD: &str = "SHOPIFY_THEME_COMPOSER_GIT_HOST_ENV_CHILD";
    const HOST_ENV_CHILD_VALUE: &str = "task-1b2-isolated-v1";

    #[cfg(unix)]
    #[test]
    fn frozen_host_environment_is_observable_in_isolated_subprocess() {
        let completed = std::process::Command::new(
            std::env::current_exe().expect("resolve current test executable"),
        )
        .arg("external::git::tests::frozen_host_environment_subprocess_entry")
        .arg("--exact")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(HOST_ENV_CHILD, HOST_ENV_CHILD_VALUE)
        .output()
        .expect("run isolated host environment test subprocess");

        assert!(
            completed.status.success(),
            "isolated host environment test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&completed.stdout),
            String::from_utf8_lossy(&completed.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn frozen_host_environment_subprocess_entry() {
        if std::env::var(HOST_ENV_CHILD).as_deref() != Ok(HOST_ENV_CHILD_VALUE) {
            return;
        }

        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, mut initial_environment) = sha256_change(fake.path());
        set_environment(&mut initial_environment, "FAKE_RECORD_HOST_ENV", "1");
        set_environment(
            &mut initial_environment,
            "FAKE_HOST_NEUTRAL",
            "initial-neutral",
        );
        let initial_path = initial_environment
            .iter()
            .find(|(key, _)| key == "PATH")
            .map(|(_, value)| value.clone())
            .expect("initial PATH");

        // SAFETY: this exact entry runs alone in a dedicated child process with
        // `--test-threads=1`; no other test or resolver thread can observe these mutations.
        unsafe {
            for (key, value) in &initial_environment {
                std::env::set_var(key, value);
            }
        }
        let resolver = GitObjectResolver::open(&canonical, Box::new(|| false))
            .expect("start resolver from actual child host environment");

        let alternate = tempfile::tempdir().expect("create alternate PATH");
        let alternate_bin = alternate.path().join("bin");
        fs::create_dir(&alternate_bin).expect("create alternate bin");
        let alternate_marker = alternate.path().join("alternate-git-called");
        let alternate_git = alternate_bin.join("git");
        fs::write(
            &alternate_git,
            format!(
                "#!/bin/sh\nprintf called > '{}'\nexit 99\n",
                alternate_marker.display()
            ),
        )
        .expect("write alternate Git");
        fs::set_permissions(&alternate_git, fs::Permissions::from_mode(0o755))
            .expect("make alternate Git runnable");

        // SAFETY: the same isolated single-test child invariant above still holds.
        unsafe {
            std::env::set_var("PATH", &alternate_bin);
            std::env::set_var("FAKE_HOST_NEUTRAL", "mutated-neutral");
            std::env::set_var("GIT_POISON", "mutated-uppercase");
            std::env::set_var("gIt_MIXED", "mutated-mixed-case");
        }

        resolver
            .resolve_vendor(&change)
            .expect("resolve vendor from frozen environment");
        resolver
            .resolve_payload(&change)
            .expect("resolve payload from frozen environment");

        assert!(
            !alternate_marker.exists(),
            "object calls must reuse the initial absolute executable"
        );
        assert_eq!(call_count(&record), 9);
        let calls = fs::read_to_string(record).expect("read host environment call record");
        let expected_host = format!(
            "HOSTENV\t{}\tinitial-neutral\t\t",
            initial_path.to_string_lossy()
        );
        assert_eq!(
            calls
                .lines()
                .filter(|line| line.starts_with("HOSTENV"))
                .collect::<Vec<_>>(),
            vec![expected_host; 9],
            "startup and object calls must receive the initial neutral snapshot with GIT_* removed"
        );
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        assert_eq!(
            calls
                .lines()
                .filter(|line| line.starts_with("ENV"))
                .collect::<Vec<_>>(),
            vec![format!("ENV\t1\t1\t0\t1\t{null}\t\t"); 9],
            "all calls must keep the five exact Git overrides after host mutation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn frozen_executable_launch_failure_is_unavailable() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, test_environment) = sha256_change(fake.path());
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");
        fs::rename(
            fake.path().join("bin/git"),
            fake.path().join("bin/git-moved"),
        )
        .expect("make frozen executable unavailable");

        let error = resolver
            .resolve_payload(&change)
            .expect_err("launch failure must be unavailable");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(call_count(&record), 4);
    }

    #[cfg(unix)]
    #[test]
    fn ordinary_locator_failure_does_not_echo_captured_stderr_bytes() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, mut test_environment) = sha256_change(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_FAIL_MATCH",
            change.current_patched.locator.object_id.clone(),
        );
        set_environment(
            &mut test_environment,
            "FAKE_FAILURE_STDERR",
            "synthetic-environment-and-source-secret",
        );
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");

        let error = resolver
            .resolve_payload(&change)
            .expect_err("nonzero object lookup must be invalid");

        assert_eq!(error.category(), "patch-locator-invalid");
        assert!(
            !error
                .to_string()
                .contains("synthetic-environment-and-source-secret"),
            "captured stderr contents must not be exposed"
        );
        assert!(error.to_string().contains("stderr captured"));
        assert_eq!(call_count(&record), 5);
    }

    #[cfg(unix)]
    #[test]
    fn post_call_identity_drift_overrides_malformed_captured_output() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");
        let (change, mut test_environment) = sha256_change(fake.path());
        set_environment(&mut test_environment, "FAKE_VENDOR_TYPE", "tag");
        set_environment(
            &mut test_environment,
            "FAKE_DRIFT_MATCH",
            format!("cat-file -t {}", change.old_vendor.locator.revision),
        );
        set_environment(
            &mut test_environment,
            "FAKE_DRIFT_TARGET",
            fake.path().join("git-dir").into_os_string(),
        );
        set_environment(&mut test_environment, "FAKE_DRIFT_KIND", "directory");
        let resolver =
            GitObjectResolver::with_environment(&canonical, test_environment, Box::new(|| false))
                .expect("start fake resolver");

        let error = resolver
            .resolve_vendor(&change)
            .expect_err("identity drift must override malformed captured type");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert_eq!(call_count(&record), 5);
    }

    #[cfg(unix)]
    #[test]
    fn root_git_and_common_identity_replacement_after_every_object_call_is_unavailable() {
        struct Stage {
            label: &'static str,
            matcher: &'static str,
            expected_calls: usize,
            payload_stage: bool,
        }
        let stages = [
            Stage {
                label: "vendor type",
                matcher: "cat-file -t aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                expected_calls: 5,
                payload_stage: false,
            },
            Stage {
                label: "vendor tree",
                matcher: "ls-tree -z --full-tree aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                expected_calls: 6,
                payload_stage: false,
            },
            Stage {
                label: "vendor blob",
                matcher: "cat-file blob bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                expected_calls: 7,
                payload_stage: false,
            },
            Stage {
                label: "payload type",
                matcher: "cat-file -t cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                expected_calls: 8,
                payload_stage: true,
            },
            Stage {
                label: "payload blob",
                matcher: "cat-file blob cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                expected_calls: 9,
                payload_stage: true,
            },
        ];

        for replacement_kind in ["directory", "symlink"] {
            for target_label in ["project root", "git dir", "git common dir"] {
                for stage in &stages {
                    let repository_parent = tempfile::tempdir().expect("create repository parent");
                    let project_root = repository_parent.path().join("project-root");
                    fs::create_dir(&project_root).expect("create project root");
                    let canonical = project_root.canonicalize().expect("canonical root");
                    let (fake, record) = fake_git(&canonical, "sha256");
                    let (change, mut test_environment) = sha256_change(fake.path());
                    let target = match target_label {
                        "project root" => canonical.clone(),
                        "git dir" => fake.path().join("git-dir"),
                        "git common dir" => fake.path().join("common-dir"),
                        _ => unreachable!(),
                    };
                    set_environment(&mut test_environment, "FAKE_DRIFT_MATCH", stage.matcher);
                    set_environment(
                        &mut test_environment,
                        "FAKE_DRIFT_TARGET",
                        target.into_os_string(),
                    );
                    set_environment(&mut test_environment, "FAKE_DRIFT_KIND", replacement_kind);
                    let resolver = GitObjectResolver::with_environment(
                        &canonical,
                        test_environment,
                        Box::new(|| false),
                    )
                    .expect("start fake resolver");

                    let error = if stage.payload_stage {
                        resolver
                            .resolve_vendor(&change)
                            .expect("vendor must finish before payload drift");
                        resolver.resolve_payload(&change).map(|_| ())
                    } else {
                        resolver.resolve_vendor(&change).map(|_| ())
                    }
                    .expect_err("post-call replacement must invalidate captured output");

                    assert_eq!(
                        error.category(),
                        "patch-evaluator-unavailable",
                        "{} / {target_label} / {}",
                        replacement_kind,
                        stage.label
                    );
                    assert_eq!(
                        call_count(&record),
                        stage.expected_calls,
                        "{} / {target_label} / {}",
                        replacement_kind,
                        stage.label
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn root_git_and_common_identity_replacement_before_every_object_call_stops_execution() {
        struct Stage {
            label: &'static str,
            cancellation_check: usize,
            expected_calls: usize,
            payload_method: bool,
        }
        let stages = [
            Stage {
                label: "vendor type",
                cancellation_check: 1,
                expected_calls: 4,
                payload_method: false,
            },
            Stage {
                label: "vendor tree",
                cancellation_check: 3,
                expected_calls: 5,
                payload_method: false,
            },
            Stage {
                label: "vendor blob",
                cancellation_check: 5,
                expected_calls: 6,
                payload_method: false,
            },
            Stage {
                label: "payload type",
                cancellation_check: 1,
                expected_calls: 4,
                payload_method: true,
            },
            Stage {
                label: "payload blob",
                cancellation_check: 3,
                expected_calls: 5,
                payload_method: true,
            },
        ];

        for replacement_kind in ["directory", "symlink"] {
            for target_label in ["project root", "git dir", "git common dir"] {
                for stage in &stages {
                    let repository_parent = tempfile::tempdir().expect("create repository parent");
                    let project_root = repository_parent.path().join("project-root");
                    fs::create_dir(&project_root).expect("create project root");
                    let canonical = project_root.canonicalize().expect("canonical root");
                    let (fake, record) = fake_git(&canonical, "sha256");
                    let (change, test_environment) = sha256_change(fake.path());
                    let target = match target_label {
                        "project root" => canonical.clone(),
                        "git dir" => fake.path().join("git-dir"),
                        "git common dir" => fake.path().join("common-dir"),
                        _ => unreachable!(),
                    };
                    let checks = Arc::new(AtomicUsize::new(0));
                    let cancellation_checks = Arc::clone(&checks);
                    let cancellation_check = stage.cancellation_check;
                    let symlink_replacement = replacement_kind == "symlink";
                    let resolver = GitObjectResolver::with_environment(
                        &canonical,
                        test_environment,
                        Box::new(move || {
                            let check = cancellation_checks.fetch_add(1, Ordering::SeqCst) + 1;
                            if check == cancellation_check {
                                let old = target.with_file_name(format!(
                                    "{}-old",
                                    target
                                        .file_name()
                                        .expect("identity target name")
                                        .to_string_lossy()
                                ));
                                fs::rename(&target, &old).expect("move identity target");
                                if symlink_replacement {
                                    std::os::unix::fs::symlink(&old, &target)
                                        .expect("replace identity with symlink");
                                } else {
                                    fs::create_dir(&target)
                                        .expect("replace identity with directory");
                                }
                            }
                            false
                        }),
                    )
                    .expect("start fake resolver");

                    let error = if stage.payload_method {
                        resolver.resolve_payload(&change).map(|_| ())
                    } else {
                        resolver.resolve_vendor(&change).map(|_| ())
                    }
                    .expect_err("pre-call replacement must stop command execution");

                    assert_eq!(
                        error.category(),
                        "patch-evaluator-unavailable",
                        "{} / {target_label} / {}",
                        replacement_kind,
                        stage.label
                    );
                    assert_eq!(
                        call_count(&record),
                        stage.expected_calls,
                        "{} / {target_label} / {}",
                        replacement_kind,
                        stage.label
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn runs_exact_four_structured_calls_with_exact_sanitized_git_environment() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, record) = fake_git(&canonical, "sha256");

        let identity = resolve_repository_with_environment(&canonical, environment(fake.path()))
            .expect("resolve fake repository");

        let common = fake.path().join("common-dir");
        assert_eq!(identity.project_root, canonical);
        assert_eq!(
            identity.git_dir,
            fake.path()
                .join("git-dir")
                .canonicalize()
                .expect("canonical fake git dir")
        );
        let common = common.canonicalize().expect("canonical fake common dir");
        assert_eq!(identity.common_dir, common);
        assert_eq!(identity.object_format, "sha256");
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let calls = fs::read_to_string(record).expect("read fake Git calls");
        assert_eq!(
            calls,
            format!(
                "CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--show-toplevel\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--absolute-git-dir\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t-C\t{}\trev-parse\t--path-format=absolute\t--git-common-dir\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n\
                 CALL\t--no-replace-objects\t--git-dir={}\trev-parse\t--show-object-format=storage\n\
                 ENV\t1\t1\t0\t1\t{null}\t\t\n",
                canonical.display(),
                canonical.display(),
                canonical.display(),
                common.display(),
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_project_root_dot_alias_with_component_equal_raw_text() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let raw_alias = PathBuf::from(format!("{}/.", canonical.display()));
        assert_eq!(raw_alias, canonical, "fixture must be component-equal");
        assert_ne!(
            raw_alias.as_os_str(),
            canonical.as_os_str(),
            "fixture must preserve distinct raw text"
        );
        let (fake, _) = fake_git(&canonical, "sha1");
        let mut test_environment = environment(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_PROJECT_ROOT",
            raw_alias.into_os_string(),
        );

        let error = resolve_repository_with_environment(&canonical, test_environment)
            .expect_err("raw project root dot alias must fail");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert!(error.context.contains("project root mismatch"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_git_dir_dot_alias_with_component_equal_raw_text() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, _) = fake_git(&canonical, "sha1");
        let canonical_git_dir = fake
            .path()
            .join("git-dir")
            .canonicalize()
            .expect("canonical fake git dir");
        let raw_alias = PathBuf::from(format!("{}/.", canonical_git_dir.display()));
        assert_eq!(
            raw_alias, canonical_git_dir,
            "fixture must be component-equal"
        );
        assert_ne!(
            raw_alias.as_os_str(),
            canonical_git_dir.as_os_str(),
            "fixture must preserve distinct raw text"
        );
        let mut test_environment = environment(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_GIT_DIR",
            raw_alias.into_os_string(),
        );

        let error = resolve_repository_with_environment(&canonical, test_environment)
            .expect_err("raw git dir dot alias must fail");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert!(
            error.context.contains("git dir is not canonical"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_common_dir_duplicate_separator_with_component_equal_raw_text() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, _) = fake_git(&canonical, "sha1");
        let canonical_common_dir = fake
            .path()
            .join("common-dir")
            .canonicalize()
            .expect("canonical fake common dir");
        let raw_alias = PathBuf::from(format!("{}//", canonical_common_dir.display()));
        assert_eq!(
            raw_alias, canonical_common_dir,
            "fixture must be component-equal"
        );
        assert_ne!(
            raw_alias.as_os_str(),
            canonical_common_dir.as_os_str(),
            "fixture must preserve distinct raw text"
        );
        let mut test_environment = environment(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_COMMON_DIR",
            raw_alias.into_os_string(),
        );

        let error = resolve_repository_with_environment(&canonical, test_environment)
            .expect_err("raw common dir duplicate separator must fail");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert!(
            error.context.contains("git common dir is not canonical"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_git_dir_symlink_alias_even_when_it_resolves_to_the_same_directory() {
        use std::os::unix::fs::symlink;

        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, _) = fake_git(&canonical, "sha1");
        let alias = fake.path().join("git-dir-alias");
        symlink(fake.path().join("git-dir"), &alias).expect("create git dir alias");
        let mut test_environment = environment(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_GIT_DIR",
            alias.into_os_string(),
        );

        let error = resolve_repository_with_environment(&canonical, test_environment)
            .expect_err("raw git dir alias must fail");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert!(
            error.context.contains("git dir is not canonical"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_common_dir_dotdot_alias_even_when_it_resolves_to_the_same_directory() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (fake, _) = fake_git(&canonical, "sha1");
        fs::create_dir(fake.path().join("alias-component")).expect("create alias component");
        let alias = fake
            .path()
            .join("alias-component")
            .join("..")
            .join("common-dir");
        let mut test_environment = environment(fake.path());
        set_environment(
            &mut test_environment,
            "FAKE_COMMON_DIR",
            alias.into_os_string(),
        );

        let error = resolve_repository_with_environment(&canonical, test_environment)
            .expect_err("raw common dir dotdot alias must fail");

        assert_eq!(error.category(), "patch-evaluator-unavailable");
        assert!(
            error.context.contains("git common dir is not canonical"),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn accepts_sha1_and_rejects_lookup_identity_and_format_failures() {
        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        let (sha1, _) = fake_git(&canonical, "sha1");
        assert_eq!(
            resolve_repository_with_environment(&canonical, environment(sha1.path()))
                .expect("sha1 is supported")
                .object_format,
            "sha1"
        );

        let missing = vec![(OsString::from("PATH"), OsString::from("/missing"))];
        assert_eq!(
            resolve_repository_with_environment(&canonical, missing)
                .expect_err("Git lookup must fail")
                .category(),
            "patch-evaluator-unavailable"
        );

        let other = tempfile::tempdir().expect("create mismatched root");
        let (mismatch, _) = fake_git(other.path(), "sha1");
        assert_eq!(
            resolve_repository_with_environment(&canonical, environment(mismatch.path()))
                .expect_err("root mismatch must fail")
                .category(),
            "patch-evaluator-unavailable"
        );

        let (unsupported, _) = fake_git(&canonical, "sha512");
        assert_eq!(
            resolve_repository_with_environment(&canonical, environment(unsupported.path()))
                .expect_err("unsupported format must fail")
                .category(),
            "patch-evaluator-unavailable"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_each_command_failure_malformed_paths_extra_output_and_identity_drift() {
        use std::os::unix::fs::symlink;

        let repository = tempfile::tempdir().expect("create repository root");
        let canonical = repository.path().canonicalize().expect("canonical root");
        for (stage, expected_calls) in [
            ("--show-toplevel", 1),
            ("--absolute-git-dir", 2),
            ("--git-common-dir", 3),
            ("--show-object-format=storage", 4),
        ] {
            let (fake, record) = fake_git(&canonical, "sha1");
            let mut test_environment = environment(fake.path());
            set_environment(&mut test_environment, "FAKE_FAIL_MATCH", stage);
            let error = resolve_repository_with_environment(&canonical, test_environment)
                .expect_err("forced command failure must block");
            assert_eq!(error.category(), "patch-evaluator-unavailable");
            assert_eq!(
                fs::read_to_string(record)
                    .expect("read failure calls")
                    .lines()
                    .filter(|line| line.starts_with("CALL"))
                    .count(),
                expected_calls,
                "{stage}"
            );
        }

        let (relative_git, _) = fake_git(&canonical, "sha1");
        let mut test_environment = environment(relative_git.path());
        set_environment(&mut test_environment, "FAKE_GIT_DIR", "relative/git-dir");
        assert!(
            resolve_repository_with_environment(&canonical, test_environment).is_err(),
            "relative git dir must fail"
        );

        let (missing_common, _) = fake_git(&canonical, "sha1");
        let mut test_environment = environment(missing_common.path());
        set_environment(
            &mut test_environment,
            "FAKE_COMMON_DIR",
            canonical.join("missing-common").into_os_string(),
        );
        assert!(
            resolve_repository_with_environment(&canonical, test_environment).is_err(),
            "missing common dir identity must fail"
        );

        let alias_parent = tempfile::tempdir().expect("create root alias parent");
        let alias = alias_parent.path().join("root-alias");
        symlink(&canonical, &alias).expect("create non-canonical root alias");
        let (noncanonical_root, _) = fake_git(&canonical, "sha1");
        let mut test_environment = environment(noncanonical_root.path());
        set_environment(
            &mut test_environment,
            "FAKE_PROJECT_ROOT",
            alias.into_os_string(),
        );
        assert!(
            resolve_repository_with_environment(&canonical, test_environment).is_err(),
            "non-canonical reported root must fail exact root identity"
        );

        let (extra_output, _) = fake_git(&canonical, "sha1");
        let mut test_environment = environment(extra_output.path());
        set_environment(&mut test_environment, "FAKE_EXTRA_OUTPUT", "unexpected\n");
        assert!(
            resolve_repository_with_environment(&canonical, test_environment).is_err(),
            "extra output must fail"
        );

        let (identity_drift, _) = fake_git(&canonical, "sha1");
        let mut test_environment = environment(identity_drift.path());
        set_environment(&mut test_environment, "FAKE_DRIFT_GIT_DIR", "1");
        let error = resolve_repository_with_environment(&canonical, test_environment)
            .expect_err("git directory identity drift must fail");
        assert!(error.context.contains("identity drift"), "{error}");
    }
}
