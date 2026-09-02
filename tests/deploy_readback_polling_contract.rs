use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use shopify_theme_composer::deploy::push::{
    PushGitCall, PushGitEnvironment, PushGitFamily, PushGitKind, PushGitOutput, PushGitRunner,
    PushProcessContext, PushProcessError,
};
use shopify_theme_composer::deploy::readback::{
    DEFAULT_READBACK_POLL_INTERVAL_NANOS, DEFAULT_READBACK_POLL_TIMEOUT_NANOS,
    FinalRemoteCasOptions, FinalRemoteCasStatus, PullOptions, ReadbackDeliveryOptions,
    ReadbackFilesystem, ReadbackMetadata, ReadbackPollTimer, ReadbackPollWake,
    ReadbackProcessCategory, ShopifyProcessError, SystemReadbackPollTimer, ThemePullCommand,
    ThemePullRunner, effective_readback_poll_interval, effective_readback_poll_timeout,
    final_remote_cas_with_runner, go_duration_string, poll_readback_with_timer,
    run_readback_delivery_with,
};
use shopify_theme_composer::deploy::target::{Target, TargetProcessContext};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[derive(Default)]
struct FakeTimer {
    log: Rc<RefCell<Vec<String>>>,
    started_with: Vec<i64>,
    intervals: Vec<i64>,
    wakes: VecDeque<ReadbackPollWake>,
}

impl ReadbackPollTimer for FakeTimer {
    fn start_window(&mut self, timeout_nanos: i64) {
        self.started_with.push(timeout_nanos);
    }

    fn wait_after_failure(
        &mut self,
        _context: &TargetProcessContext,
        interval_nanos: i64,
    ) -> ReadbackPollWake {
        self.log.borrow_mut().push("wait".to_owned());
        self.intervals.push(interval_nanos);
        self.wakes.pop_front().unwrap_or(ReadbackPollWake::Done)
    }
}

fn safe_attempt_error() -> shopify_theme_composer::deploy::readback::ReadbackError {
    shopify_theme_composer::deploy::readback::ReadbackError::from_safe_process(
        "shopify-cli-exit: synthetic safe pull category",
        ReadbackProcessCategory::Nonzero,
        Some(23),
    )
}

#[test]
fn adapter_effective_poll_values_accept_only_positive_injections() {
    assert_eq!(
        effective_readback_poll_interval(0),
        DEFAULT_READBACK_POLL_INTERVAL_NANOS
    );
    assert_eq!(
        effective_readback_poll_interval(-1),
        DEFAULT_READBACK_POLL_INTERVAL_NANOS
    );
    assert_eq!(effective_readback_poll_interval(17), 17);
    assert_eq!(
        effective_readback_poll_timeout(0),
        DEFAULT_READBACK_POLL_TIMEOUT_NANOS
    );
    assert_eq!(
        effective_readback_poll_timeout(-1),
        DEFAULT_READBACK_POLL_TIMEOUT_NANOS
    );
    assert_eq!(effective_readback_poll_timeout(29), 29);
}

#[test]
fn direct_poll_normalizes_interval_and_timeout_asymmetrically() {
    let context = TargetProcessContext::background();
    let mut negative = FakeTimer {
        wakes: VecDeque::from([ReadbackPollWake::Done]),
        ..FakeTimer::default()
    };
    let error = poll_readback_with_timer(&context, -7, 0, &mut negative, || {
        Err::<(), _>(safe_attempt_error())
    })
    .expect_err("poll stops after the first failed attempt");
    assert_eq!(error.attempts, 1);
    assert_eq!(negative.intervals, [0]);
    assert_eq!(negative.started_with, [DEFAULT_READBACK_POLL_TIMEOUT_NANOS]);

    let mut zero = FakeTimer {
        wakes: VecDeque::from([ReadbackPollWake::Done]),
        ..FakeTimer::default()
    };
    let _ = poll_readback_with_timer(&context, 0, -9, &mut zero, || {
        Err::<(), _>(safe_attempt_error())
    });
    assert_eq!(zero.intervals, [0]);
    assert_eq!(zero.started_with, [DEFAULT_READBACK_POLL_TIMEOUT_NANOS]);
}

