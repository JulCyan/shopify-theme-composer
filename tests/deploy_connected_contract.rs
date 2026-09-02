use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitFamily, ConnectedGitRunner, ConnectedProcessContext,
    ConnectedProcessError, ConnectedRemoteIdentity, inspect_initial_connected_with_runner,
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
        context: ConnectedProcessContext::background(),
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
    assert_eq!(inspection.identity.fetch_url, URL.as_bytes());
    assert_eq!(inspection.identity.push_urls, [URL.as_bytes()]);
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
fn remote_identity_comparison_does_not_collapse_distinct_invalid_utf8_bytes() {
    let project = tempfile::tempdir().expect("create project root");
    let mut fetch = b"ssh://synthetic@example.invalid/fetch-".to_vec();
    fetch.push(0x80);
    let mut push = b"ssh://synthetic@example.invalid/fetch-".to_vec();
    push.push(0x81);
    let mut runner = FakeRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            Ok(fetch),
            Ok(push),
            Ok(BRANCH.as_bytes().to_vec()),
            Ok(Vec::new()),
            Ok(HEAD.as_bytes().to_vec()),
        ]),
    };

    let error = inspect_initial_connected_with_runner(
        project.path(),
        Path::new("connected"),
        BRANCH,
        &mut runner,
    )
    .expect_err("different raw identity bytes must not compare equal after decoding");
    assert!(error.to_string().contains("connected-origin-mismatch"));
    assert_eq!(runner.calls.len(), 2);
}

#[test]
fn remote_identity_preserves_matching_invalid_utf8_bytes_after_unicode_trim() {
    let project = tempfile::tempdir().expect("create project root");
    let mut identity = b"ssh://synthetic@example.invalid/raw-".to_vec();
    identity.push(0x80);
    let mut fetch = "\u{205f}".as_bytes().to_vec();
    fetch.extend_from_slice(&identity);
    fetch.extend_from_slice("\u{3000}".as_bytes());
    let mut push = b"\r\n".to_vec();
    push.extend_from_slice(&identity);
    push.extend_from_slice(b"\r\n");
    let mut runner = FakeRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            Ok(fetch),
            Ok(push),
            Ok(BRANCH.as_bytes().to_vec()),
            Ok(Vec::new()),
            Ok(HEAD.as_bytes().to_vec()),
        ]),
    };

    let inspection = inspect_initial_connected_with_runner(
        project.path(),
        Path::new("connected"),
        BRANCH,
        &mut runner,
    )
    .expect("matching raw identity bytes remain private and comparable");
    assert_eq!(inspection.identity.fetch_url, identity);
    assert_eq!(
        inspection.identity.push_urls,
        [inspection.identity.fetch_url]
    );
    assert_eq!(runner.calls.len(), 5);
}

#[test]
fn initial_identity_branch_status_and_head_parsers_keep_exact_first_error_counts() {
    let project = tempfile::tempdir().expect("create project root");

    for fetch in [
        b"".as_slice(),
        "\u{205f}\u{3000}".as_bytes(),
        b"ssh://synthetic@example.invalid/a\rvalue".as_slice(),
        b"ssh://synthetic@example.invalid/a\nvalue".as_slice(),
        b"ssh://synthetic@example.invalid/a\0value".as_slice(),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([Ok(fetch.to_vec())]),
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

    for push in [
        b"".as_slice(),
        "\u{205f}\u{3000}".as_bytes(),
        format!("{URL}\n{URL}").as_bytes(),
        b"ssh://synthetic@example.invalid/a\rvalue".as_slice(),
        b"ssh://synthetic@example.invalid/a\0value".as_slice(),
        b"ssh://synthetic@example.invalid/different".as_slice(),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([Ok(URL.as_bytes().to_vec()), Ok(push.to_vec())]),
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
        assert_eq!(runner.calls.len(), 2);
    }

    for branch in [
        Vec::new(),
        "\u{205f}\u{3000}".as_bytes().to_vec(),
        format!("{BRANCH}\n{BRANCH}").into_bytes(),
        format!("{BRANCH}\rvalue").into_bytes(),
        format!("{BRANCH}\0value").into_bytes(),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([
                Ok(URL.as_bytes().to_vec()),
                Ok(URL.as_bytes().to_vec()),
                Ok(branch),
            ]),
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
        assert_eq!(runner.calls.len(), 3);
    }

    for status in [
        b"?? untracked".as_slice(),
        b" M layout/theme.liquid".as_slice(),
        b"!! .shopify".as_slice(),
        b"!! other/cache".as_slice(),
        b"!! .shopify/cache\n M layout/theme.liquid".as_slice(),
        b"\x80".as_slice(),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([
                Ok(URL.as_bytes().to_vec()),
                Ok(URL.as_bytes().to_vec()),
                Ok(BRANCH.as_bytes().to_vec()),
                Ok(status.to_vec()),
            ]),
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
        assert_eq!(runner.calls.len(), 4);
    }

    for head in [
        Vec::new(),
        b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_vec(),
        b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec(),
        b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec(),
        format!("{HEAD}\n{HEAD}").into_bytes(),
        b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\x80".to_vec(),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([
                Ok(URL.as_bytes().to_vec()),
                Ok(URL.as_bytes().to_vec()),
                Ok(BRANCH.as_bytes().to_vec()),
                Ok(Vec::new()),
                Ok(head),
            ]),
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
        assert_eq!(runner.calls.len(), 5);
    }
}

