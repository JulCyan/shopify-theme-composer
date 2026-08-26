use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitFamily, ConnectedGitRunner, ConnectedProcessError,
    ConnectedRemoteIdentity, inspect_initial_connected_with_runner,
    validate_connected_execution_with_runner,
};

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BRANCH: &str = "deploy/config/store/catalog";
const URL: &str = "ssh://synthetic@example.invalid/theme.git";

struct FakeRunner {
    calls: Vec<ConnectedGitCall>,
    outputs: VecDeque<Result<Vec<u8>, ConnectedProcessError>>,
}

impl FakeRunner {
    fn successful() -> Self {
        Self {
            calls: Vec::new(),
            outputs: VecDeque::from([
                Ok(format!("\u{205f}{URL}\u{3000}").into_bytes()),
                Ok(format!("\n{URL}\n").into_bytes()),
                Ok(format!("\u{205f}{BRANCH}\u{3000}").into_bytes()),
                Ok(b"!! .shopify/cache\n!! .shopify/state\n".to_vec()),
                Ok(format!("\n{HEAD}\n").into_bytes()),
            ]),
        }
    }
}

impl ConnectedGitRunner for FakeRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        self.calls.push(call);
        self.outputs.pop_front().expect("one fake Git result")
    }
}

fn expected_call(root: &Path, family: ConnectedGitFamily, arguments: &[&str]) -> ConnectedGitCall {
    ConnectedGitCall {
        root: root.to_path_buf(),
        arguments: arguments.iter().map(OsString::from).collect(),
        family,
    }
}

#[test]
fn initial_inspection_runs_identity_readiness_and_head_in_the_exact_five_call_order() {
    let project = tempfile::tempdir().expect("create project root");
    let resolved = project.path().join("connected-root");
    let mut runner = FakeRunner::successful();

    let inspection = inspect_initial_connected_with_runner(
        project.path(),
        Path::new("connected/../connected-root"),
        BRANCH,
        &mut runner,
    )
    .expect("inspect connected repository");
    assert_eq!(inspection.root, resolved);
    assert_eq!(inspection.identity.fetch_url, URL);
    assert_eq!(inspection.identity.push_urls, [URL]);
    assert_eq!(inspection.head, HEAD);
    assert_eq!(
        runner.calls,
        [
            expected_call(
                &resolved,
                ConnectedGitFamily::CombinedOutput,
                &["remote", "get-url", "origin"],
            ),
            expected_call(
                &resolved,
                ConnectedGitFamily::CombinedOutput,
                &["remote", "get-url", "--push", "--all", "origin"],
            ),
            expected_call(
                &resolved,
                ConnectedGitFamily::CombinedOutput,
                &["rev-parse", "--abbrev-ref", "HEAD"],
            ),
            expected_call(
                &resolved,
                ConnectedGitFamily::CombinedOutput,
                &[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored=matching",
                ],
            ),
            expected_call(
                &resolved,
                ConnectedGitFamily::StdoutOutput,
                &["rev-parse", "HEAD"],
            ),
        ]
    );
}

#[test]
fn blank_root_and_each_identity_or_readiness_gate_stop_before_later_children() {
    let project = tempfile::tempdir().expect("create project root");
    for root in [PathBuf::new(), PathBuf::from("\u{205f}\u{3000}")] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::new(),
        };
        assert!(
            inspect_initial_connected_with_runner(project.path(), &root, BRANCH, &mut runner)
                .is_err()
        );
        assert!(runner.calls.is_empty());
    }

    let cases = [
        (
            vec![Ok(URL.as_bytes().to_vec()), Ok(b"different".to_vec())],
            2,
        ),
        (
            vec![
                Ok(URL.as_bytes().to_vec()),
                Ok(URL.as_bytes().to_vec()),
                Ok(b"other-branch".to_vec()),
            ],
            3,
        ),
        (
            vec![
                Ok(URL.as_bytes().to_vec()),
                Ok(URL.as_bytes().to_vec()),
                Ok(BRANCH.as_bytes().to_vec()),
                Ok(b"?? untracked-file".to_vec()),
            ],
            4,
        ),
        (
            vec![
                Ok(URL.as_bytes().to_vec()),
                Ok(URL.as_bytes().to_vec()),
                Ok(BRANCH.as_bytes().to_vec()),
                Ok(Vec::new()),
                Ok(b"not-a-sha".to_vec()),
            ],
            5,
        ),
    ];
    for (outputs, expected_calls) in cases {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: outputs.into(),
        };
        assert!(
            inspect_initial_connected_with_runner(
                project.path(),
                Path::new("connected"),
                BRANCH,
                &mut runner,
            )
            .is_err()
        );
        assert_eq!(runner.calls.len(), expected_calls);
    }
}