#[test]
fn polling_attempts_before_wait_and_first_success_creates_no_retry_timer() {
    let context = TargetProcessContext::background();
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut first = FakeTimer {
        log: Rc::clone(&log),
        ..FakeTimer::default()
    };
    let success = poll_readback_with_timer(&context, 5, 10, &mut first, || {
        log.borrow_mut().push("attempt".to_owned());
        Ok::<_, shopify_theme_composer::deploy::readback::ReadbackError>("passed")
    })
    .expect("first attempt passes");
    assert_eq!(success.value, "passed");
    assert_eq!(success.attempts, 1);
    assert!(first.intervals.is_empty());
    assert_eq!(log.borrow().as_slice(), ["attempt"]);

    log.borrow_mut().clear();
    let mut eventual = FakeTimer {
        log: Rc::clone(&log),
        wakes: VecDeque::from([ReadbackPollWake::Interval, ReadbackPollWake::Interval]),
        ..FakeTimer::default()
    };
    let mut calls = 0;
    let success = poll_readback_with_timer(&context, 7, 99, &mut eventual, || {
        calls += 1;
        log.borrow_mut().push(format!("attempt-{calls}"));
        if calls == 3 {
            Ok("passed")
        } else {
            Err(safe_attempt_error())
        }
    })
    .expect("third attempt passes");
    assert_eq!(success.attempts, 3);
    assert_eq!(eventual.intervals, [7, 7]);
    assert_eq!(
        log.borrow().as_slice(),
        ["attempt-1", "wait", "attempt-2", "wait", "attempt-3"]
    );
}

#[test]
fn already_cancelled_poll_still_attempts_once_and_wraps_last_safe_error() {
    let context = TargetProcessContext::background();
    context.cancel();
    let mut timer = FakeTimer {
        wakes: VecDeque::from([ReadbackPollWake::Done]),
        ..FakeTimer::default()
    };
    let mut attempts = 0;
    let error = poll_readback_with_timer(&context, 5, 10, &mut timer, || {
        attempts += 1;
        Err::<(), _>(safe_attempt_error())
    })
    .expect_err("cancelled polling stops after the failed attempt");
    assert_eq!(attempts, 1);
    assert_eq!(error.attempts, 1);
    assert_eq!(error.exit_code(), Some(23));
    assert_eq!(error.process_category(), ReadbackProcessCategory::Nonzero);
    assert!(error.to_string().contains("after 1 attempts"));
    assert!(error.to_string().contains("synthetic safe pull category"));
}

#[test]
fn system_poll_timer_stops_after_cancel_or_overall_deadline_without_an_extra_attempt() {
    let cancelled = TargetProcessContext::background();
    cancelled.cancel();
    let mut cancelled_timer = SystemReadbackPollTimer::default();
    let mut cancelled_attempts = 0;
    let error = poll_readback_with_timer(
        &cancelled,
        1_000_000_000,
        1_000_000_000,
        &mut cancelled_timer,
        || {
            cancelled_attempts += 1;
            Err::<(), _>(safe_attempt_error())
        },
    )
    .expect_err("cancelled system timer stops");
    assert_eq!(cancelled_attempts, 1);
    assert_eq!(error.attempts, 1);

    let background = TargetProcessContext::background();
    let mut deadline_timer = SystemReadbackPollTimer::default();
    let mut deadline_attempts = 0;
    let error = poll_readback_with_timer(
        &background,
        1_000_000_000,
        1_000_000,
        &mut deadline_timer,
        || {
            deadline_attempts += 1;
            Err::<(), _>(safe_attempt_error())
        },
    )
    .expect_err("overall deadline stops before the long retry interval");
    assert_eq!(deadline_attempts, 1);
    assert_eq!(error.attempts, 1);
}

#[test]
fn go_duration_strings_match_frozen_go_lexemes() {
    let cases = [
        (0, "0s"),
        (1, "1ns"),
        (1_000, "1µs"),
        (1_500, "1.5µs"),
        (1_000_000, "1ms"),
        (1_500_000, "1.5ms"),
        (1_000_000_000, "1s"),
        (1_500_000_000, "1.5s"),
        (60_000_000_000, "1m0s"),
        (90_000_000_000, "1m30s"),
        (3_600_000_000_000, "1h0m0s"),
        (5_000_000_000, "5s"),
        (120_000_000_000, "2m0s"),
    ];
    for (nanos, expected) in cases {
        assert_eq!(go_duration_string(nanos), expected, "duration={nanos}");
    }
}

#[derive(Default)]
struct FakeGit {
    calls: Vec<PushGitCall>,
    outputs: VecDeque<PushGitOutput>,
}

