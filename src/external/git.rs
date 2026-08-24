//! 精确、只读的 Git repository identity resolver。

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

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

pub fn resolve_repository(root: &Path) -> Result<RepositoryIdentity, GitError> {
    resolve_repository_with_environment(root, std::env::vars_os().collect())
}

pub(crate) fn resolve_repository_with_environment(
    root: &Path,
    environment: Vec<(OsString, OsString)>,
) -> Result<RepositoryIdentity, GitError> {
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
    Ok(RepositoryIdentity {
        project_root: canonical_root,
        git_dir,
        common_dir,
        object_format,
    })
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
            .metadata()
            .map_err(|error| GitError::new(format!("inspect {label} identity: {error}")))?;
        if !metadata.is_dir() {
            return Err(GitError::new(format!("{label} is not a directory")));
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
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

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
case "$*" in
  *"$FAKE_FAIL_MATCH"*) if [ -n "$FAKE_FAIL_MATCH" ]; then printf 'forced failure\n' >&2; exit 19; fi ;;
esac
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
