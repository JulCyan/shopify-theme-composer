use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitRunner, ConnectedProcessError, ConnectedRemoteIdentity,
};
use shopify_theme_composer::deploy::push::{
    NETWORK_GIT_TIMEOUT, NETWORK_GIT_WAIT_DELAY, PushGitCall, PushGitEnvironment, PushGitFamily,
    PushGitKind, PushGitOutput, PushGitRunner, PushOptions, PushProcessContext, PushProcessError,
    SystemPushGitRunner, push_governed_deploy_with_runner,
};
use shopify_theme_composer::deploy::sync::REMOTE_REF_TIMEOUT;

const D0: &str = "1111111111111111111111111111111111111111";
const M0: &str = "2222222222222222222222222222222222222222";
const DEPLOY: &str = "3333333333333333333333333333333333333333";
const BRANCH: &str = "deploy/config/alpha-store/catalog";
const ORIGIN: &str = "https://example.invalid/synthetic-connected.git";

#[derive(Clone, Debug, Eq, PartialEq)]
enum Event {
    Push(PushGitCall),
    Connected(ConnectedGitCall),
    Governance,
}

struct FakeRunner {
    events: Rc<RefCell<Vec<Event>>>,
    push_outputs: VecDeque<PushGitOutput>,
    connected_outputs: VecDeque<Result<Vec<u8>, ConnectedProcessError>>,
}

impl PushGitRunner for FakeRunner {
    fn run(&mut self, call: PushGitCall) -> PushGitOutput {
        let kind = call.kind;
        self.events.borrow_mut().push(Event::Push(call));
        if kind == PushGitKind::OriginIdentity {
            return match self
                .connected_outputs
                .pop_front()
                .expect("one fake origin-identity output")
            {
                Ok(output) => PushGitOutput::success(output),
                Err(ConnectedProcessError::Start) => {
                    PushGitOutput::failed(PushProcessError::Start, Vec::new())
                }
                Err(ConnectedProcessError::Exit(code)) => {
                    PushGitOutput::failed(PushProcessError::Exit(code), Vec::new())
                }
                Err(ConnectedProcessError::Wait) => {
                    PushGitOutput::failed(PushProcessError::Wait, Vec::new())
                }
                Err(ConnectedProcessError::Capture) => {
                    PushGitOutput::failed(PushProcessError::Capture, Vec::new())
                }
                Err(ConnectedProcessError::TimedOut) => {
                    PushGitOutput::failed(PushProcessError::TimedOut, Vec::new())
                }
                Err(ConnectedProcessError::WaitDelay) => {
                    PushGitOutput::failed(PushProcessError::WaitDelay, Vec::new())
                }
                Err(ConnectedProcessError::Cancelled) => {
                    PushGitOutput::failed(PushProcessError::Cancelled, Vec::new())
                }
                Err(ConnectedProcessError::CancelledBeforeSpawn) => {
                    PushGitOutput::failed(PushProcessError::CancelledBeforeSpawn, Vec::new())
                }
            };
        }
        self.push_outputs
            .pop_front()
            .expect("one fake push-family output")
    }
}

impl ConnectedGitRunner for FakeRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        self.events.borrow_mut().push(Event::Connected(call));
        self.connected_outputs
            .pop_front()
            .expect("one fake connected-family output")
    }
}

struct CancelDuringPushRunner {
    inner: FakeRunner,
    context: PushProcessContext,
}

impl PushGitRunner for CancelDuringPushRunner {
    fn run(&mut self, call: PushGitCall) -> PushGitOutput {
        if call.kind == PushGitKind::Push {
            self.context.cancel();
        }
        PushGitRunner::run(&mut self.inner, call)
    }
}

impl ConnectedGitRunner for CancelDuringPushRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        ConnectedGitRunner::run(&mut self.inner, call)
    }
}

fn options(remote: &str, deploy_ref: &str) -> PushOptions {
    let project_root = PathBuf::from("/synthetic/project-root");
    let connected_root = PathBuf::from("/synthetic/connected-root");
    PushOptions {
        project_root,
        connected_root: connected_root.clone(),
        deploy_branch: BRANCH.to_owned(),
        remote_deploy_ref: remote.to_owned(),
        deploy_ref: deploy_ref.to_owned(),
        deploy_commit: DEPLOY.to_owned(),
        frozen_identity: ConnectedRemoteIdentity {
            fetch_url: ORIGIN.as_bytes().to_vec(),
            push_urls: vec![ORIGIN.as_bytes().to_vec()],
        },
        command: exact_command(&connected_root, DEPLOY),
        context: PushProcessContext::background(),
    }
}

