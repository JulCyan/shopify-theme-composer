//! Direct-child watch supervisor.

use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use signal_hook::consts::signal::{SIGINT, SIGTERM};
use signal_hook::iterator::{Handle as SignalHandle, Signals};

use crate::external::shopify::{DevCommand, spawn_dev};

use super::DevError;
use super::watch::{PreparedWatch, WatchCompletion, run_prepared_watch};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ChildResult {
    Exited(i32),
    Signaled,
    Internal(String),
}

impl ChildResult {
    pub(super) fn from_status(status: std::process::ExitStatus) -> Self {
        match status.code() {
            Some(code) => Self::Exited(code),
            None => Self::Signaled,
        }
    }

    pub(super) fn exit_code(&self) -> i32 {
        match self {
            Self::Exited(code) => *code,
            Self::Signaled | Self::Internal(_) => 1,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum SelectedMessage {
    ParentSignal(i32),
    FatalWatcher(String),
    Child(ChildResult),
}

#[derive(Clone)]
pub(super) struct Cancellation {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl Cancellation {
    fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub(super) fn cancel(&self) {
        let (lock, wake) = &*self.inner;
        *lock.lock().expect("watch cancellation mutex poisoned") = true;
        wake.notify_all();
    }

    pub(super) fn wait_timeout(&self, duration: Duration) -> bool {
        let (lock, wake) = &*self.inner;
        let cancelled = lock.lock().expect("watch cancellation mutex poisoned");
        if *cancelled {
            return true;
        }
        let (cancelled, _) = wake
            .wait_timeout(cancelled, duration)
            .expect("watch cancellation mutex poisoned while waiting");
        *cancelled
    }

    fn is_cancelled(&self) -> bool {
        *self
            .inner
            .0
            .lock()
            .expect("watch cancellation mutex poisoned")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum SupervisorResult {
    Child(ChildResult),
    Fatal {
        watcher_category: String,
        child: ChildResult,
    },
}

trait SupervisorOperations {
    fn cancel_watcher(&mut self);
    fn send_direct_signal(&mut self, signal: i32) -> Result<(), String>;
    fn wait_deadline(&mut self) -> bool;
    fn kill_direct_child(&mut self) -> Result<(), String>;
    fn wait_child(&mut self) -> Result<ChildResult, String>;
    fn join_watcher(&mut self) -> Result<(), String>;
}

fn supervise_selected<O>(
    selected: SelectedMessage,
    operations: &mut O,
) -> Result<SupervisorResult, String>
where
    O: SupervisorOperations,
{
    operations.cancel_watcher();
    match selected {
        SelectedMessage::Child(child) => Ok(SupervisorResult::Child(child)),
        SelectedMessage::ParentSignal(signal) => {
            let _ = operations.send_direct_signal(signal);
            if !operations.wait_deadline() {
                let _ = operations.kill_direct_child();
            }
            let child = operations.wait_child()?;
            Ok(SupervisorResult::Child(child))
        }
        SelectedMessage::FatalWatcher(watcher_category) => {
            let _ = operations.send_direct_signal(15);
            if !operations.wait_deadline() {
                let _ = operations.kill_direct_child();
            }
            let child = operations.wait_child()?;
            operations.join_watcher()?;
            Ok(SupervisorResult::Fatal {
                watcher_category,
                child,
            })
        }
    }
}

fn receive_first(
    selected: &mpsc::Receiver<SelectedMessage>,
) -> Result<SelectedMessage, mpsc::RecvError> {
    selected.recv()
}

fn run_watcher_entry<F>(
    cancellation: &Cancellation,
    messages: &mpsc::SyncSender<SelectedMessage>,
    watcher: F,
) where
    F: FnOnce() -> WatchCompletion,
{
    let completion = std::panic::catch_unwind(std::panic::AssertUnwindSafe(watcher));
    let category = match completion {
        Ok(WatchCompletion::Cancelled) if cancellation.is_cancelled() => None,
        Ok(WatchCompletion::Cancelled) => Some("dev-watch-unexpected-return"),
        Ok(WatchCompletion::FatalReported) => None,
        Err(_) => Some("dev-watch-panicked"),
    };
    if let Some(category) = category {
        let _ = messages.try_send(SelectedMessage::FatalWatcher(category.to_owned()));
    }
}

pub(super) fn run(command: &DevCommand, prepared: PreparedWatch) -> Result<ChildResult, DevError> {
    let mut signals = Signals::new([SIGINT, SIGTERM]).map_err(|error| {
        DevError::new(
            "dev-signal-registration-failed",
            format!("register SIGINT/SIGTERM listener: {error}"),
        )
    })?;
    let signal_handle = signals.handle();
    let (messages, selected) = mpsc::sync_channel(1);
    let signal_messages = messages.clone();
    let signal_thread = thread::spawn(move || {
        for signal in signals.forever() {
            let _ = signal_messages.try_send(SelectedMessage::ParentSignal(signal));
        }
    });

    let cancellation = Cancellation::new();
    let watch_cancellation = cancellation.clone();
    let watch_messages = messages.clone();
    let watcher_thread = thread::spawn(move || {
        let run_cancellation = watch_cancellation.clone();
        let run_messages = watch_messages.clone();
        run_watcher_entry(&watch_cancellation, &watch_messages, move || {
            run_prepared_watch(prepared, run_cancellation, run_messages)
        });
    });

    let mut child = match spawn_dev(command) {
        Ok(child) => child,
        Err(error) => {
            cancellation.cancel();
            signal_handle.close();
            let _ = signal_thread.join();
            return Err(DevError::new(
                "dev-shopify-start-failed",
                format!("start Shopify theme dev: {error}"),
            ));
        }
    };
    let pid = match i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
        Some(pid) => pid,
        None => {
            cancellation.cancel();
            signal_handle.close();
            let _ = child.kill();
            let _ = child.wait();
            let _ = signal_thread.join();
            return Err(DevError::new(
                "dev-shopify-start-failed",
                "Shopify theme dev child PID was outside the supported direct-PID range",
            ));
        }
    };
    let child_messages = messages;
    let waiter_thread = thread::spawn(move || {
        let result = child
            .wait()
            .map(ChildResult::from_status)
            .unwrap_or_else(|error| {
                ChildResult::Internal(format!("wait for Shopify theme dev: {error}"))
            });
        let _ = child_messages.send(SelectedMessage::Child(result));
    });

    let first = receive_first(&selected).map_err(|error| {
        DevError::new(
            "dev-supervisor-failed",
            format!("receive supervisor message: {error}"),
        )
    })?;
    let mut operations = ProductionSupervisorOperations {
        cancellation,
        signal_handle,
        selected,
        pid,
        pending_child: None,
        watcher_thread: Some(watcher_thread),
    };
    let result = supervise_selected(first, &mut operations);
    operations.signal_handle.close();
    let _ = signal_thread.join();
    let _ = waiter_thread.join();
    match result {
        Ok(SupervisorResult::Child(child)) => Ok(child),
        Ok(SupervisorResult::Fatal {
            watcher_category,
            child,
        }) => Err(DevError::new(
            "dev-watch-fatal",
            format!(
                "{watcher_category}; Shopify direct child terminated with {}",
                child.exit_code()
            ),
        )),
        Err(context) => Err(DevError::new("dev-supervisor-failed", context)),
    }
}

struct ProductionSupervisorOperations {
    cancellation: Cancellation,
    signal_handle: SignalHandle,
    selected: mpsc::Receiver<SelectedMessage>,
    pid: Pid,
    pending_child: Option<ChildResult>,
    watcher_thread: Option<thread::JoinHandle<()>>,
}

impl SupervisorOperations for ProductionSupervisorOperations {
    fn cancel_watcher(&mut self) {
        self.cancellation.cancel();
        self.signal_handle.close();
    }

    fn send_direct_signal(&mut self, signal: i32) -> Result<(), String> {
        let signal = match signal {
            SIGINT => Signal::INT,
            SIGTERM => Signal::TERM,
            _ => return Err(format!("unsupported direct-child signal {signal}")),
        };
        kill_process(self.pid, signal).map_err(|error| error.to_string())
    }

    fn wait_deadline(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            match self
                .selected
                .recv_timeout(deadline.saturating_duration_since(now))
            {
                Ok(SelectedMessage::Child(child)) => {
                    self.pending_child = Some(child);
                    return true;
                }
                Ok(SelectedMessage::ParentSignal(_) | SelectedMessage::FatalWatcher(_)) => {}
                Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                    return false;
                }
            }
        }
    }

    fn kill_direct_child(&mut self) -> Result<(), String> {
        kill_process(self.pid, Signal::KILL).map_err(|error| error.to_string())
    }

    fn wait_child(&mut self) -> Result<ChildResult, String> {
        if let Some(child) = self.pending_child.take() {
            return Ok(child);
        }
        loop {
            match self.selected.recv() {
                Ok(SelectedMessage::Child(child)) => return Ok(child),
                Ok(SelectedMessage::ParentSignal(_) | SelectedMessage::FatalWatcher(_)) => {}
                Err(error) => return Err(format!("wait for direct child result: {error}")),
            }
        }
    }

    fn join_watcher(&mut self) -> Result<(), String> {
        self.watcher_thread
            .take()
            .ok_or_else(|| "watcher join handle is unavailable".to_owned())?
            .join()
            .map_err(|_| "watcher thread panicked".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use rustix::process::{Pid, Signal, kill_process};
    use signal_hook::consts::signal::SIGTERM;

    use super::{
        Cancellation, ChildResult, SelectedMessage, SupervisorOperations, SupervisorResult,
        WatchCompletion, receive_first, run_watcher_entry, supervise_selected,
    };

    #[derive(Default)]
    struct RecordingOperations {
        events: Vec<String>,
        send_results: VecDeque<Result<(), String>>,
        kill_results: VecDeque<Result<(), String>>,
        wait_results: VecDeque<Result<ChildResult, String>>,
    }

    impl SupervisorOperations for RecordingOperations {
        fn cancel_watcher(&mut self) {
            self.events.push("cancel".to_owned());
        }

        fn send_direct_signal(&mut self, signal: i32) -> Result<(), String> {
            self.events.push(format!("signal:{signal}"));
            self.send_results.pop_front().unwrap_or(Ok(()))
        }

        fn wait_deadline(&mut self) -> bool {
            self.events.push("deadline:5s".to_owned());
            false
        }

        fn kill_direct_child(&mut self) -> Result<(), String> {
            self.events.push("kill".to_owned());
            self.kill_results.pop_front().unwrap_or(Ok(()))
        }

        fn wait_child(&mut self) -> Result<ChildResult, String> {
            self.events.push("wait".to_owned());
            self.wait_results
                .pop_front()
                .unwrap_or(Ok(ChildResult::Exited(0)))
        }

        fn join_watcher(&mut self) -> Result<(), String> {
            self.events.push("join".to_owned());
            Ok(())
        }
    }

    #[test]
    fn combined_channel_preserves_arrival_order_without_invented_priority() {
        let (messages, selected) = mpsc::channel();
        messages
            .send(SelectedMessage::Child(ChildResult::Exited(7)))
            .expect("queue child result first");
        messages
            .send(SelectedMessage::ParentSignal(15))
            .expect("queue later parent signal");
        assert_eq!(
            receive_first(&selected).expect("receive first combined message"),
            SelectedMessage::Child(ChildResult::Exited(7))
        );
        assert_eq!(
            receive_first(&selected).expect("receive second combined message"),
            SelectedMessage::ParentSignal(15)
        );

        messages
            .send(SelectedMessage::FatalWatcher("watch-fatal".to_owned()))
            .expect("queue watcher result first");
        messages
            .send(SelectedMessage::Child(ChildResult::Exited(0)))
            .expect("queue later child result");
        assert_eq!(
            receive_first(&selected).expect("receive watcher arrival first"),
            SelectedMessage::FatalWatcher("watch-fatal".to_owned())
        );
    }

    #[test]
    fn watcher_entry_reports_each_unexpected_completion_once_but_not_cancellation() {
        for (panic, expected) in [
            (false, "dev-watch-unexpected-return"),
            (true, "dev-watch-panicked"),
        ] {
            let cancellation = Cancellation::new();
            let (messages, selected) = mpsc::sync_channel(1);
            run_watcher_entry(&cancellation, &messages, || {
                assert!(!panic, "synthetic watcher panic");
                WatchCompletion::Cancelled
            });
            assert_eq!(
                selected.recv_timeout(Duration::from_millis(100)),
                Ok(SelectedMessage::FatalWatcher(expected.to_owned()))
            );
            assert_eq!(selected.try_recv(), Err(mpsc::TryRecvError::Empty));
        }

        let cancellation = Cancellation::new();
        cancellation.cancel();
        let (messages, selected) = mpsc::sync_channel(1);
        run_watcher_entry(&cancellation, &messages, || WatchCompletion::Cancelled);
        assert_eq!(selected.try_recv(), Err(mpsc::TryRecvError::Empty));

        let cancellation = Cancellation::new();
        let (messages, selected) = mpsc::sync_channel(1);
        let explicit_messages = messages.clone();
        let (first_observed, first_acknowledged) = mpsc::channel();
        let consumer = thread::spawn(move || {
            let first = selected
                .recv_timeout(Duration::from_millis(100))
                .expect("receive the explicit fatal outcome");
            first_observed
                .send(())
                .expect("acknowledge explicit fatal outcome");
            let second = selected.recv_timeout(Duration::from_millis(100));
            (first, second)
        });
        run_watcher_entry(&cancellation, &messages, move || {
            explicit_messages
                .send(SelectedMessage::FatalWatcher(
                    "dev-watch-rollback-failed".to_owned(),
                ))
                .expect("queue the explicit fatal outcome");
            first_acknowledged
                .recv_timeout(Duration::from_millis(100))
                .expect("wait until the explicit fatal was consumed");
            WatchCompletion::FatalReported
        });
        drop(messages);
        let (first, second) = consumer.join().expect("join explicit fatal consumer");
        assert_eq!(
            first,
            SelectedMessage::FatalWatcher("dev-watch-rollback-failed".to_owned())
        );
        assert_eq!(second, Err(mpsc::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn production_supervisor_source_is_direct_child_only() {
        let source = include_str!("supervisor.rs");
        for forbidden in [
            ["kill_process_", "group"].concat(),
            ["process_", "group"].concat(),
            ["pre_", "exec"].concat(),
            ["sets", "id"].concat(),
        ] {
            assert!(
                !source.contains(&forbidden),
                "direct-child supervisor must not contain boundary {forbidden:?}"
            );
        }
    }

    #[test]
    fn parent_signal_forwards_same_signal_kills_then_reaps_without_joining() {
        for signal in [2, 15] {
            let mut operations = RecordingOperations::default();
            operations
                .wait_results
                .push_back(Ok(ChildResult::Exited(23)));
            let result = supervise_selected(SelectedMessage::ParentSignal(signal), &mut operations)
                .expect("parent signal result");
            assert_eq!(result, SupervisorResult::Child(ChildResult::Exited(23)));
            assert_eq!(
                operations.events,
                vec![
                    "cancel".to_owned(),
                    format!("signal:{signal}"),
                    "deadline:5s".to_owned(),
                    "kill".to_owned(),
                    "wait".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn signal_and_kill_errors_are_ignored_but_mandatory_wait_is_not() {
        for send_error in ["ESRCH", "EPERM"] {
            let mut operations = RecordingOperations::default();
            operations
                .send_results
                .push_back(Err(send_error.to_owned()));
            operations
                .kill_results
                .push_back(Err("synthetic kill failure".to_owned()));
            operations.wait_results.push_back(Ok(ChildResult::Signaled));
            let result = supervise_selected(SelectedMessage::ParentSignal(15), &mut operations)
                .expect("ignored send/kill error still returns child result");
            assert_eq!(result, SupervisorResult::Child(ChildResult::Signaled));
            assert_eq!(operations.events.last().map(String::as_str), Some("wait"));
        }
    }

    #[test]
    fn fatal_watcher_uses_term_and_joins_but_ordinary_child_never_joins() {
        let mut fatal = RecordingOperations::default();
        fatal.wait_results.push_back(Ok(ChildResult::Signaled));
        let result = supervise_selected(
            SelectedMessage::FatalWatcher("dev-watch-rollback-failed".to_owned()),
            &mut fatal,
        )
        .expect("fatal watcher result");
        assert_eq!(
            result,
            SupervisorResult::Fatal {
                watcher_category: "dev-watch-rollback-failed".to_owned(),
                child: ChildResult::Signaled,
            }
        );
        assert_eq!(
            fatal.events,
            ["cancel", "signal:15", "deadline:5s", "kill", "wait", "join"]
        );

        let mut ordinary = RecordingOperations::default();
        let result = supervise_selected(
            SelectedMessage::Child(ChildResult::Exited(17)),
            &mut ordinary,
        )
        .expect("ordinary child result");
        assert_eq!(result, SupervisorResult::Child(ChildResult::Exited(17)));
        assert_eq!(ordinary.events, ["cancel"]);
    }

    struct JoinGateOperations {
        release_join: mpsc::Receiver<()>,
        events: Vec<&'static str>,
    }

    impl SupervisorOperations for JoinGateOperations {
        fn cancel_watcher(&mut self) {
            self.events.push("cancel");
        }

        fn send_direct_signal(&mut self, _signal: i32) -> Result<(), String> {
            unreachable!("ordinary child result never sends a signal")
        }

        fn wait_deadline(&mut self) -> bool {
            unreachable!("ordinary child result never starts a deadline")
        }

        fn kill_direct_child(&mut self) -> Result<(), String> {
            unreachable!("ordinary child result never kills")
        }

        fn wait_child(&mut self) -> Result<ChildResult, String> {
            unreachable!("ordinary child result was already reaped")
        }

        fn join_watcher(&mut self) -> Result<(), String> {
            self.events.push("join");
            self.release_join.recv().map_err(|error| error.to_string())
        }
    }

    #[test]
    fn ordinary_child_returns_before_a_blocked_watcher_join_is_released() {
        let (release_join, join_gate) = mpsc::channel();
        let (returned, observed_return) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut operations = JoinGateOperations {
                release_join: join_gate,
                events: Vec::new(),
            };
            let result = supervise_selected(
                SelectedMessage::Child(ChildResult::Exited(0)),
                &mut operations,
            );
            let _ = returned.send((result, operations.events));
        });

        let before_release = observed_return.recv_timeout(Duration::from_millis(200));
        let _ = release_join.send(());
        worker.join().expect("join ordinary supervisor test worker");
        let (result, events) = before_release
            .expect("ordinary child result must return before a watcher join gate is released");
        assert_eq!(result, Ok(SupervisorResult::Child(ChildResult::Exited(0))));
        assert_eq!(events, ["cancel"]);
    }

    #[test]
    fn bounded_real_child_helper() {
        let Ok(ready) = std::env::var("COMPOSER_SUPERVISOR_HELPER_READY") else {
            return;
        };
        let observed = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(SIGTERM, observed).expect("register helper TERM handler");
        fs::write(ready, b"ready\n").expect("publish helper readiness");
        loop {
            thread::park_timeout(Duration::from_secs(1));
        }
    }

    struct RealChildOperations {
        child: Child,
        pid: Pid,
        pending: Option<ChildResult>,
        events: Vec<&'static str>,
    }

    impl Drop for RealChildOperations {
        fn drop(&mut self) {
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    impl SupervisorOperations for RealChildOperations {
        fn cancel_watcher(&mut self) {
            self.events.push("cancel");
        }

        fn send_direct_signal(&mut self, signal: i32) -> Result<(), String> {
            self.events.push("signal");
            let signal = match signal {
                2 => Signal::INT,
                15 => Signal::TERM,
                _ => return Err("unsupported test signal".to_owned()),
            };
            kill_process(self.pid, signal).map_err(|error| error.to_string())
        }

        fn wait_deadline(&mut self) -> bool {
            self.events.push("deadline");
            let deadline = Instant::now() + Duration::from_millis(200);
            loop {
                match self.child.try_wait() {
                    Ok(Some(status)) => {
                        self.pending = Some(ChildResult::from_status(status));
                        return true;
                    }
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Ok(None) | Err(_) => return false,
                }
            }
        }

        fn kill_direct_child(&mut self) -> Result<(), String> {
            self.events.push("kill");
            kill_process(self.pid, Signal::KILL).map_err(|error| error.to_string())
        }

        fn wait_child(&mut self) -> Result<ChildResult, String> {
            self.events.push("wait");
            if let Some(result) = self.pending.take() {
                return Ok(result);
            }
            self.child
                .wait()
                .map(ChildResult::from_status)
                .map_err(|error| error.to_string())
        }

        fn join_watcher(&mut self) -> Result<(), String> {
            self.events.push("join");
            Ok(())
        }
    }

    #[test]
    fn unexpected_watcher_return_terms_then_kills_and_reaps_one_bounded_direct_child() {
        let fixture = tempfile::tempdir().expect("create bounded child fixture");
        let ready = fixture.path().join("ready");
        let child = Command::new(std::env::current_exe().expect("current test executable"))
            .args([
                "--exact",
                "dev::supervisor::tests::bounded_real_child_helper",
                "--nocapture",
            ])
            .env("COMPOSER_SUPERVISOR_HELPER_READY", &ready)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn bounded direct child");
        let raw_pid = i32::try_from(child.id()).expect("test PID range");
        let pid = Pid::from_raw(raw_pid).expect("nonzero test PID");
        let mut operations = RealChildOperations {
            child,
            pid,
            pending: None,
            events: Vec::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready.is_file() {
            assert!(
                Instant::now() < deadline,
                "bounded direct child was not ready"
            );
            assert_eq!(
                operations.child.try_wait().expect("query helper child"),
                None,
                "bounded direct child exited before supervisor selection"
            );
            thread::sleep(Duration::from_millis(5));
        }

        let watcher_cancellation = Cancellation::new();
        let (messages, selected) = mpsc::sync_channel(1);
        run_watcher_entry(&watcher_cancellation, &messages, || {
            WatchCompletion::Cancelled
        });
        let unexpected = receive_first(&selected).expect("receive unexpected watcher return");
        let result =
            supervise_selected(unexpected, &mut operations).expect("fatal supervisor result");

        assert_eq!(
            result,
            SupervisorResult::Fatal {
                watcher_category: "dev-watch-unexpected-return".to_owned(),
                child: ChildResult::Signaled,
            }
        );
        assert_eq!(
            operations.events,
            ["cancel", "signal", "deadline", "kill", "wait", "join"]
        );
        assert!(
            operations
                .child
                .try_wait()
                .expect("query reaped direct child")
                .is_some(),
            "supervisor must reap its direct child before returning"
        );
    }
}