impl PushGitRunner for FakeGit {
    fn run(&mut self, call: PushGitCall) -> PushGitOutput {
        self.calls.push(call);
        self.outputs.pop_front().expect("one fake Git output")
    }
}

fn final_options(root: &str, governed: &str) -> FinalRemoteCasOptions {
    FinalRemoteCasOptions {
        connected_root: PathBuf::from(root),
        deploy_branch: "deploy/main/store/default".to_owned(),
        governed_deploy_commit: governed.to_owned(),
        context: PushProcessContext::background(),
    }
}

#[test]
fn final_remote_cas_preserves_match_mismatch_unavailable_and_connected_root() {
    let exact_ref = "refs/heads/deploy/main/store/default";
    let mut matched = FakeGit {
        outputs: VecDeque::from([PushGitOutput::success(
            format!("{SHA_A}\t{exact_ref}\n").into_bytes(),
        )]),
        ..FakeGit::default()
    };
    let outcome =
        final_remote_cas_with_runner(&final_options("/connected-root", SHA_A), &mut matched);
    assert_eq!(outcome.status, FinalRemoteCasStatus::Passed);
    assert_eq!(outcome.final_remote_sha, SHA_A);
    assert!(outcome.error.is_none());
    assert_eq!(matched.calls.len(), 1);
    let call = &matched.calls[0];
    assert_eq!(call.root, PathBuf::from("/connected-root"));
    assert_eq!(call.kind, PushGitKind::ReadbackFinalRemoteCas);
    assert_eq!(call.family, PushGitFamily::StdoutOutput);
    assert_eq!(call.environment, PushGitEnvironment::NonInteractive);
    assert_eq!(call.timeout, Some(std::time::Duration::from_secs(15)));
    assert_eq!(call.wait_delay, Some(std::time::Duration::from_millis(250)));
    assert!(call.cwd.is_none());
    assert_eq!(
        call.arguments
            .iter()
            .map(|value| value.to_string_lossy())
            .collect::<Vec<_>>(),
        ["ls-remote", "--refs", "origin", exact_ref]
    );

    let mut mismatch = FakeGit {
        outputs: VecDeque::from([PushGitOutput::success(
            format!("{SHA_B}\t{exact_ref}\n").into_bytes(),
        )]),
        ..FakeGit::default()
    };
    let outcome = final_remote_cas_with_runner(&final_options("/connected", SHA_A), &mut mismatch);
    assert_eq!(outcome.status, FinalRemoteCasStatus::Failed);
    assert_eq!(outcome.final_remote_sha, SHA_B);
    assert!(outcome.error.is_some());

    let mut unavailable = FakeGit {
        outputs: VecDeque::from([PushGitOutput::failed(
            PushProcessError::Exit(Some(23)),
            b"tainted output".as_slice(),
        )]),
        ..FakeGit::default()
    };
    let outcome =
        final_remote_cas_with_runner(&final_options("/connected", SHA_A), &mut unavailable);
    assert_eq!(outcome.status, FinalRemoteCasStatus::Failed);
    assert_eq!(outcome.final_remote_sha, "");
    let error = outcome.error.expect("lookup failure");
    assert_eq!(error.exit_code(), Some(23));
    assert!(!error.to_string().contains("tainted output"));
}

struct FakePull {
    outputs: VecDeque<Result<Vec<u8>, ShopifyProcessError>>,
    calls: Vec<ThemePullCommand>,
}

impl ThemePullRunner for FakePull {
    fn run_theme_pull(
        &mut self,
        _context: &TargetProcessContext,
        command: &ThemePullCommand,
    ) -> Result<Vec<u8>, ShopifyProcessError> {
        self.calls.push(command.clone());
        self.outputs.pop_front().expect("one fake pull output")
    }
}

#[derive(Default)]
struct FakeFilesystem {
    sequence: usize,
    removed: usize,
    missing: bool,
    bytes: Vec<u8>,
}

impl ReadbackFilesystem for FakeFilesystem {
    fn create_temp_root(&mut self) -> io::Result<PathBuf> {
        self.sequence += 1;
        Ok(PathBuf::from(format!(
            "/tmp/synthetic-readback-{}",
            self.sequence
        )))
    }

    fn remove_temp_root(&mut self, _path: &Path) -> io::Result<()> {
        self.removed += 1;
        Ok(())
    }

    fn metadata(&mut self, _path: &Path) -> io::Result<ReadbackMetadata> {
        if self.missing {
            Err(io::Error::new(io::ErrorKind::NotFound, "synthetic missing"))
        } else {
            Ok(ReadbackMetadata::non_directory())
        }
    }