fn exact_command(root: &Path, deploy: &str) -> Vec<OsString> {
    [
        OsString::from("git"),
        OsString::from("-C"),
        root.as_os_str().to_owned(),
        OsString::from("push"),
        OsString::from("origin"),
        OsString::from(format!("{deploy}:refs/heads/{BRANCH}")),
    ]
    .into_iter()
    .collect()
}

fn remote_output(commit: &str) -> PushGitOutput {
    PushGitOutput::success(format!("{commit}\trefs/heads/{BRANCH}\n"))
}

fn runner(remote_before: &str, delta: impl Into<Vec<u8>>) -> FakeRunner {
    FakeRunner {
        events: Rc::new(RefCell::new(Vec::new())),
        push_outputs: VecDeque::from([
            remote_output(remote_before),
            PushGitOutput::success(b"ancestor-success-stderr-is-memory-only".to_vec()),
            PushGitOutput::success(delta),
            PushGitOutput::success(b"push-output-is-memory-only".to_vec()),
            remote_output(DEPLOY),
        ]),
        connected_outputs: VecDeque::from([
            Ok(ORIGIN.as_bytes().to_vec()),
            Ok(ORIGIN.as_bytes().to_vec()),
        ]),
    }
}

fn governance<Runner>(
    events: Rc<RefCell<Vec<Event>>>,
) -> impl FnMut(&mut Runner) -> Result<(), ()> {
    move |_| {
        events.borrow_mut().push(Event::Governance);
        Ok(())
    }
}

#[test]
fn exact_success_prefix_uses_connected_root_and_non_force_governed_refspec() {
    let options = options(D0, M0);
    let mut runner = runner(D0, b"layout/theme.liquid\0");
    let events = Rc::clone(&runner.events);

    let (result, error) =
        push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

    assert!(error.is_none());
    assert_eq!(
        result.summary,
        "Deploy branch push and post-push remote-ref verification passed"
    );
    assert_eq!(
        result.pushed_ref.as_deref(),
        Some("origin/deploy/config/alpha-store/catalog")
    );
    assert_eq!(
        result.evidence,
        serde_json::json!({
            "deploy_commit": DEPLOY,
            "deploy_content_changed": true,
            "deploy_delta_path_count": 1,
            "deploy_delta_paths": ["layout/theme.liquid"],
            "deploy_delta_paths_withheld": false,
            "post_push_verification_status": "passed",
            "push_command_attempted": true,
            "push_command_status": "succeeded",
            "push_command_succeeded": true,
            "push_result": "updated",
            "remote_sha": DEPLOY,
        })
    );

    let events = events.borrow();
    assert_eq!(events.len(), 8);
    assert!(events.iter().all(|event| {
        match event {
            Event::Push(call) => call
                .arguments
                .iter()
                .all(|argument| argument.as_encoded_bytes() != ORIGIN.as_bytes()),
            Event::Connected(call) => call
                .arguments
                .iter()
                .all(|argument| argument.as_encoded_bytes() != ORIGIN.as_bytes()),
            Event::Governance => true,
        }
    }));
    assert_push_call(
        &events[0],
        PushGitKind::RemoteRef,
        &[
            "ls-remote",
            "--refs",
            "origin",
            &format!("refs/heads/{BRANCH}"),
        ],
        PushGitFamily::StdoutOutput,
        PushGitEnvironment::NonInteractive,
        Some(REMOTE_REF_TIMEOUT),
        Some(NETWORK_GIT_WAIT_DELAY),
        None,
    );
    assert_push_call(
        &events[1],
        PushGitKind::Ancestor,
        &["merge-base", "--is-ancestor", D0, M0],
        PushGitFamily::CombinedOutput,
        PushGitEnvironment::Parent,
        None,
        None,
        None,
    );
    assert_eq!(events[2], Event::Governance);
    assert_push_call(
        &events[3],
        PushGitKind::Delta,
        &[
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            D0,
            DEPLOY,
            "--",
        ],
        PushGitFamily::CombinedOutput,
        PushGitEnvironment::Parent,
        None,
        None,
        None,
    );
    assert_origin_identity_call(
        &events[4],
        &["remote", "get-url", "origin"],
        &options.context,
    );
    assert_origin_identity_call(
        &events[5],
        &["remote", "get-url", "--push", "--all", "origin"],
        &options.context,
    );
    assert_push_call(
        &events[6],
        PushGitKind::Push,
        &["push", "origin", &format!("{DEPLOY}:refs/heads/{BRANCH}")],
        PushGitFamily::CombinedOutput,
        PushGitEnvironment::NonInteractive,
        Some(NETWORK_GIT_TIMEOUT),
        Some(NETWORK_GIT_WAIT_DELAY),
        Some(Path::new("/synthetic/project-root")),
    );
    assert_push_call(
        &events[7],
        PushGitKind::RemoteRef,
        &[
            "ls-remote",
            "--refs",
            "origin",
            &format!("refs/heads/{BRANCH}"),
        ],
        PushGitFamily::StdoutOutput,
        PushGitEnvironment::NonInteractive,
        Some(REMOTE_REF_TIMEOUT),
        Some(NETWORK_GIT_WAIT_DELAY),
        None,
    );
}

