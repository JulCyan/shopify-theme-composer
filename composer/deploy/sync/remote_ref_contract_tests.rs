use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{
    NETWORK_GIT_WAIT_DELAY, SyncGitCall, SyncGitEnvironment, SyncGitFamily, SyncGitOutput,
    SyncGitRunner, SyncProcessError, remote_ref_sha_with_timeout_nanos,
};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BRANCH: &str = "deploy/main/store/default";

#[derive(Default)]
struct Runner {
    calls: Vec<SyncGitCall>,
    outputs: VecDeque<SyncGitOutput>,
}

impl SyncGitRunner for Runner {
    fn run(&mut self, call: SyncGitCall) -> SyncGitOutput {
        self.calls.push(call);
        self.outputs.pop_front().expect("one remote-ref output")
    }
}

fn runner(output: impl Into<Vec<u8>>) -> Runner {
    Runner {
        calls: Vec::new(),
        outputs: VecDeque::from([SyncGitOutput::success(output)]),
    }
}

#[test]
fn nonpositive_timeout_is_rejected_before_any_child() {
    for timeout in [-1, 0] {
        let mut git = Runner::default();
        let error = remote_ref_sha_with_timeout_nanos(
            &mut git,
            Path::new("/synthetic/source"),
            BRANCH,
            timeout,
        )
        .expect_err("nonpositive timeout");
        assert_eq!(error.phase(), "final-remote-cas");
        assert!(error.to_string().contains("timeout must be positive"));
        assert!(git.calls.is_empty());
    }
}

#[test]
fn positive_timeout_uses_exact_stdout_only_noninteractive_call() {
    let exact_ref = format!("refs/heads/{BRANCH}");
    let mut git = runner(format!("{SHA}\t{exact_ref}\n"));

    let resolved = remote_ref_sha_with_timeout_nanos(
        &mut git,
        Path::new("/synthetic/source"),
        BRANCH,
        15_000_000_000,
    )
    .expect("remote ref");

    assert_eq!(resolved, SHA);
    assert_eq!(git.calls.len(), 1);
    let call = &git.calls[0];
    assert_eq!(call.root, PathBuf::from("/synthetic/source"));
    assert_eq!(
        call.arguments
            .iter()
            .map(|value| value.to_string_lossy())
            .collect::<Vec<_>>(),
        ["ls-remote", "--refs", "origin", exact_ref.as_str()]
    );
    assert_eq!(call.family, SyncGitFamily::StdoutOutput);
    assert_eq!(call.environment, SyncGitEnvironment::NonInteractive);
    assert_eq!(call.timeout, Some(Duration::from_secs(15)));
    assert_eq!(call.wait_delay, Some(NETWORK_GIT_WAIT_DELAY));
}

#[test]
fn parser_uses_unicode15_trim_literal_lf_and_unicode15_fields() {
    let exact_ref = format!("refs/heads/{BRANCH}");
    for binding in [
        format!("{SHA} {exact_ref}"),
        format!("{SHA}    {exact_ref}"),
        format!("{SHA}\t{exact_ref}"),
        format!("{SHA}\r{exact_ref}"),
        format!("\u{3000}{SHA}\u{205f}{exact_ref}\u{3000}"),
        format!("{SHA}\t{exact_ref}\r\n"),
    ] {
        let mut git = runner(binding);
        assert_eq!(
            remote_ref_sha_with_timeout_nanos(&mut git, Path::new("/synthetic/source"), BRANCH, 1,)
                .expect("valid binding"),
            SHA
        );
    }
}

#[test]
fn parser_rejects_empty_multiline_wrong_ref_noncanonical_and_extra_field_without_echoing_raw() {
    let exact_ref = format!("refs/heads/{BRANCH}");
    let taint = "synthetic-credential-value";
    for output in [
        String::new(),
        format!("{SHA}\t{exact_ref}\n{SHA}\t{exact_ref}"),
        format!("{SHA}\trefs/heads/other"),
        format!("{}\t{exact_ref}", SHA.to_ascii_uppercase()),
        format!("short\t{exact_ref}"),
        format!("{SHA}\t{exact_ref}\t{taint}"),
    ] {
        let mut git = runner(output);
        let error =
            remote_ref_sha_with_timeout_nanos(&mut git, Path::new("/synthetic/source"), BRANCH, 1)
                .expect_err("invalid binding");
        assert!(!error.to_string().contains(taint));
    }
}

#[test]
fn process_failures_keep_nonzero_cancellation_timeout_and_wait_delay_categories_distinct() {
    for (process_error, expected) in [
        (SyncProcessError::Exit(Some(23)), "status 23"),
        (SyncProcessError::Cancelled, "cancelled"),
        (SyncProcessError::CancelledBeforeSpawn, "cancelled"),
        (SyncProcessError::TimedOut, "timeout"),
        (SyncProcessError::WaitDelay, "wait-delay"),
    ] {
        let mut git = Runner {
            calls: Vec::new(),
            outputs: VecDeque::from([SyncGitOutput::failed(
                process_error,
                b"synthetic-credential-value".as_slice(),
            )]),
        };

        let error = remote_ref_sha_with_timeout_nanos(
            &mut git,
            Path::new("/synthetic/source"),
            BRANCH,
            15_000_000_000,
        )
        .expect_err("remote ref process failure");

        assert!(
            error.to_string().contains(expected),
            "{process_error:?}: {error}"
        );
        assert!(!error.to_string().contains("synthetic-credential-value"));
        assert_eq!(git.calls.len(), 1);
    }
}