    fn read(&mut self, _path: &Path) -> io::Result<Vec<u8>> {
        Ok(self.bytes.clone())
    }
}

fn target() -> Target {
    Target {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        theme_id: "42".to_owned(),
        theme_name: "Target Theme".to_owned(),
        expected_name: String::new(),
        role: "unpublished".to_owned(),
        connected_branch: "deploy/main/store/default".to_owned(),
        binding_matched: false,
        preview_url: "https://example.myshopify.com?preview_theme_id=42".to_owned(),
        editor_url: "https://example.myshopify.com/admin/themes/42/editor".to_owned(),
    }
}

fn delivery_options(remote_write: bool, artifact_commit: &str) -> ReadbackDeliveryOptions {
    ReadbackDeliveryOptions {
        pull: PullOptions {
            store: "example.myshopify.com".to_owned(),
            theme_id: "42".to_owned(),
            paths: vec!["layout/theme.liquid".to_owned()],
            dist_root: None,
            expected_files: Some(BTreeMap::from([(
                "layout/theme.liquid".to_owned(),
                b"theme".to_vec(),
            )])),
            expected_missing_paths: Vec::new(),
        },
        target: target(),
        artifact_root_sha256: "c".repeat(64),
        readback_expected_source: if remote_write {
            "governed_deploy_commit".to_owned()
        } else {
            "deploy_artifact".to_owned()
        },
        readback_expected_deploy_commit: if remote_write {
            SHA_A.to_owned()
        } else {
            String::new()
        },
        remote_write,
        connected_root: PathBuf::from("/connected-authority"),
        deploy_branch: "deploy/main/store/default".to_owned(),
        governed_deploy_commit: SHA_A.to_owned(),
        artifact_commit: artifact_commit.to_owned(),
        configured_poll_interval_nanos: 5_000_000_000,
        configured_poll_timeout_nanos: 120_000_000_000,
    }
}

fn run_delivery(
    options: ReadbackDeliveryOptions,
    filesystem: &mut FakeFilesystem,
    git: &mut FakeGit,
) -> (
    shopify_theme_composer::deploy::readback::ReadbackDeliveryResult,
    Option<shopify_theme_composer::deploy::readback::ReadbackDeliveryError>,
) {
    let mut pull = FakePull {
        outputs: VecDeque::from([Ok(Vec::new())]),
        calls: Vec::new(),
    };
    let mut timer = FakeTimer::default();
    run_readback_delivery_with(
        options,
        &TargetProcessContext::background(),
        &PushProcessContext::background(),
        &mut pull,
        filesystem,
        &mut timer,
        git,
    )
}

#[test]
fn local_readback_evidence_keeps_required_empty_and_null_fields() {
    let mut filesystem = FakeFilesystem {
        bytes: b"theme".to_vec(),
        ..FakeFilesystem::default()
    };
    let mut git = FakeGit::default();
    let (result, error) = run_delivery(delivery_options(false, ""), &mut filesystem, &mut git);
    assert!(error.is_none());
    assert!(result.readback.is_some());
    assert_eq!(
        result.evidence,
        serde_json::json!({
            "artifact_root_sha256": "c".repeat(64),
            "expected_missing_paths": null,
            "final_remote_cas_status": "not_applicable",
            "final_remote_sha": "",
            "readback_attempts": 1,
            "readback_expected_deploy_commit": "",
            "readback_expected_source": "deploy_artifact",
            "readback_poll_interval": "5s",
            "readback_poll_timeout": "2m0s",
            "theme_id": "42",
            "theme_name": "Target Theme",
            "verified_paths": ["layout/theme.liquid"],
        })
    );
    assert!(result.evidence.get("artifact_commit").is_none());
    assert_eq!(
        serde_json::to_vec(&serde_json::json!({
            "expected_missing_paths": result.evidence["expected_missing_paths"].clone(),
        }))
        .expect("encode local missing-path shape"),
        br#"{"expected_missing_paths":null}"#
    );
    assert!(git.calls.is_empty());
}