#[test]
fn initial_unicode_whitespace_and_literal_lf_status_matrix_matches_source() {
    let project = tempfile::tempdir().expect("create project root");
    for status in [
        Vec::new(),
        b" \t\r\n".to_vec(),
        "\u{205f}\u{3000}".as_bytes().to_vec(),
        b"!! .shopify/cache\n!! .shopify/state\n".to_vec(),
        b"!! .shopify/cache\r\n!! .shopify/state\r\n".to_vec(),
        "\u{205f}!! .shopify/cache\u{3000}".as_bytes().to_vec(),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::from([
                Ok(format!("\u{205f}{URL}\u{3000}").into_bytes()),
                Ok(format!("\r\n\u{205f}{URL}\u{3000}\r\n").into_bytes()),
                Ok(format!("\u{205f}{BRANCH}\u{3000}").into_bytes()),
                Ok(status),
                Ok(format!("\u{205f}{HEAD}\u{3000}").into_bytes()),
            ]),
        };
        let inspection = inspect_initial_connected_with_runner(
            project.path(),
            Path::new("connected"),
            BRANCH,
            &mut runner,
        )
        .expect("accepted connected parser matrix");
        assert_eq!(inspection.identity.fetch_url, URL.as_bytes());
        assert_eq!(inspection.head, HEAD);
        assert_eq!(runner.calls.len(), 5);
    }
}

#[test]
fn execution_validation_runs_readiness_then_frozen_identity_without_reading_head() {
    let project = tempfile::tempdir().expect("create project root");
    let connected = project.path().join("connected");
    std::fs::create_dir(&connected).expect("create connected root");
    let frozen = ConnectedRemoteIdentity {
        fetch_url: URL.as_bytes().to_vec(),
        push_urls: vec![URL.as_bytes().to_vec()],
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
        fetch_url: URL.as_bytes().to_vec(),
        push_urls: vec![URL.as_bytes().to_vec()],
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
        fetch_url: "\u{205f}\u{3000}".as_bytes().to_vec(),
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
fn execution_validation_keeps_filesystem_readiness_and_plan_drift_precedence() {
    let project = tempfile::tempdir().expect("create project root");
    let connected = project.path().join("connected");
    let missing = project.path().join("missing");
    let file = project.path().join("file");
    std::fs::create_dir(&connected).expect("create connected root");
    std::fs::write(&file, b"not a directory").expect("write non-directory root");
    let frozen = ConnectedRemoteIdentity {
        fetch_url: URL.as_bytes().to_vec(),
        push_urls: vec![URL.as_bytes().to_vec()],
    };

    for (root, branch, expected) in [
        (Path::new("<connected-root>"), "", "connected-root-required"),
        (missing.as_path(), "", "connected-root-inaccessible"),
        (file.as_path(), "", "connected-root-not-directory"),
        (connected.as_path(), "", "deploy-branch-required"),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs: VecDeque::new(),
        };
        let error = validate_connected_execution_with_runner(
            project.path(),
            root,
            branch,
            &frozen,
            &mut runner,
        )
        .expect_err("validation gate must fail before connected Git");
        assert!(error.to_string().contains(expected));
        assert!(runner.calls.is_empty());
    }

    let cases = [
        (
            VecDeque::from([Ok(b"deploy/main/other".to_vec())]),
            1,
            "connected-branch-mismatch",
        ),
        (
            VecDeque::from([
                Ok(BRANCH.as_bytes().to_vec()),
                Ok(b"?? plan-to-execute-drift".to_vec()),
            ]),
            2,
            "connected-root-dirty",
        ),
        (
            VecDeque::from([
                Ok(BRANCH.as_bytes().to_vec()),
                Ok(Vec::new()),
                Ok(b"ssh://synthetic@example.invalid/moved.git".to_vec()),
                Ok(b"ssh://synthetic@example.invalid/moved.git".to_vec()),
            ]),
            4,
            "connected-origin-changed",
        ),
    ];
    for (outputs, expected_calls, expected) in cases {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            outputs,
        };
        let error = validate_connected_execution_with_runner(
            project.path(),
            &connected,
            BRANCH,
            &frozen,
            &mut runner,
        )
        .expect_err("plan-to-execute drift must stop at its first gate");
        assert!(error.to_string().contains(expected));
        assert!(!error.to_string().contains(URL));
        assert_eq!(runner.calls.len(), expected_calls);
    }
}

#[test]
fn execution_validation_allows_the_project_and_connected_roots_to_be_the_same_repository() {
    let root = tempfile::tempdir().expect("create same repository root");
    let frozen = ConnectedRemoteIdentity {
        fetch_url: URL.as_bytes().to_vec(),
        push_urls: vec![URL.as_bytes().to_vec()],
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

    validate_connected_execution_with_runner(
        root.path(),
        root.path(),
        BRANCH,
        &frozen,
        &mut runner,
    )
    .expect("source permits project and connected to be one repository");
    assert_eq!(runner.calls.len(), 4);
    assert!(runner.calls.iter().all(|call| call.root == root.path()));
}

#[test]
fn remote_identity_debug_projection_never_formats_the_secret_bearing_urls() {
    let identity = ConnectedRemoteIdentity {
        fetch_url: URL.as_bytes().to_vec(),
        push_urls: vec![URL.as_bytes().to_vec()],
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
        fetch_url: URL.as_bytes().to_vec(),
        push_urls: vec![URL.as_bytes().to_vec()],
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