#[test]
fn up_to_date_still_runs_one_push_and_one_post_ref_lookup() {
    let mut options = options(DEPLOY, DEPLOY);
    options.remote_deploy_ref = DEPLOY.to_owned();
    let mut runner = runner(DEPLOY, Vec::new());
    let events = Rc::clone(&runner.events);

    let (result, error) =
        push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

    assert!(error.is_none());
    assert_eq!(result.evidence["push_result"], "up_to_date");
    assert_eq!(result.evidence["push_command_attempted"], true);
    assert_eq!(result.evidence["deploy_content_changed"], false);
    assert_eq!(result.evidence["deploy_delta_path_count"], 0);
    let events = events.borrow();
    assert_eq!(events.len(), 8);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Push(call) if call.kind == PushGitKind::Push))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(
                |event| matches!(event, Event::Push(call) if call.kind == PushGitKind::RemoteRef)
            )
            .count(),
        2
    );
    assert_push_call(
        &events[6],
        PushGitKind::Push,
        &["push", "origin", &format!("{DEPLOY}:refs/heads/{BRANCH}")],
        PushGitFamily::CombinedOutput,
        PushGitEnvironment::NonInteractive,
        Some(NETWORK_GIT_TIMEOUT),
        Some(NETWORK_GIT_WAIT_DELAY),
        Some(Path::new("/synthetic/project-root")),
    );
    assert_push_call(
        &events[7],
        PushGitKind::RemoteRef,
        &[
            "ls-remote",
            "--refs",
            "origin",
            &format!("refs/heads/{BRANCH}"),
        ],
        PushGitFamily::StdoutOutput,
        PushGitEnvironment::NonInteractive,
        Some(REMOTE_REF_TIMEOUT),
        Some(NETWORK_GIT_WAIT_DELAY),
        None,
    );
}

#[test]
fn unsafe_delta_entries_affect_raw_count_but_only_safe_sorted_subset_is_reported() {
    let mut delta = b"sections/z.liquid\0../outside-sentinel\0layout/theme.liquid\0".to_vec();
    delta.extend([0xff, b'/', b'x', 0]);
    let options = options(D0, M0);
    let mut runner = runner(D0, delta);
    let events = Rc::clone(&runner.events);

    let (result, error) =
        push_governed_deploy_with_runner(&options, &mut runner, governance(events));

    assert!(error.is_none());
    assert_eq!(result.evidence["deploy_content_changed"], true);
    assert_eq!(result.evidence["deploy_delta_path_count"], 4);
    assert_eq!(
        result.evidence["deploy_delta_paths"],
        serde_json::json!(["layout/theme.liquid", "sections/z.liquid"])
    );
    assert_eq!(result.evidence["deploy_delta_paths_withheld"], true);
    let encoded = serde_json::to_string(&result.evidence).expect("encode safe push evidence");
    assert!(!encoded.contains("outside-sentinel"));
}

#[test]
fn command_or_origin_preflight_failure_returns_empty_domain_evidence_and_zero_push() {
    let mut stale = options(D0, M0);
    stale.command = exact_command(&stale.connected_root, M0);
    let mut stale_runner = runner(D0, Vec::new());
    let stale_events = Rc::clone(&stale_runner.events);
    let (result, error) = push_governed_deploy_with_runner(
        &stale,
        &mut stale_runner,
        governance(Rc::clone(&stale_events)),
    );
    assert_eq!(result.evidence, serde_json::json!({}));
    assert_eq!(
        error.expect("stale binding error").phase(),
        "command-binding"
    );
    assert!(stale_events.borrow().is_empty());

    let options = options(D0, M0);
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut origin_failure = FakeRunner {
        events: Rc::clone(&events),
        push_outputs: VecDeque::from([
            remote_output(D0),
            PushGitOutput::success(Vec::new()),
            PushGitOutput::success(b"layout/theme.liquid\0delta-sentinel".to_vec()),
        ]),
        connected_outputs: VecDeque::from([Err(ConnectedProcessError::Exit(Some(23)))]),
    };
    let (result, error) = push_governed_deploy_with_runner(
        &options,
        &mut origin_failure,
        governance(Rc::clone(&events)),
    );
    assert_eq!(result.evidence, serde_json::json!({}));
    let error = error.expect("origin revalidation error");
    assert_eq!(error.phase(), "origin-revalidation");
    assert_eq!(error.process_category(), Some("nonzero"));
    assert_eq!(error.exit_code(), Some(23));
    assert_eq!(
        events
            .borrow()
            .iter()
            .filter(|event| matches!(event, Event::Push(call) if call.kind == PushGitKind::Push))
            .count(),
        0
    );
    let encoded = format!("{result:?} {error}");
    assert!(!encoded.contains("delta-sentinel"));
}