#[test]
fn polling_failure_keeps_attempt_count_out_of_closed_step_evidence_but_preserves_exit_code() {
    let options = delivery_options(true, &"c".repeat(40));
    let mut pull = FakePull {
        outputs: VecDeque::from([Err(ShopifyProcessError::Exit(Some(23)))]),
        calls: Vec::new(),
    };
    let mut filesystem = FakeFilesystem::default();
    let mut timer = FakeTimer {
        wakes: VecDeque::from([ReadbackPollWake::Done]),
        ..FakeTimer::default()
    };
    let mut git = FakeGit::default();
    let (result, error) = run_readback_delivery_with(
        options,
        &TargetProcessContext::background(),
        &PushProcessContext::background(),
        &mut pull,
        &mut filesystem,
        &mut timer,
        &mut git,
    );
    let error = error.expect("polling failure");
    assert_eq!(error.phase(), "pull-polling");
    assert_eq!(error.exit_code(), Some(23));
    assert!(result.readback.is_none());
    assert_eq!(
        result.evidence,
        serde_json::json!({
            "exit_status": 23,
            "failure_phase": "pull-polling",
            "process_category": "nonzero",
        })
    );
    assert!(result.evidence.get("readback_attempts").is_none());
    assert!(git.calls.is_empty());
}

#[test]
fn remote_late_failures_preserve_passed_result_and_exact_cas_observation() {
    let exact_ref = "refs/heads/deploy/main/store/default";
    let cases = [
        (
            PushGitOutput::failed(PushProcessError::Start, Vec::new()),
            "",
            "failed",
            "final-remote-cas",
            "c".repeat(40),
        ),
        (
            PushGitOutput::success(format!("{SHA_B}\t{exact_ref}\n").into_bytes()),
            SHA_B,
            "failed",
            "final-remote-cas",
            "c".repeat(40),
        ),
        (
            PushGitOutput::success(format!("{SHA_A}\t{exact_ref}\n").into_bytes()),
            SHA_A,
            "passed",
            "artifact-reachability",
            String::new(),
        ),
    ];
    for (git_output, final_sha, cas, phase, artifact_commit) in cases {
        let mut filesystem = FakeFilesystem {
            bytes: b"theme".to_vec(),
            ..FakeFilesystem::default()
        };
        let mut git = FakeGit {
            outputs: VecDeque::from([git_output]),
            ..FakeGit::default()
        };
        let (result, error) = run_delivery(
            delivery_options(true, &artifact_commit),
            &mut filesystem,
            &mut git,
        );
        let error = error.expect("late readback failure");
        assert_eq!(error.phase(), phase);
        assert!(result.readback.is_some());
        assert_eq!(result.evidence["final_remote_sha"], final_sha);
        assert_eq!(result.evidence["final_remote_cas_status"], cas);
        assert_eq!(result.evidence["failure_phase"], phase);
        assert!(result.evidence.get("artifact_commit").is_none());
        assert_eq!(
            result.evidence["expected_missing_paths"],
            serde_json::json!([])
        );
        assert_eq!(
            serde_json::to_vec(&serde_json::json!({
                "expected_missing_paths": result.evidence["expected_missing_paths"].clone(),
            }))
            .expect("encode empty remote missing-path shape"),
            br#"{"expected_missing_paths":[]}"#
        );
        assert_eq!(git.calls[0].root, PathBuf::from("/connected-authority"));
    }
}

#[test]
fn remote_expected_missing_evidence_preserves_payload_order() {
    let exact_ref = "refs/heads/deploy/main/store/default";
    let mut options = delivery_options(true, &"c".repeat(40));
    options.pull.paths = vec!["templates/b.json".to_owned(), "templates/a.json".to_owned()];
    options.pull.expected_files = Some(BTreeMap::new());
    options.pull.expected_missing_paths = options.pull.paths.clone();
    let mut filesystem = FakeFilesystem {
        missing: true,
        ..FakeFilesystem::default()
    };
    let mut git = FakeGit {
        outputs: VecDeque::from([PushGitOutput::success(
            format!("{SHA_A}\t{exact_ref}\n").into_bytes(),
        )]),
        ..FakeGit::default()
    };
    let (result, error) = run_delivery(options, &mut filesystem, &mut git);
    assert!(error.is_none());
    assert_eq!(
        result.evidence["expected_missing_paths"],
        serde_json::json!(["templates/b.json", "templates/a.json"])
    );
    assert_eq!(
        serde_json::to_vec(&serde_json::json!({
            "expected_missing_paths": result.evidence["expected_missing_paths"].clone(),
        }))
        .expect("encode ordered remote missing-path shape"),
        br#"{"expected_missing_paths":["templates/b.json","templates/a.json"]}"#
    );
    assert_eq!(result.evidence["artifact_commit"], "c".repeat(40));
}
