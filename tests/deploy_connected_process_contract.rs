#![cfg(unix)]

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitFamily, ConnectedGitRunner, ConnectedProcessContext,
    SystemConnectedGitRunner, inspect_initial_connected,
};

const CHILD_MODE: &str = "SHOPIFY_THEME_COMPOSER_CONNECTED_PROCESS_CHILD";
const CHILD_MODE_VALUE: &str = "deploy-connected-initial-v1";
const PARENT_SENTINEL: &str = "SHOPIFY_THEME_COMPOSER_TEST_INHERITANCE_SENTINEL";
const BRANCH: &str = "deploy/config/store/catalog";
const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const URL: &str = "ssh://synthetic@example.invalid/theme.git";

struct Fixture {
    _temporary: tempfile::TempDir,
    bin: PathBuf,
    empty_bin: PathBuf,
    caller_cwd: PathBuf,
    project_root: PathBuf,
    connected_root: PathBuf,
    log: PathBuf,
    result: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().expect("create connected process fixture");
        let bin = temporary.path().join("bin");
        let empty_bin = temporary.path().join("empty-bin");
        let caller_cwd = temporary.path().join("caller cwd");
        let project_root = temporary.path().join("project");
        let connected_root = project_root.join("connected root");
        for directory in [&bin, &empty_bin, &caller_cwd, &connected_root] {
            fs::create_dir_all(directory).expect("create connected process fixture directory");
        }
        let executable = bin.join("git");
        fs::write(
            &executable,
            r#"#!/bin/sh
{
  printf 'BEGIN\nCWD\t%s\nENV\t%s\n' "$PWD" "$SHOPIFY_THEME_COMPOSER_TEST_INHERITANCE_SENTINEL"
  for arg in "$@"; do printf 'ARG\t%s\n' "$arg"; done
  if IFS= read -r input; then
    printf 'STDIN\t%s\n' "$input"
  else
    printf 'STDIN\t<eof>\n'
  fi
} >> "$FAKE_CONNECTED_LOG"
if [ "$FAKE_CONNECTED_SCENARIO" = nonzero ]; then
  printf 'tainted-child-output' >&1
  printf 'tainted-child-output' >&2
  exit 23
fi
if [ "$FAKE_CONNECTED_SCENARIO" = source-cancelled-after ]; then
  while :; do :; done
fi
case "$3:$4:$5:$6:$7" in
  remote:get-url:origin::)
    printf '\342\201\237%s\343\200\200' "$FAKE_CONNECTED_URL"
    if [ "$FAKE_CONNECTED_SCENARIO" = stderr-fetch ]; then
      printf 'tainted-child-output' >&2
    fi
    if [ "$FAKE_CONNECTED_SCENARIO" = held-pipe ]; then
      (sleep 0.4; printf 'held-pipe-marker') &
    fi
    ;;
  remote:get-url:--push:--all:origin)
    printf '\n%s\n' "$FAKE_CONNECTED_URL"
    if [ "$FAKE_CONNECTED_SCENARIO" = stderr-push ]; then
      printf 'tainted-child-output' >&2
    fi
    ;;
  rev-parse:--abbrev-ref:HEAD::)
    printf '\342\201\237%s\343\200\200' "$FAKE_CONNECTED_BRANCH"
    if [ "$FAKE_CONNECTED_SCENARIO" = stderr-branch ]; then
      printf 'tainted-child-output' >&2
    fi
    ;;
  status:--porcelain:--untracked-files=all:--ignored=matching:)
    printf '!! .shopify/cache\n'
    if [ "$FAKE_CONNECTED_SCENARIO" = stderr-status ]; then
      printf 'tainted-child-output' >&2
    fi
    ;;
  rev-parse:HEAD:::)
    printf '\n%s\n' "$FAKE_CONNECTED_HEAD"
    printf 'success-stderr-must-be-discarded' >&2
    ;;
  *) exit 91 ;;