#[test]
fn origin_revalidation_preserves_a_safe_non_exit_process_category() {
    let options = options(D0, M0);
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut runner = FakeRunner {
        events: Rc::clone(&events),
        push_outputs: VecDeque::from([
            remote_output(D0),
            PushGitOutput::success(Vec::new()),
            PushGitOutput::success(Vec::new()),
        ]),
        connected_outputs: VecDeque::from([Err(ConnectedProcessError::Start)]),
    };

    let (result, error) =
        push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

    assert_eq!(result.evidence, serde_json::json!({}));
    let error = error.expect("origin process failure");
    assert_eq!(error.phase(), "origin-revalidation");
    assert_eq!(error.process_category(), Some("start"));
    assert_eq!(error.exit_code(), None);
    assert!(
        events
            .borrow()
            .iter()
            .all(|event| !matches!(event, Event::Push(call) if call.kind == PushGitKind::Push))
    );
}

#[test]
fn push_process_failure_classification_is_closed_and_raw_output_is_withheld() {
    let options = options(D0, M0);
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut runner = FakeRunner {
        events: Rc::clone(&events),
        push_outputs: VecDeque::from([
            remote_output(D0),
            PushGitOutput::success(Vec::new()),
            PushGitOutput::success(Vec::new()),
            PushGitOutput::failed(
                PushProcessError::Start,
                b"synthetic-push-child-secret".to_vec(),
            ),
        ]),
        connected_outputs: VecDeque::from([
            Ok(ORIGIN.as_bytes().to_vec()),
            Ok(ORIGIN.as_bytes().to_vec()),
        ]),
    };
    let (result, error) =
        push_governed_deploy_with_runner(&options, &mut runner, governance(events));
    assert_eq!(result.evidence, serde_json::json!({}));
    let error = error.expect("push process error");
    assert_eq!(error.phase(), "push-command");
    assert_eq!(error.process_category(), Some("start"));
    assert_eq!(error.exit_code(), None);
    assert!(!format!("{result:?} {error}").contains("synthetic-push-child-secret"));
}

#[test]
fn direct_exit_always_reads_remote_and_reports_confirmed_mismatch_or_failed_without_raw_output() {
    for (label, readback, expected_status, expected_sha, expected_pushed_ref) in [
        (
            "confirmed",
            remote_output(DEPLOY),
            "deploy_merge_confirmed",
            Some(DEPLOY),
            Some(format!("origin/{BRANCH}")),
        ),
        (
            "mismatch",
            remote_output(D0),
            "deploy_merge_not_confirmed",
            Some(D0),
            None,
        ),
        (
            "readback-failed",
            PushGitOutput::failed(
                PushProcessError::Start,
                b"synthetic-readback-secret".to_vec(),
            ),
            "readback_failed",
            None,
            None,
        ),
    ] {
        let options = options(D0, M0);
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runner = FakeRunner {
            events: Rc::clone(&events),
            push_outputs: VecDeque::from([
                remote_output(D0),
                PushGitOutput::success(Vec::new()),
                PushGitOutput::success(b"layout/theme.liquid\0".to_vec()),
                PushGitOutput::failed(
                    PushProcessError::Exit(Some(23)),
                    b"synthetic-push-secret".to_vec(),
                ),
                readback,
            ]),
            connected_outputs: VecDeque::from([
                Ok(ORIGIN.as_bytes().to_vec()),
                Ok(ORIGIN.as_bytes().to_vec()),
            ]),
        };

        let (result, error) =
            push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

        let error = error.expect("direct exit remains an incomplete push result");
        assert_eq!(error.phase(), "push-command", "{label}");
        assert_eq!(error.process_category(), Some("nonzero"), "{label}");
        assert_eq!(error.exit_code(), Some(23), "{label}");
        assert_eq!(
            result.evidence["remote_binding_status"], expected_status,
            "{label}"
        );
        assert_eq!(
            result.evidence["remote_binding_readback_attempted"], true,
            "{label}"
        );
        assert_eq!(
            result.evidence["push_command_status"], "ambiguous",
            "{label}"
        );
        assert_eq!(result.evidence["push_command_succeeded"], false, "{label}");
        assert_eq!(
            result.evidence["post_push_verification_status"], "incomplete",
            "{label}"
        );
        match expected_sha {
            Some(expected_sha) => assert_eq!(result.evidence["remote_sha"], expected_sha),
            None => assert!(result.evidence.get("remote_sha").is_none()),
        }
        assert_eq!(result.pushed_ref, expected_pushed_ref, "{label}");
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|event| matches!(event, Event::Push(call) if call.kind == PushGitKind::RemoteRef))
                .count(),
            2,
            "{label}"
        );
        let encoded = format!("{result:?} {error}");
        assert!(!encoded.contains("synthetic-push-secret"), "{label}");
        assert!(!encoded.contains("synthetic-readback-secret"), "{label}");
    }
}

