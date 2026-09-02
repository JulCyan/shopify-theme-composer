#![cfg(unix)]

use std::collections::VecDeque;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};

use shopify_theme_composer::deploy::target::TargetProcessContext;
use shopify_theme_composer::deploy::theme_check::{
    THEME_CHECK_TEXT_OUTPUT_LIMIT, ThemeCheckChildStatus, ThemeCheckProcessFailure,
    ThemeCheckProcessKind, ThemeCheckProcessSpec, ThemeCheckTextPtyProcess,
    ThemeCheckTextPtyStarter, run_theme_check_text_with_starter_and_limit,
};

fn command() -> Vec<String> {
    [
        "shopify",
        "theme",
        "check",
        "--path",
        "/tmp/theme",
        "--config",
        "/tmp/theme-check.yml",
        "--fail-level",
        "error",
        "--no-color",
        "--output",
        "text",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[derive(Default)]
struct ProcessState {
    kills: usize,
    waits: usize,
    specs: Vec<ThemeCheckProcessSpec>,
}

enum ReadAction {
    Bytes(Vec<u8>),
    Error(io::Error),
    Eof,
}

struct FakeProcess {
    state: Arc<Mutex<ProcessState>>,
    reads: VecDeque<ReadAction>,
    status: Result<ThemeCheckChildStatus, ThemeCheckProcessFailure>,
    kill_fails: bool,
}

impl Read for FakeProcess {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let Some(action) = self.reads.pop_front() else {
            return Ok(0);
        };
        match action {
            ReadAction::Bytes(mut bytes) => {
                let length = bytes.len().min(output.len());
                output[..length].copy_from_slice(&bytes[..length]);
                if length < bytes.len() {
                    bytes.drain(..length);
                    self.reads.push_front(ReadAction::Bytes(bytes));
                }
                Ok(length)
            }
            ReadAction::Error(error) => Err(error),
            ReadAction::Eof => Ok(0),
        }
    }
}

impl ThemeCheckTextPtyProcess for FakeProcess {
    fn kill(&mut self) -> io::Result<()> {
        self.state.lock().expect("state lock").kills += 1;
        if self.kill_fails {
            Err(io::Error::other("synthetic kill failure"))
        } else {
            Ok(())
        }
    }

    fn wait(&mut self) -> Result<ThemeCheckChildStatus, ThemeCheckProcessFailure> {
        self.state.lock().expect("state lock").waits += 1;
        self.status
    }
}

struct FakeStarter {
    state: Arc<Mutex<ProcessState>>,
    start_failure: Option<ThemeCheckProcessFailure>,
    reads: VecDeque<ReadAction>,
    status: Result<ThemeCheckChildStatus, ThemeCheckProcessFailure>,
    kill_fails: bool,
}

impl FakeStarter {
    fn process(
        reads: impl IntoIterator<Item = ReadAction>,
        status: Result<ThemeCheckChildStatus, ThemeCheckProcessFailure>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(ProcessState::default())),
            start_failure: None,
            reads: reads.into_iter().collect(),
            status,
            kill_fails: false,
        }
    }

    fn start_failure(failure: ThemeCheckProcessFailure) -> Self {
        Self {
            state: Arc::new(Mutex::new(ProcessState::default())),
            start_failure: Some(failure),
            reads: VecDeque::new(),
            status: Ok(ThemeCheckChildStatus::success()),
            kill_fails: false,
        }
    }
}

impl ThemeCheckTextPtyStarter for FakeStarter {
    type Process = FakeProcess;

    fn start(
        &mut self,
        _context: &TargetProcessContext,
        spec: &ThemeCheckProcessSpec,
    ) -> Result<Self::Process, ThemeCheckProcessFailure> {
        self.state
            .lock()
            .expect("state lock")
            .specs
            .push(spec.clone());
        if let Some(failure) = self.start_failure {
            return Err(failure);
        }
        Ok(FakeProcess {
            state: Arc::clone(&self.state),
            reads: std::mem::take(&mut self.reads),
            status: self.status,
            kill_fails: self.kill_fails,
        })
    }
}

fn run(
    starter: &mut FakeStarter,
    limit: usize,
) -> shopify_theme_composer::deploy::theme_check::ThemeCheckProcessOutput {
    run_theme_check_text_with_starter_and_limit(
        &TargetProcessContext::background(),
        Path::new("/project"),
        &command(),
        starter,
        limit,
    )
    .expect("valid text command")
}

