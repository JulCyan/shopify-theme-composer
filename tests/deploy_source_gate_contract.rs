#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use shopify_theme_composer::deploy::connected::ConnectedProcessContext;
use shopify_theme_composer::deploy::source_gate::{
    HeadIdentityKind, RevalidationStatus, SourceBranchGateStatus,
    inspect_source_branch_gate_with_git, inspect_source_branch_gate_with_git_and_context,
    revalidation_status,
};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SYNTHETIC_TAINT: &str = "synthetic-secret-sentinel";

struct Response<'a> {
    stdout: &'a [u8],
    stderr: &'a [u8],
    status: i32,
}

struct FakeGit {
    directory: tempfile::TempDir,
    executable: PathBuf,
}

impl FakeGit {
    fn new(responses: &[Response<'_>]) -> Self {
        let directory = tempfile::tempdir().expect("create fake Git directory");
        let executable = directory.path().join("git");
        fs::write(
            &executable,
            r#"#!/bin/sh
set -u
fixture_dir=${0%/*}
call=$(command cat "$fixture_dir/call")
call=$((call + 1))
printf '%s\n' "$call" > "$fixture_dir/call"
if IFS= read -r ignored; then
  stdin_state=data
else
  stdin_state=eof
fi
if [ -n "${PATH-}" ]; then
  path_state=set
else
  path_state=empty
fi
{
  printf '%s\t%s\t%s' "$(pwd)" "$stdin_state" "$path_state"
  for argument in "$@"; do
    printf '\t%s' "$argument"
  done
  printf '\n'
} >> "$fixture_dir/log"
if [ -f "$fixture_dir/stdout-$call" ]; then
  command cat "$fixture_dir/stdout-$call"
fi
if [ -f "$fixture_dir/stderr-$call" ]; then
  command cat "$fixture_dir/stderr-$call" >&2
fi
status=$(command cat "$fixture_dir/status-$call")
exit "$status"
"#,
        )
        .expect("write fake Git");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Git executable");
        fs::write(directory.path().join("call"), b"0\n").expect("initialize call count");
        fs::write(directory.path().join("log"), b"").expect("initialize call log");
        for (index, response) in responses.iter().enumerate() {
            let call = index + 1;
            fs::write(
                directory.path().join(format!("stdout-{call}")),
                response.stdout,
            )
            .expect("write stdout fixture");
            fs::write(
                directory.path().join(format!("stderr-{call}")),
                response.stderr,
            )
            .expect("write stderr fixture");
            fs::write(
                directory.path().join(format!("status-{call}")),
                format!("{}\n", response.status),
            )
            .expect("write status fixture");
        }
        Self {
            directory,
            executable,
        }
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.root().join("log"))
            .expect("read fake call log")
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    }
}

fn response(stdout: &'static str) -> Response<'static> {
    Response {
        stdout: stdout.as_bytes(),
        stderr: b"",
        status: 0,
    }
}

fn dev_responses(
    branch: &'static str,
    head: &'static str,
    origin: &'static str,
    status: &'static str,
    counts: &'static str,
) -> Vec<Response<'static>> {
    vec![
        response(branch),
        Response {
            stdout: b"fetch-success-output\n",
            stderr: SYNTHETIC_TAINT.as_bytes(),
            status: 0,
        },
        response(head),
        response(origin),
        response(status),
        response(counts),
    ]
}

fn logged_argv(calls: &[Vec<String>]) -> Vec<Vec<String>> {
    calls.iter().map(|call| call[3..].to_vec()).collect()
}

#[test]
fn dev_gate_uses_exact_order_combined_capture_and_unicode15_parsers() {
    let fake = FakeGit::new(&dev_responses(
        "\u{205f}dev\u{3000}\n",
        "\u{205f}aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\u{3000}\n",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
        "\u{3000}\n",
        "+0\u{2003}-0\n",
    ));

    let inspection = inspect_source_branch_gate_with_git(fake.root(), "dev", &fake.executable);

    assert!(inspection.error.is_none(), "{:?}", inspection.error);
    assert_eq!(inspection.gate.status, SourceBranchGateStatus::Passed);
    assert_eq!(inspection.gate.current_branch.as_deref(), Some("dev"));
    assert!(inspection.gate.current_branch_matched);
    assert_eq!(inspection.gate.head.as_deref(), Some(SHA_A));
    assert_eq!(inspection.gate.origin_head.as_deref(), Some(SHA_A));
    assert_eq!(
        inspection.gate.head_identity_kind,
        HeadIdentityKind::CanonicalPair
    );
    assert!(inspection.gate.head_matches_origin);
    assert!(inspection.gate.worktree_clean);
    assert_eq!(
        (inspection.gate.ahead_count, inspection.gate.behind_count),
        (0, 0)
    );
    assert!(inspection.gate.main_origin_ref.is_none());
    assert!(inspection.gate.main_ancestor.is_none());

    let calls = fake.calls();
    assert!(calls.iter().all(|call| call[1] == "eof"));
    assert!(calls.iter().all(|call| call[2] == "set"));
    assert!(
        calls
            .iter()
            .all(|call| call[0] != fake.root().display().to_string())
    );
    let root = fake.root().display().to_string();
    assert_eq!(
        logged_argv(&calls),
        vec![
            vec!["-C", &root, "branch", "--show-current"],
            vec!["-C", &root, "fetch", "origin", "dev"],
            vec!["-C", &root, "rev-parse", "HEAD"],
            vec!["-C", &root, "rev-parse", "origin/dev"],
            vec![
                "-C",
                &root,
                "status",
                "--porcelain",
                "--untracked-files=all"
            ],
            vec![
                "-C",
                &root,
                "rev-list",
                "--left-right",
                "--count",
                "HEAD...origin/dev",
            ],
        ]
    );
    let persisted = serde_json::to_string(&inspection.gate).expect("gate JSON");
    assert!(!persisted.contains(SYNTHETIC_TAINT));
}

#[test]
fn executor_context_can_cancel_source_revalidation_before_any_child_spawn() {
    let fake = FakeGit::new(&dev_responses("dev\n", SHA_A, SHA_A, "", "0 0\n"));
    let context = ConnectedProcessContext::caller();
    context.cancel();

    let inspection = inspect_source_branch_gate_with_git_and_context(
        fake.root(),
        "dev",
        &fake.executable,
        &context,
    );

    assert!(fake.calls().is_empty());
    assert_eq!(inspection.gate.status, SourceBranchGateStatus::Error);
    assert!(inspection.error.is_some());
}

#[test]
fn wrong_branch_and_process_failures_stop_at_the_exact_child_without_tainted_bytes() {
    let wrong = FakeGit::new(&[response("synthetic-secret-sentinel/wrong\n")]);
    let wrong_result = inspect_source_branch_gate_with_git(wrong.root(), "dev", &wrong.executable);
    assert_eq!(wrong.calls().len(), 1);
    assert_eq!(
        wrong_result.gate.status,
        SourceBranchGateStatus::WrongBranch
    );
    assert!(!wrong_result.gate.current_branch_matched);
    assert!(wrong_result.gate.current_branch.is_none());
    assert_eq!(
        wrong_result.gate.head_identity_kind,
        HeadIdentityKind::Unavailable
    );
    let wrong_error = wrong_result.error.expect("wrong branch error").to_string();
    assert!(!wrong_error.contains(SYNTHETIC_TAINT));
    assert!(
        !serde_json::to_string(&wrong_result.gate)
            .unwrap()
            .contains(SYNTHETIC_TAINT)
    );

    for (failure_call, expected_calls) in [(1usize, 1usize), (2, 2), (3, 3), (6, 6)] {
        let mut responses = dev_responses("dev\n", SHA_A, SHA_A, "", "0 0\n");
        responses[failure_call - 1].status = 23;
        responses[failure_call - 1].stderr = SYNTHETIC_TAINT.as_bytes();
        let fake = FakeGit::new(&responses);
        let inspected = inspect_source_branch_gate_with_git(fake.root(), "dev", &fake.executable);
        assert_eq!(
            fake.calls().len(),
            expected_calls,
            "failure call {failure_call}"
        );
        assert_eq!(inspected.gate.status, SourceBranchGateStatus::Error);
        let error = inspected.error.expect("process error");
        assert_eq!(error.exit_status(), Some(23));
        assert!(!error.to_string().contains(SYNTHETIC_TAINT));
        assert!(
            !serde_json::to_string(&inspected.gate)
                .unwrap()
                .contains(SYNTHETIC_TAINT)
        );
    }
}

#[test]
fn equal_noncanonical_head_is_passed_in_memory_but_only_safe_kind_is_persisted() {
    let fake = FakeGit::new(&dev_responses(
        "dev\n",
        "synthetic-secret-sentinel\n",
        "synthetic-secret-sentinel\n",
        "",
        "0 0\n",
    ));

    let inspected = inspect_source_branch_gate_with_git(fake.root(), "dev", &fake.executable);

    assert!(inspected.error.is_none());
    assert_eq!(inspected.gate.status, SourceBranchGateStatus::Passed);
    assert!(inspected.gate.head_matches_origin);
    assert_eq!(
        inspected.gate.head_identity_kind,
        HeadIdentityKind::NoncanonicalPair
    );
    assert!(inspected.gate.head.is_none());
    assert!(inspected.gate.origin_head.is_none());
    let persisted = serde_json::to_string(&inspected.gate).unwrap();
    assert!(!persisted.contains(SYNTHETIC_TAINT));
    assert_eq!(
        persisted,
        concat!(
            "{\"expected_branch\":\"dev\",",
            "\"current_branch\":\"dev\",",
            "\"current_branch_matched\":true,",
            "\"origin_ref\":\"origin/dev\",",
            "\"head_identity_kind\":\"noncanonical-pair\",",
            "\"head_matches_origin\":true,",
            "\"worktree_clean\":true,",
            "\"ahead_count\":0,",
            "\"behind_count\":0,",
            "\"status\":\"passed\"}"
        )
    );
}

#[test]
fn successful_stderr_is_part_of_combined_output_and_never_becomes_evidence() {
    let mut responses = dev_responses("dev", SHA_A, SHA_A, "", "0 0");
    for response in &mut responses[2..=3] {
        response.stderr = SYNTHETIC_TAINT.as_bytes();
    }
    let fake = FakeGit::new(&responses);

    let inspected = inspect_source_branch_gate_with_git(fake.root(), "dev", &fake.executable);

    assert!(inspected.error.is_none());
    assert_eq!(
        inspected.gate.head_identity_kind,
        HeadIdentityKind::NoncanonicalPair
    );
    assert!(inspected.gate.head_matches_origin);
    assert!(inspected.gate.head.is_none());
    assert!(inspected.gate.origin_head.is_none());
    assert!(
        !format!(
            "{inspected:?}{}",
            serde_json::to_string(&inspected.gate).unwrap()
        )
        .contains(SYNTHETIC_TAINT)
    );
}

#[test]
fn missing_git_is_a_safe_start_failure_before_any_child_log() {
    let directory = tempfile::tempdir().expect("create missing Git fixture");
    let inspected = inspect_source_branch_gate_with_git(
        directory.path(),
        "dev",
        directory.path().join("missing-git"),
    );
    assert_eq!(inspected.gate.status, SourceBranchGateStatus::Error);
    let error = inspected.error.expect("start failure");
    assert_eq!(error.exit_status(), None);
    assert!(error.to_string().contains("process unavailable"));
}

#[test]
fn dirty_and_divergence_status_precedence_and_signed_target_int_grammar_are_exact() {
    let cases = [
        (
            "tracked-change\n",
            "0 0",
            SourceBranchGateStatus::Dirty,
            None,
        ),
        ("", "1 0", SourceBranchGateStatus::Diverged, None),
        ("", "-1 0", SourceBranchGateStatus::Diverged, None),
        ("", "+0 00", SourceBranchGateStatus::Passed, None),
        ("", "-0 -0", SourceBranchGateStatus::Passed, None),
        ("", "0", SourceBranchGateStatus::Error, Some("shape")),
        ("", "0 0 0", SourceBranchGateStatus::Error, Some("shape")),
        ("", "x 0", SourceBranchGateStatus::Error, Some("integer")),
        (
            "",
            "9223372036854775808 0",
            SourceBranchGateStatus::Error,
            Some("integer"),
        ),
    ];
    for (status, counts, expected_status, error_category) in cases {
        let fake = FakeGit::new(&dev_responses("dev", SHA_A, SHA_A, status, counts));
        let inspected = inspect_source_branch_gate_with_git(fake.root(), "dev", &fake.executable);
        assert_eq!(inspected.gate.status, expected_status, "counts={counts:?}");
        assert_eq!(fake.calls().len(), 6, "counts={counts:?}");
        match error_category {
            Some(category) => assert!(
                inspected
                    .error
                    .expect("parse failure")
                    .to_string()
                    .contains(category),
                "counts={counts:?}"
            ),
            None if expected_status == SourceBranchGateStatus::Passed => {
                assert!(inspected.error.is_none(), "counts={counts:?}")
            }
            None => assert!(inspected.error.is_some(), "counts={counts:?}"),
        }
    }
}

#[test]
fn scoped_gate_fetches_main_and_distinguishes_ancestry_and_main_identity() {
    let scoped = |main_head: &'static str, ancestry_status| {
        let mut responses = dev_responses("config/catalog\n", SHA_A, SHA_A, "", "0 0\n");
        responses.push(response(main_head));
        responses.push(Response {
            stdout: b"",
            stderr: SYNTHETIC_TAINT.as_bytes(),
            status: ancestry_status,
        });
        responses
    };

    let passed = FakeGit::new(&scoped(SHA_B, 0));
    let passed_result =
        inspect_source_branch_gate_with_git(passed.root(), "config/catalog", &passed.executable);
    assert!(passed_result.error.is_none());
    assert_eq!(passed_result.gate.status, SourceBranchGateStatus::Passed);
    assert_eq!(
        passed_result.gate.main_origin_ref.as_deref(),
        Some("origin/main")
    );
    assert_eq!(passed_result.gate.main_head.as_deref(), Some(SHA_B));
    assert_eq!(passed_result.gate.main_head_canonical, Some(true));
    assert_eq!(passed_result.gate.main_ancestor, Some(true));
    let root = passed.root().display().to_string();
    assert_eq!(
        logged_argv(&passed.calls())[1],
        vec!["-C", &root, "fetch", "origin", "config/catalog", "main"]
    );
    assert_eq!(
        logged_argv(&passed.calls())[7],
        vec![
            "-C",
            &root,
            "merge-base",
            "--is-ancestor",
            "origin/main",
            "HEAD"
        ]
    );

    let missing = FakeGit::new(&scoped(SHA_B, 1));
    let missing_result =
        inspect_source_branch_gate_with_git(missing.root(), "config/catalog", &missing.executable);
    assert_eq!(
        missing_result.gate.status,
        SourceBranchGateStatus::NeedsMainSync
    );
    assert_eq!(missing_result.gate.main_ancestor, Some(false));
    let error = missing_result.error.expect("main sync error").to_string();
    assert!(error.contains("NEEDS_MAIN_SYNC"));
    assert!(!error.contains(SYNTHETIC_TAINT));

    let noncanonical = FakeGit::new(&scoped(SYNTHETIC_TAINT, 0));
    let noncanonical_result = inspect_source_branch_gate_with_git(
        noncanonical.root(),
        "config/catalog",
        &noncanonical.executable,
    );
    assert!(noncanonical_result.error.is_none());
    assert_eq!(noncanonical_result.gate.main_head_canonical, Some(false));
    assert!(noncanonical_result.gate.main_head.is_none());
    assert!(
        !serde_json::to_string(&noncanonical_result.gate)
            .unwrap()
            .contains(SYNTHETIC_TAINT)
    );
}

#[test]
fn frozen_fresh_revalidation_uses_unpersisted_raw_identity_without_leaking_it() {
    let inspect = |head: &'static str| {
        let fake = FakeGit::new(&dev_responses("dev", head, head, "", "0 0"));
        inspect_source_branch_gate_with_git(fake.root(), "dev", &fake.executable)
    };
    let frozen = inspect("synthetic-secret-sentinel-one");
    let same = inspect("synthetic-secret-sentinel-one");
    let moved = inspect("synthetic-secret-sentinel-two");
    assert_eq!(
        revalidation_status(&frozen, &same),
        RevalidationStatus::Matched
    );
    assert_eq!(
        revalidation_status(&frozen, &moved),
        RevalidationStatus::Drifted
    );

    let failed_fake = FakeGit::new(&[Response {
        stdout: b"",
        stderr: SYNTHETIC_TAINT.as_bytes(),
        status: 23,
    }]);
    let failed =
        inspect_source_branch_gate_with_git(failed_fake.root(), "dev", &failed_fake.executable);
    assert_eq!(
        revalidation_status(&frozen, &failed),
        RevalidationStatus::Unavailable
    );
    for result in [&frozen, &same, &moved, &failed] {
        let exposed = format!("{result:?}{}", serde_json::to_string(&result.gate).unwrap());
        assert!(!exposed.contains(SYNTHETIC_TAINT));
    }
}
