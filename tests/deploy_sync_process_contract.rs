#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use shopify_theme_composer::deploy::connected::SystemConnectedGitRunner;
use shopify_theme_composer::deploy::sync::{
    SyncGitCall, SyncGitEnvironment, SyncGitFamily, SyncGitRunner, SyncProcessError,
};

const PROBE_ENV: &str = "SHOPIFY_THEME_COMPOSER_SYNC_PROCESS_PROBE";

fn write_fake_git(root: &Path) -> std::path::PathBuf {
    let executable = root.join("git");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
{
  printf 'ARGV'
  for argument in "$@"; do
    printf '\t%s' "$argument"
  done
  printf '\nENV\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    "$GIT_TERMINAL_PROMPT" "$GCM_INTERACTIVE" "$GIT_ASKPASS" \
    "$SSH_ASKPASS" "$SSH_ASKPASS_REQUIRE" "$GIT_SSH_COMMAND" \
    "$GIT_MERGE_AUTOEDIT" "$GIT_EDITOR" "$GIT_SEQUENCE_EDITOR"
} > "$SHOPIFY_THEME_COMPOSER_SYNC_RECORD"
if [ "$SHOPIFY_THEME_COMPOSER_SYNC_SCENARIO" = timeout ]; then
  sleep 5
fi
printf 'synthetic-stdout'
printf 'synthetic-stderr' >&2
"#,
    )
    .expect("write fake Git");
    let mut permissions = std::fs::metadata(&executable)
        .expect("fake Git metadata")
        .permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&executable, permissions).expect("make fake Git executable");
    executable
}

fn run_probe(scenario: &str) -> (String, std::process::Output) {
    let fixture = tempfile::tempdir().expect("create fake Git fixture");
    let fake_git = write_fake_git(fixture.path());
    let record = fixture.path().join("record");
    let output = Command::new(std::env::current_exe().expect("current test binary"))
        .arg("--exact")
        .arg("system_sync_runner_probe")
        .arg("--nocapture")
        .env_clear()
        .env("PATH", fixture.path())
        .env(PROBE_ENV, "1")
        .env("SHOPIFY_THEME_COMPOSER_SYNC_SCENARIO", scenario)
        .env("SHOPIFY_THEME_COMPOSER_SYNC_RECORD", &record)
        .env("SHOPIFY_THEME_COMPOSER_SYNC_FAKE_GIT", fake_git)
        .env("GIT_ASKPASS", "/synthetic/git-askpass")
        .env("SSH_ASKPASS", "/synthetic/ssh-askpass")
        .env(
            "GIT_SSH_COMMAND",
            "ssh -F /synthetic/ssh-config -o BatchMode = yes",
        )
        .env("GIT_MERGE_AUTOEDIT", "inherited")
        .env("GIT_EDITOR", "inherited")
        .env("GIT_SEQUENCE_EDITOR", "inherited")
        .output()
        .expect("run isolated sync process probe");
    let recorded = std::fs::read_to_string(record).unwrap_or_default();
    (recorded, output)
}

#[test]
fn system_sync_runner_probe() {
    if std::env::var_os(PROBE_ENV).is_none() {
        return;
    }
    let scenario = std::env::var("SHOPIFY_THEME_COMPOSER_SYNC_SCENARIO").expect("probe scenario");
    let family = if scenario == "stdout-only" {
        SyncGitFamily::StdoutOutput
    } else {
        SyncGitFamily::CombinedOutput
    };
    let environment = if scenario == "parent" {
        SyncGitEnvironment::Parent
    } else {
        SyncGitEnvironment::NonInteractiveMerge
    };
    let timeout = (scenario == "timeout").then_some(Duration::from_millis(50));
    let wait_delay = timeout.map(|_| Duration::from_millis(250));
    let call = SyncGitCall {
        root: "/synthetic/root with spaces".into(),
        arguments: vec![
            OsString::from("pull"),
            OsString::from("literal;touch-never-runs"),
        ],
        family,
        environment,
        timeout,
        wait_delay,
    };
    let started = Instant::now();
    let result = SyncGitRunner::run(&mut SystemConnectedGitRunner, call);
    if scenario == "timeout" {
        assert_eq!(result.error, Some(SyncProcessError::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(2));
        return;
    }
    assert_eq!(result.error, None);
    let output = String::from_utf8(result.output).expect("synthetic UTF-8 output");
    if family == SyncGitFamily::StdoutOutput {
        assert_eq!(output, "synthetic-stdout");
    } else {
        assert_eq!(output, "synthetic-stdoutsynthetic-stderr");
    }
}

#[test]
fn system_runner_uses_structured_argv_and_exact_noninteractive_merge_environment() {
    let (recorded, output) = run_probe("combined");
    assert!(
        output.status.success(),
        "probe failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        recorded,
        "ARGV\t-C\t/synthetic/root with spaces\tpull\tliteral;touch-never-runs\n\
         ENV\t0\tnever\t/synthetic/git-askpass\t/synthetic/ssh-askpass\tforce\tssh -F /synthetic/ssh-config -o BatchMode = no\tno\ttrue\ttrue\n"
    );
}

#[test]
fn system_runner_stdout_family_discards_stderr() {
    let (_, output) = run_probe("stdout-only");
    assert!(
        output.status.success(),
        "probe failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn system_runner_enforces_bounded_timeout_without_waiting_for_fake_child_sleep() {
    let (_, output) = run_probe("timeout");
    assert!(
        output.status.success(),
        "probe failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