esac
"#,
        )
        .expect("write fake Git executable");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Git executable runnable");
        Self {
            bin,
            empty_bin,
            caller_cwd: caller_cwd
                .canonicalize()
                .expect("canonicalize connected caller cwd"),
            project_root,
            connected_root,
            log: temporary.path().join("process.log"),
            result: temporary.path().join("result.txt"),
            _temporary: temporary,
        }
    }

    fn run(&self, scenario: &str) -> Output {
        let path = if scenario == "missing" {
            &self.empty_bin
        } else {
            &self.bin
        };
        let mut command = Command::new(
            std::env::current_exe().expect("resolve connected integration test binary"),
        );
        command
            .arg("connected_process_child_entry")
            .arg("--exact")
            .arg("--nocapture")
            .arg("--test-threads=1")
            .current_dir(&self.caller_cwd)
            .env(CHILD_MODE, CHILD_MODE_VALUE)
            .env("FAKE_CONNECTED_SCENARIO", scenario)
            .env("FAKE_CONNECTED_LOG", &self.log)
            .env("FAKE_CONNECTED_RESULT", &self.result)
            .env("FAKE_CONNECTED_PROJECT_ROOT", &self.project_root)
            .env("FAKE_CONNECTED_URL", URL)
            .env("FAKE_CONNECTED_BRANCH", BRANCH)
            .env("FAKE_CONNECTED_HEAD", HEAD)
            .env(PARENT_SENTINEL, "inherited-parent")
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .expect("start isolated connected process test");
        child
            .stdin
            .take()
            .expect("isolated connected child stdin")
            .write_all(b"caller-stdin-must-not-reach-git\n")
            .expect("write caller stdin sentinel");
        wait_with_timeout(child, Duration::from_secs(5))
    }
}

fn wait_with_timeout(mut child: Child, timeout: Duration) -> Output {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .expect("collect isolated connected process output");
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("isolated connected process test exceeded its test-owned deadline");
            }
        }
    }
}

fn assert_child_success(output: &Output) {
    assert!(
        output.status.success(),
        "isolated connected test failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!contains(&output.stdout, b"tainted-child-output"));
    assert!(!contains(&output.stderr, b"tainted-child-output"));
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn connected_process_child_entry() {
    if std::env::var(CHILD_MODE).as_deref() != Ok(CHILD_MODE_VALUE) {
        return;
    }
    let project_root =
        PathBuf::from(std::env::var_os("FAKE_CONNECTED_PROJECT_ROOT").expect("project root"));
    let scenario = std::env::var("FAKE_CONNECTED_SCENARIO").expect("connected scenario");
    if scenario == "source-cancelled-before" || scenario == "source-cancelled-after" {
        let context = ConnectedProcessContext::caller();
        if scenario == "source-cancelled-before" {
            context.cancel();
        }
        let cancellation = (scenario == "source-cancelled-after").then(|| {
            let context = context.clone();
            let log =
                PathBuf::from(std::env::var_os("FAKE_CONNECTED_LOG").expect("connected log path"));
            thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if fs::read(&log).is_ok_and(|body| contains(&body, b"BEGIN\n")) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                context.cancel();
            })
        });
        let result = SystemConnectedGitRunner.run(ConnectedGitCall {
            root: project_root.clone(),
            arguments: ["rev-parse", "HEAD"].map(Into::into).to_vec(),
            family: ConnectedGitFamily::StdoutOutput,
            context,
        });
        if let Some(cancellation) = cancellation {
            cancellation.join().expect("join source cancellation");
        }
        fs::write(
            std::env::var_os("FAKE_CONNECTED_RESULT").expect("connected result path"),
            format!("{:?}\n", result.expect_err("source command cancellation")),
        )
        .expect("write source cancellation result");
        return;
    }
    let result = inspect_initial_connected(&project_root, Path::new("connected root"), BRANCH);
    let rendered = match result {
        Ok(inspection) => format!(
            "ok\n{}\n{}\n{}\n{}\n",
            inspection.root.display(),
            String::from_utf8_lossy(&inspection.identity.fetch_url),
            inspection
                .identity
                .push_urls
                .iter()
                .map(|value| String::from_utf8_lossy(value))
                .collect::<Vec<_>>()
                .join("\n"),
            inspection.head
        ),
        Err(error) => format!("error\n{:?}\n{}\n", error.exit_code(), error),
    };
    fs::write(
        std::env::var_os("FAKE_CONNECTED_RESULT").expect("connected result path"),
        rendered,
    )
    .expect("write connected process result");
}