#[test]
fn ambiguous_exit_readback_uses_a_fresh_context_after_the_push_context_is_cancelled() {
    let options = options(D0, M0);
    let events = Rc::new(RefCell::new(Vec::new()));
    let inner = FakeRunner {
        events: Rc::clone(&events),
        push_outputs: VecDeque::from([
            remote_output(D0),
            PushGitOutput::success(Vec::new()),
            PushGitOutput::success(b"layout/theme.liquid\0".to_vec()),
            PushGitOutput::failed(PushProcessError::Exit(Some(-1)), Vec::new()),
            remote_output(DEPLOY),
        ]),
        connected_outputs: VecDeque::from([
            Ok(ORIGIN.as_bytes().to_vec()),
            Ok(ORIGIN.as_bytes().to_vec()),
        ]),
    };
    let mut runner = CancelDuringPushRunner {
        inner,
        context: options.context.clone(),
    };

    let (result, error) =
        push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

    let error = error.expect("ambiguous child exit remains incomplete");
    assert_eq!(
        error.exit_code(),
        Some(-1),
        "post-spawn signal ExitCode must reach the global fallback boundary"
    );
    assert_eq!(
        result.evidence["remote_binding_status"],
        "deploy_merge_confirmed"
    );
    assert!(options.context.is_cancelled());
    let readback_context = events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            Event::Push(call) if call.kind == PushGitKind::RemoteRef => Some(call.context.clone()),
            _ => None,
        })
        .nth(1)
        .expect("ambiguous push performs a second remote-ref readback");
    assert!(
        !readback_context.is_cancelled(),
        "ambiguous readback must outlive the cancelled push context"
    );
    let events = events.borrow();
    let readback = events
        .iter()
        .filter(|event| matches!(event, Event::Push(call) if call.kind == PushGitKind::RemoteRef))
        .nth(1)
        .expect("ambiguous remote readback call");
    assert_push_call(
        readback,
        PushGitKind::RemoteRef,
        &[
            "ls-remote",
            "--refs",
            "origin",
            &format!("refs/heads/{BRANCH}"),
        ],
        PushGitFamily::StdoutOutput,
        PushGitEnvironment::NonInteractive,
        Some(REMOTE_REF_TIMEOUT),
        Some(NETWORK_GIT_WAIT_DELAY),
        None,
    );
}

#[test]
fn non_exit_push_failures_never_read_remote_or_retain_precommand_delta() {
    for failure in [
        PushProcessError::Start,
        PushProcessError::Wait,
        PushProcessError::Capture,
        PushProcessError::TimedOut,
        PushProcessError::WaitDelay,
        PushProcessError::Cancelled,
        PushProcessError::CancelledBeforeSpawn,
    ] {
        let options = options(D0, M0);
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runner = FakeRunner {
            events: Rc::clone(&events),
            push_outputs: VecDeque::from([
                remote_output(D0),
                PushGitOutput::success(Vec::new()),
                PushGitOutput::success(b"layout/theme.liquid\0memory-only-delta".to_vec()),
                PushGitOutput::failed(failure, b"memory-only-child-output".to_vec()),
            ]),
            connected_outputs: VecDeque::from([
                Ok(ORIGIN.as_bytes().to_vec()),
                Ok(ORIGIN.as_bytes().to_vec()),
            ]),
        };

        let (result, error) =
            push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

        assert_eq!(result.evidence, serde_json::json!({}), "{failure:?}");
        assert!(result.pushed_ref.is_none(), "{failure:?}");
        assert_eq!(error.expect("closed push failure").phase(), "push-command");
        assert_eq!(
            events
                .borrow()
                .iter()
                .filter(|event| matches!(event, Event::Push(call) if call.kind == PushGitKind::RemoteRef))
                .count(),
            1,
            "{failure:?}"
        );
    }
}