#[test]
fn process_failures_preserve_only_safe_category_exit_and_action() {
    let project = tempfile::tempdir().expect("create project root");
    for (failure, expected, expected_category) in [
        (
            ConnectedProcessError::Start,
            "connected-git-start-failed",
            "start",
        ),
        (
            ConnectedProcessError::Exit(Some(29)),
            "Git exited with status 29",
            "nonzero",
        ),
        (
            ConnectedProcessError::Exit(None),
            "without a positive exit status",
            "nonzero",
        ),
        (
            ConnectedProcessError::Wait,
            "connected-git-wait-failed",
            "io",
        ),
        (
            ConnectedProcessError::Capture,
            "connected-git-capture-failed",
            "io",
        ),
        (
            ConnectedProcessError::TimedOut,
            "connected-git-timeout",
            "timeout",
        ),
        (
            ConnectedProcessError::WaitDelay,
            "connected-git-wait-delay",
            "io",
        ),
        (
            ConnectedProcessError::Cancelled,
            "connected-git-cancelled",
            "cancelled",
        ),
        (
            ConnectedProcessError::CancelledBeforeSpawn,
            "connected-git-cancelled",
            "cancelled",
        ),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([Err(failure)]),
        };
        let error = inspect_initial_connected_with_runner(
            project.path(),
            Path::new("connected"),
            BRANCH,
            &mut runner,
        )
        .expect_err("process failure must stop inspection");
        let rendered = error.to_string();
        assert!(rendered.contains(expected), "{rendered}");
        assert!(rendered.contains("verify local Git and retry"));
        assert!(!rendered.contains("synthetic-credential-value"));
        assert_eq!(error.exit_code(), failure.exit_code());
        assert_eq!(error.process_category(), Some(expected_category));
        assert_eq!(runner.calls.len(), 1);
    }
}

#[test]
fn origin_and_status_parsers_reject_embedded_control_and_non_shopify_rows() {
    let project = tempfile::tempdir().expect("create project root");
    for bad_origin in [
        b"ssh://example.invalid/a\rvalue".as_slice(),
        b"ssh://example.invalid/a\nvalue".as_slice(),
        b"ssh://example.invalid/a\0value".as_slice(),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([Ok(bad_origin.to_vec())]),
        };
        assert!(
            inspect_initial_connected_with_runner(
                project.path(),
                Path::new("connected"),
                BRANCH,
                &mut runner,
            )
            .is_err()
        );
        assert_eq!(runner.calls.len(), 1);
    }
}

#[test]
fn execution_validation_runs_readiness_then_frozen_identity_without_reading_head() {
    let project = tempfile::tempdir().expect("create project root");
    let connected = project.path().join("connected");
    std::fs::create_dir(&connected).expect("create connected root");
    let frozen = ConnectedRemoteIdentity {
        fetch_url: URL.to_owned(),
        push_urls: vec![URL.to_owned()],
    };
    let mut runner = FakeRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            Ok(format!("\u{205f}{BRANCH}\u{3000}").into_bytes()),
            Ok(b"!! .shopify/cache\n".to_vec()),
            Ok(URL.as_bytes().to_vec()),
            Ok(format!("\n{URL}\n").into_bytes()),
        ]),
    };

    validate_connected_execution_with_runner(
        project.path(),
        &connected,
        BRANCH,
        &frozen,
        &mut runner,
    )
    .expect("validate connected execution");
    assert_eq!(
        runner.calls,
        [
            expected_call(
                &connected,
                ConnectedGitFamily::CombinedOutput,
                &["rev-parse", "--abbrev-ref", "HEAD"],
            ),
            expected_call(
                &connected,
                ConnectedGitFamily::CombinedOutput,
                &[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored=matching",
                ],
            ),
            expected_call(
                &connected,
                ConnectedGitFamily::CombinedOutput,
                &["remote", "get-url", "origin"],
            ),
            expected_call(
                &connected,
                ConnectedGitFamily::CombinedOutput,
                &["remote", "get-url", "--push", "--all", "origin"],
            ),
        ]
    );
}