#[test]
fn text_limit_is_exactly_64_mib_and_start_failure_never_waits() {
    assert_eq!(THEME_CHECK_TEXT_OUTPUT_LIMIT, 64 << 20);
    let mut starter = FakeStarter::start_failure(ThemeCheckProcessFailure::Start);
    let output = run(&mut starter, 8);
    assert!(!output.started);
    assert!(output.output.is_empty());
    assert_eq!(output.failure, Some(ThemeCheckProcessFailure::Start));
    let state = starter.state.lock().expect("state lock");
    assert_eq!(state.kills, 0);
    assert_eq!(state.waits, 0);
    assert_eq!(state.specs.len(), 1);
    assert_eq!(state.specs[0].kind, ThemeCheckProcessKind::Text);
    assert_eq!(state.specs[0].program, "shopify");
    assert_eq!(state.specs[0].working_directory, Path::new("/project"));
    assert_eq!(state.specs[0].arguments.len(), 11);
}

#[test]
fn exact_limit_waits_once_but_limit_plus_one_kills_and_discards_partial_bytes() {
    let mut exact = FakeStarter::process(
        [ReadAction::Bytes(vec![b'a'; 8]), ReadAction::Eof],
        Ok(ThemeCheckChildStatus::success()),
    );
    let output = run(&mut exact, 8);
    assert_eq!(output.output, vec![b'a'; 8]);
    assert_eq!(output.failure, None);
    assert!(output.started);
    let state = exact.state.lock().expect("state lock");
    assert_eq!((state.kills, state.waits), (0, 1));
    drop(state);

    let mut overflow = FakeStarter::process(
        [ReadAction::Bytes(vec![b'b'; 9]), ReadAction::Eof],
        Err(ThemeCheckProcessFailure::Wait),
    );
    overflow.kill_fails = true;
    let output = run(&mut overflow, 8);
    assert!(output.output.is_empty());
    assert_eq!(
        output.failure,
        Some(ThemeCheckProcessFailure::TextOutputLimit)
    );
    let state = overflow.state.lock().expect("state lock");
    assert_eq!((state.kills, state.waits), (1, 1));
}

#[test]
fn eio_is_eof_but_other_read_errors_kill_wait_and_discard() {
    let mut eio = FakeStarter::process(
        [
            ReadAction::Bytes(b"partial".to_vec()),
            ReadAction::Error(io::Error::from_raw_os_error(
                rustix::io::Errno::IO.raw_os_error(),
            )),
        ],
        Ok(ThemeCheckChildStatus::exit(1)),
    );
    let output = run(&mut eio, 64);
    assert_eq!(output.output, b"partial");
    assert_eq!(
        output.failure,
        Some(ThemeCheckProcessFailure::Exit(Some(1)))
    );
    let state = eio.state.lock().expect("state lock");
    assert_eq!((state.kills, state.waits), (0, 1));
    drop(state);

    let mut other = FakeStarter::process(
        [
            ReadAction::Bytes(b"must-not-return".to_vec()),
            ReadAction::Error(io::Error::other("synthetic read failure")),
        ],
        Ok(ThemeCheckChildStatus::success()),
    );
    let output = run(&mut other, 64);
    assert!(output.output.is_empty());
    assert_eq!(output.failure, Some(ThemeCheckProcessFailure::TextRead));
    let state = other.state.lock().expect("state lock");
    assert_eq!((state.kills, state.waits), (1, 1));
}

#[test]
fn normal_exit_zero_one_other_and_wait_failure_are_single_reap_observations() {
    for (status, expected) in [
        (Ok(ThemeCheckChildStatus::success()), None),
        (
            Ok(ThemeCheckChildStatus::exit(1)),
            Some(ThemeCheckProcessFailure::Exit(Some(1))),
        ),
        (
            Ok(ThemeCheckChildStatus::exit(23)),
            Some(ThemeCheckProcessFailure::Exit(Some(23))),
        ),
        (
            Err(ThemeCheckProcessFailure::Wait),
            Some(ThemeCheckProcessFailure::Wait),
        ),
    ] {
        let mut starter = FakeStarter::process(
            [ReadAction::Bytes(b"body".to_vec()), ReadAction::Eof],
            status,
        );
        let output = run(&mut starter, 64);
        assert_eq!(output.output, b"body");
        assert_eq!(output.failure, expected);
        let state = starter.state.lock().expect("state lock");
        assert_eq!((state.kills, state.waits), (0, 1));
    }
}