#[test]
fn executor_source_context_stops_before_spawn_and_reaps_started_child() {
    for (scenario, expected, expected_calls) in [
        ("source-cancelled-before", "CancelledBeforeSpawn", 0usize),
        ("source-cancelled-after", "Cancelled", 1usize),
    ] {
        let fixture = Fixture::new();
        let output = fixture.run(scenario);
        assert_child_success(&output);
        assert_eq!(
            fs::read_to_string(&fixture.result).expect("read source cancellation result"),
            format!("{expected}\n")
        );
        let calls = fs::read_to_string(&fixture.log)
            .map(|record| record.matches("BEGIN\n").count())
            .unwrap_or_default();
        assert_eq!(calls, expected_calls, "{scenario}");
    }
}

#[test]
fn system_runner_preserves_five_processes_argv_cwd_stdin_env_and_output_family() {
    let fixture = Fixture::new();
    let output = fixture.run("success");
    assert_child_success(&output);
    assert_eq!(
        fs::read_to_string(&fixture.result).expect("read connected process result"),
        format!(
            "ok\n{}\n{URL}\n{URL}\n{HEAD}\n",
            fixture.connected_root.display()
        )
    );
    let record = fs::read_to_string(&fixture.log).expect("read fake Git process log");
    assert_eq!(record.matches("BEGIN\n").count(), 5);
    assert_eq!(record.matches("STDIN\t<eof>\n").count(), 5);
    assert_eq!(record.matches("ENV\tinherited-parent\n").count(), 5);
    assert_eq!(
        record
            .matches(&format!("CWD\t{}\n", fixture.caller_cwd.display()))
            .count(),
        5
    );
    let calls = record
        .split("BEGIN\n")
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .lines()
                .filter_map(|line| line.strip_prefix("ARG\t"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>();
    let root = fixture.connected_root.display();
    assert_eq!(
        calls,
        [
            format!("-C {root} remote get-url origin"),
            format!("-C {root} remote get-url --push --all origin"),
            format!("-C {root} rev-parse --abbrev-ref HEAD"),
            format!("-C {root} status --porcelain --untracked-files=all --ignored=matching"),
            format!("-C {root} rev-parse HEAD"),
        ]
    );
}

#[test]
fn system_runner_closes_start_and_nonzero_without_child_output() {
    for (scenario, expected, calls) in [
        ("missing", "connected-git-start-failed", 0usize),
        ("nonzero", "Git exited with status 23", 1usize),
    ] {
        let fixture = Fixture::new();
        let output = fixture.run(scenario);
        assert_child_success(&output);
        let result = fs::read_to_string(&fixture.result).expect("read connected error result");
        assert!(result.contains(expected), "{scenario}: {result}");
        assert!(!result.contains("tainted-child-output"));
        assert_eq!(
            result.lines().nth(1),
            Some(if calls == 0 { "None" } else { "Some(23)" })
        );
        let observed_calls = fs::read_to_string(&fixture.log)
            .map(|record| record.matches("BEGIN\n").count())
            .unwrap_or_default();
        assert_eq!(observed_calls, calls);
    }
}

#[test]
fn combined_success_stderr_and_held_descendant_pipes_affect_only_the_declared_parser() {
    for (scenario, expected, calls) in [
        ("stderr-fetch", "connected-origin-mismatch", 2usize),
        ("stderr-push", "connected-origin-mismatch", 2usize),
        ("stderr-branch", "connected-branch-mismatch", 3usize),
        ("stderr-status", "connected-root-dirty", 4usize),
        ("held-pipe", "connected-origin-malformed", 1usize),
    ] {
        let fixture = Fixture::new();
        let output = fixture.run(scenario);
        assert_child_success(&output);
        let result = fs::read_to_string(&fixture.result).expect("read connected parser result");
        assert!(result.contains(expected), "{scenario}: {result}");
        assert!(!result.contains("tainted-child-output"));
        assert!(!result.contains("held-pipe-marker"));
        let record = fs::read_to_string(&fixture.log).expect("read connected process log");
        assert_eq!(record.matches("BEGIN\n").count(), calls, "{scenario}");
    }
}