#[test]
fn wrapped_exit_preserves_its_code_but_is_not_a_direct_exit_for_ambiguous_readback() {
    let options = options(D0, M0);
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut runner = FakeRunner {
        events: Rc::clone(&events),
        push_outputs: VecDeque::from([
            remote_output(D0),
            PushGitOutput::success(Vec::new()),
            PushGitOutput::success(b"layout/theme.liquid\0memory-only-delta".to_vec()),
            PushGitOutput::failed(
                PushProcessError::WrappedExit(Some(23)),
                b"wrapped-child-output-must-remain-memory-only".to_vec(),
            ),
        ]),
        connected_outputs: VecDeque::from([
            Ok(ORIGIN.as_bytes().to_vec()),
            Ok(ORIGIN.as_bytes().to_vec()),
        ]),
    };

    let (result, error) =
        push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

    assert_eq!(result.evidence, serde_json::json!({}));
    assert!(result.pushed_ref.is_none());
    let error = error.expect("wrapped exit remains an ordinary push failure");
    assert_eq!(error.phase(), "push-command");
    assert_eq!(error.process_category(), Some("nonzero"));
    assert_eq!(error.exit_code(), Some(23));
    assert_eq!(
        events
            .borrow()
            .iter()
            .filter(
                |event| matches!(event, Event::Push(call) if call.kind == PushGitKind::RemoteRef)
            )
            .count(),
        1,
        "wrapped exit must not trigger the second ambiguous readback"
    );
    assert!(!format!("{result:?} {error}").contains("wrapped-child-output"));
}

#[test]
fn child_success_post_ref_failure_preserves_only_the_closed_success_prefix() {
    for (label, readback, expected_remote) in [
        (
            "lookup-failed",
            PushGitOutput::failed(PushProcessError::Start, b"post-ref-secret".to_vec()),
            None,
        ),
        ("mismatch", remote_output(D0), Some(D0)),
    ] {
        let options = options(D0, M0);
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut runner = FakeRunner {
            events: Rc::clone(&events),
            push_outputs: VecDeque::from([
                remote_output(D0),
                PushGitOutput::success(Vec::new()),
                PushGitOutput::success(b"layout/theme.liquid\0".to_vec()),
                PushGitOutput::success(b"push-success-secret".to_vec()),
                readback,
            ]),
            connected_outputs: VecDeque::from([
                Ok(ORIGIN.as_bytes().to_vec()),
                Ok(ORIGIN.as_bytes().to_vec()),
            ]),
        };

        let (result, error) =
            push_governed_deploy_with_runner(&options, &mut runner, governance(Rc::clone(&events)));

        let error = error.expect("post-push binding failure");
        assert_eq!(error.phase(), "post-push-remote-binding", "{label}");
        assert_eq!(
            result.evidence["push_command_status"], "succeeded",
            "{label}"
        );
        assert_eq!(result.evidence["push_command_succeeded"], true, "{label}");
        assert_eq!(
            result.evidence["post_push_verification_status"], "failed",
            "{label}"
        );
        assert_eq!(
            result.evidence["post_push_verification_stage"], "remote-binding",
            "{label}"
        );
        match expected_remote {
            Some(remote) => assert_eq!(result.evidence["remote_sha"], remote),
            None => assert!(result.evidence.get("remote_sha").is_none()),
        }
        assert!(result.pushed_ref.is_none(), "{label}");
        assert!(result.success_report.is_none(), "{label}");
        let encoded = format!("{result:?} {error}");
        assert!(!encoded.contains("post-ref-secret"), "{label}");
        assert!(!encoded.contains("push-success-secret"), "{label}");
    }
}

#[allow(clippy::too_many_arguments)]
fn assert_push_call(
    event: &Event,
    kind: PushGitKind,
    arguments: &[&str],
    family: PushGitFamily,
    environment: PushGitEnvironment,
    timeout: Option<Duration>,
    wait_delay: Option<Duration>,
    cwd: Option<&Path>,
) {
    let Event::Push(call) = event else {
        panic!("expected push-family call, got {event:?}");
    };
    assert_eq!(call.kind, kind);
    assert_eq!(call.root, Path::new("/synthetic/connected-root"));
    assert_eq!(
        call.arguments,
        arguments.iter().map(OsString::from).collect::<Vec<_>>()
    );
    assert_eq!(call.family, family);
    assert_eq!(call.environment, environment);
    assert_eq!(call.timeout, timeout);
    assert_eq!(call.wait_delay, wait_delay);
    assert_eq!(call.cwd.as_deref(), cwd);
}

fn assert_origin_identity_call(event: &Event, arguments: &[&str], context: &PushProcessContext) {
    let Event::Push(call) = event else {
        panic!("expected push-family origin call, got {event:?}");
    };
    assert_eq!(call.kind, PushGitKind::OriginIdentity);
    assert_eq!(call.root, Path::new("/synthetic/connected-root"));
    assert_eq!(call.family, PushGitFamily::CombinedOutput);
    assert_eq!(call.environment, PushGitEnvironment::Parent);
    assert_eq!(call.timeout, None);
    assert_eq!(call.wait_delay, None);
    assert_eq!(call.cwd, None);
    assert_eq!(&call.context, context);
    assert_eq!(
        call.arguments,
        arguments.iter().map(OsString::from).collect::<Vec<_>>()
    );
}