#[test]
fn execution_validation_filesystem_and_frozen_identity_gates_short_circuit_exactly() {
    let project = tempfile::tempdir().expect("create project root");
    let connected = project.path().join("connected");
    std::fs::create_dir(&connected).expect("create connected root");
    let frozen = ConnectedRemoteIdentity {
        fetch_url: URL.to_owned(),
        push_urls: vec![URL.to_owned()],
    };

    for root in [project.path().join("missing"), project.path().join("file")] {
        if root.ends_with("file") {
            std::fs::write(&root, b"not a directory").expect("write non-directory root");
        }
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::new(),
        };
        assert!(
            validate_connected_execution_with_runner(
                project.path(),
                &root,
                BRANCH,
                &frozen,
                &mut runner,
            )
            .is_err()
        );
        assert!(runner.calls.is_empty());
    }

    let mut no_branch = FakeRunner {
        calls: Vec::new(),
        outputs: VecDeque::new(),
    };
    assert!(
        validate_connected_execution_with_runner(
            project.path(),
            &connected,
            "",
            &frozen,
            &mut no_branch,
        )
        .is_err()
    );
    assert!(no_branch.calls.is_empty());

    let blank_frozen = ConnectedRemoteIdentity {
        fetch_url: "\u{205f}\u{3000}".to_owned(),
        push_urls: Vec::new(),
    };
    let mut runner = FakeRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([Ok(BRANCH.as_bytes().to_vec()), Ok(Vec::new())]),
    };
    assert!(
        validate_connected_execution_with_runner(
            project.path(),
            &connected,
            BRANCH,
            &blank_frozen,
            &mut runner,
        )
        .is_err()
    );
    assert_eq!(runner.calls.len(), 2);
}

#[test]
fn remote_identity_debug_projection_never_formats_the_secret_bearing_urls() {
    let identity = ConnectedRemoteIdentity {
        fetch_url: URL.to_owned(),
        push_urls: vec![URL.to_owned()],
    };
    let rendered = format!("{identity:?}");
    assert!(!rendered.contains(URL));
    assert!(rendered.contains("<redacted>"));
    assert!(rendered.contains("<redacted:1>"));
}

#[cfg(unix)]
#[test]
fn execution_validation_accepts_a_symlink_whose_followed_target_is_a_directory() {
    use std::os::unix::fs::symlink;

    let project = tempfile::tempdir().expect("create project root");
    let target = project.path().join("connected-target");
    let link = project.path().join("connected-link");
    std::fs::create_dir(&target).expect("create connected target");
    symlink(&target, &link).expect("create connected root symlink");
    let frozen = ConnectedRemoteIdentity {
        fetch_url: URL.to_owned(),
        push_urls: vec![URL.to_owned()],
    };
    let mut runner = FakeRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            Ok(BRANCH.as_bytes().to_vec()),
            Ok(Vec::new()),
            Ok(URL.as_bytes().to_vec()),
            Ok(URL.as_bytes().to_vec()),
        ]),
    };

    validate_connected_execution_with_runner(project.path(), &link, BRANCH, &frozen, &mut runner)
        .expect("plain metadata follows a directory symlink");
    assert_eq!(runner.calls.len(), 4);
    assert!(runner.calls.iter().all(|call| call.root == link));
}