#[cfg(unix)]
mod system_process_contract {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::*;

    const CHILD_MODE: &str = "SHOPIFY_THEME_COMPOSER_PUSH_PROCESS_CHILD";

    #[test]
    fn system_process_child_entry() {
        let Ok(scenario) = std::env::var(CHILD_MODE) else {
            return;
        };
        let root = PathBuf::from(std::env::var_os("FAKE_PUSH_ROOT").expect("fake push root"));
        let project =
            PathBuf::from(std::env::var_os("FAKE_PUSH_PROJECT").expect("fake project root"));
        let mut runner = SystemPushGitRunner;
        let context = PushProcessContext::background();
        let cancellation = if scenario == "cancel-before" {
            context.cancel();
            None
        } else if scenario == "cancel-after" || scenario == "cancel-held-pipe" {
            let cancellation = context.clone();
            let ready =
                PathBuf::from(std::env::var_os("FAKE_PUSH_READY").expect("fake push ready path"));
            Some(std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !ready.exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(
                    ready.exists(),
                    "fake push child did not reach its ready seam"
                );
                cancellation.cancel();
            }))
        } else {
            None
        };
        let call = PushGitCall {
            root,
            arguments: [
                OsString::from("push"),
                OsString::from("origin"),
                OsString::from(format!("{DEPLOY}:refs/heads/{BRANCH}")),
            ]
            .into_iter()
            .collect(),
            kind: PushGitKind::Push,
            family: PushGitFamily::CombinedOutput,
            environment: PushGitEnvironment::NonInteractive,
            timeout: Some(
                if scenario == "cancel-after" || scenario == "cancel-held-pipe" {
                    Duration::from_secs(10)
                } else {
                    Duration::from_secs(2)
                },
            ),
            wait_delay: Some(
                if matches!(
                    scenario.as_str(),
                    "held-pipe" | "exit23-held-pipe" | "cancel-held-pipe"
                ) {
                    Duration::from_millis(50)
                } else {
                    NETWORK_GIT_WAIT_DELAY
                },
            ),
            cwd: Some(project),
            context,
        };
        let started = Instant::now();
        let output = PushGitRunner::run(&mut runner, call);
        if let Some(cancellation) = cancellation {
            cancellation.join().expect("join push cancellation trigger");
        }
        match scenario.as_str() {
            "success" => {
                assert_eq!(output.error, None);
                assert_eq!(output.output, b"stderr-first\nstdout-second\n");
            }
            "held-pipe" => {
                assert_eq!(output.error, Some(PushProcessError::WaitDelay));
            }
            "exit23-held-pipe" => {
                assert_eq!(output.error, Some(PushProcessError::Exit(Some(23))));
            }
            "cancel-before" => {
                assert_eq!(output.error, Some(PushProcessError::CancelledBeforeSpawn));
            }
            "cancel-after" => {
                assert_eq!(output.error, Some(PushProcessError::Exit(Some(-1))));
                assert!(started.elapsed() < Duration::from_secs(8));
            }
            "cancel-held-pipe" => {
                assert_eq!(output.error, Some(PushProcessError::Exit(Some(-1))));
                assert!(started.elapsed() < Duration::from_secs(8));
            }
            "missing" => {
                assert_eq!(output.error, Some(PushProcessError::Start));
            }
            _ => panic!("unexpected push child scenario"),
        }
    }

    #[test]
    fn system_runner_uses_exact_argv_project_cwd_null_stdin_env_and_combined_order() {
        let fixture = ProcessFixture::new("success");
        let output = fixture.run_child();
        assert!(
            output.status.success(),
            "push process child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let record = fs::read_to_string(&fixture.log).expect("read fake push log");
        assert_eq!(
            record,
            format!(
                concat!(
                    "CWD\t{}\n",
                    "ARG\t-C\nARG\t{}\nARG\tpush\nARG\torigin\n",
                    "ARG\t{}:refs/heads/{}\n",
                    "ENV\t0\tkept\n",
                    "STDIN\t<eof>\n"
                ),
                fs::canonicalize(&fixture.project)
                    .expect("canonical project cwd")
                    .display(),
                fixture.root.display(),
                DEPLOY,
                BRANCH,
            )
        );
    }

    #[test]
    fn system_runner_returns_wait_delay_when_a_descendant_holds_combined_pipes() {
        let fixture = ProcessFixture::new("held-pipe");
        let output = fixture.run_child();
        assert!(
            output.status.success(),
            "held-pipe process child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn system_runner_prioritizes_push_exit_over_a_descendant_held_pipe() {
        for scenario in ["exit23-held-pipe", "cancel-held-pipe"] {
            let fixture = ProcessFixture::new(scenario);
            let output = fixture.run_child();
            assert!(
                output.status.success(),
                "{scenario} process child failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn system_runner_distinguishes_pre_spawn_and_post_spawn_cancellation() {
        let before = ProcessFixture::new("cancel-before");
        let output = before.run_child();
        assert!(
            output.status.success(),
            "pre-spawn cancellation child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!before.log.exists());

        let after = ProcessFixture::new("cancel-after");
        let output = after.run_child();
        assert!(
            output.status.success(),
            "post-spawn cancellation child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(after.log.exists());

        let missing = ProcessFixture::new("missing");
        let output = missing.run_child();
        assert!(
            output.status.success(),
            "missing executable child failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!missing.log.exists());
    }

    struct ProcessFixture {
        _temporary: tempfile::TempDir,
        tools: PathBuf,
        missing_tools: PathBuf,
        root: PathBuf,
        project: PathBuf,
        log: PathBuf,
        ready: PathBuf,
        scenario: &'static str,
    }

    impl ProcessFixture {
        fn new(scenario: &'static str) -> Self {
            let temporary = tempfile::tempdir().expect("create push process fixture");
            let tools = temporary.path().join("tools");
            let missing_tools = temporary.path().join("missing-tools");
            let root = temporary.path().join("connected");
            let project = temporary.path().join("project");
            fs::create_dir(&tools).expect("create fake tools");
            fs::create_dir(&missing_tools).expect("create missing tools directory");
            fs::create_dir(&root).expect("create connected root");
            fs::create_dir(&project).expect("create project root");
            let log = temporary.path().join("git.log");
            let ready = temporary.path().join("git.ready");
            let script = tools.join("git");
            fs::write(
                &script,
                r#"#!/bin/sh
set -u
{
  printf 'CWD\t%s\n' "$PWD"
  for argument in "$@"; do printf 'ARG\t%s\n' "$argument"; done
  printf 'ENV\t%s\t%s\n' "${GIT_TERMINAL_PROMPT-unset}" "${INHERITED_PUSH_ENV-unset}"
  if IFS= read -r input; then printf 'STDIN\t%s\n' "$input"; else printf 'STDIN\t<eof>\n'; fi
} > "$FAKE_PUSH_LOG"
if [ "$FAKE_PUSH_SCENARIO" = 'held-pipe' ]; then
  (sleep 0.3) &
  exit 0
fi
if [ "$FAKE_PUSH_SCENARIO" = 'exit23-held-pipe' ]; then
  (sleep 0.3) &
  exit 23
fi
if [ "$FAKE_PUSH_SCENARIO" = 'cancel-held-pipe' ]; then
  (sleep 0.3) &
  : > "$FAKE_PUSH_READY"
  exec sleep 8
fi
if [ "$FAKE_PUSH_SCENARIO" = 'cancel-after' ]; then
  : > "$FAKE_PUSH_READY"
  exec sleep 8
fi
printf '%s\n' 'stderr-first' >&2
sleep 0.03
printf '%s\n' 'stdout-second'
"#,
            )
            .expect("write fake git");
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755))
                .expect("make fake git executable");
            Self {
                _temporary: temporary,
                tools,
                missing_tools,
                root,
                project,
                log,
                ready,
                scenario,
            }
        }

        fn run_child(&self) -> std::process::Output {
            let path = if self.scenario == "missing" {
                self.missing_tools.as_os_str().to_owned()
            } else {
                let mut path = self.tools.as_os_str().to_owned();
                path.push(":");
                path.push(std::env::var_os("PATH").unwrap_or_default());
                path
            };
            Command::new(std::env::current_exe().expect("current test executable"))
                .args([
                    "--exact",
                    "system_process_contract::system_process_child_entry",
                    "--nocapture",
                ])
                .env(CHILD_MODE, self.scenario)
                .env("PATH", path)
                .env("FAKE_PUSH_ROOT", &self.root)
                .env("FAKE_PUSH_PROJECT", &self.project)
                .env("FAKE_PUSH_LOG", &self.log)
                .env("FAKE_PUSH_READY", &self.ready)
                .env("FAKE_PUSH_SCENARIO", self.scenario)
                .env("GIT_TERMINAL_PROMPT", "unexpected")
                .env("INHERITED_PUSH_ENV", "kept")
                .output()
                .expect("run isolated push process child")
        }
    }
}
