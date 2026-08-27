#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use shopify_theme_composer::deploy::target::TargetProcessContext;
use shopify_theme_composer::deploy::theme_check::{
    THEME_CHECK_TEXT_OUTPUT_LIMIT, ThemeCheckProcessFailure, run_theme_check_json,
    run_theme_check_text, sample_theme_check_cli_identity,
};

const CHILD_MARKER: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_SYSTEM_CHILD";
const ROOT_ENV: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_SYSTEM_ROOT";
const LOG_ENV: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_SYSTEM_LOG";
const CANCEL_MARKER_ENV: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_CANCEL_MARKER";
const TEXT_CANCEL_MARKER_ENV: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_TEXT_CANCEL_MARKER";
const ALTERNATE_BIN_ENV: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_ALTERNATE_BIN";

fn command(root: &Path, path_label: &str, output: &str) -> Vec<String> {
    [
        "shopify".to_owned(),
        "theme".to_owned(),
        "check".to_owned(),
        "--path".to_owned(),
        root.join(path_label).to_string_lossy().into_owned(),
        "--config".to_owned(),
        root.join("theme-check.yml").to_string_lossy().into_owned(),
        "--fail-level".to_owned(),
        "error".to_owned(),
        "--no-color".to_owned(),
        "--output".to_owned(),
        output.to_owned(),
    ]
    .into_iter()
    .collect()
}

#[test]
fn system_process_child_entry() {
    if std::env::var(CHILD_MARKER).as_deref() != Ok("1") {
        return;
    }
    let root = PathBuf::from(std::env::var_os(ROOT_ENV).expect("child root"));
    let log = PathBuf::from(std::env::var_os(LOG_ENV).expect("child log"));
    let cancel_marker = PathBuf::from(std::env::var_os(CANCEL_MARKER_ENV).expect("cancel marker"));
    let text_cancel_marker =
        PathBuf::from(std::env::var_os(TEXT_CANCEL_MARKER_ENV).expect("text cancel marker"));
    let alternate_bin = PathBuf::from(std::env::var_os(ALTERNATE_BIN_ENV).expect("alternate bin"));
    let context = TargetProcessContext::background();

    let identity_before =
        sample_theme_check_cli_identity(&context, &root).expect("before system identity");
    let original_path = std::env::var_os("PATH").expect("isolated PATH");
    let mut alternate_entries = vec![alternate_bin];
    alternate_entries.extend(std::env::split_paths(&original_path));
    let alternate_path = std::env::join_paths(alternate_entries).expect("alternate PATH");
    // SAFETY: this test body is already isolated in its own child process with
    // `--test-threads=1`; no sibling thread performs executable lookup.
    unsafe {
        std::env::set_var("PATH", alternate_path);
    }

    let text = run_theme_check_text(&context, &root, &command(&root, "theme", "text"))
        .expect("text process contract");
    assert!(text.started);
    assert_eq!(text.failure, None);
    assert_eq!(text.output, b"text-body");

    let json = run_theme_check_json(&context, &root, &command(&root, "theme", "json"))
        .expect("JSON process contract");
    assert!(json.started);
    assert_eq!(json.failure, None);
    assert_eq!(json.output, b"json-body");

    let nonzero = run_theme_check_json(&context, &root, &command(&root, "exit23", "json"))
        .expect("nonzero process observation");
    assert!(nonzero.started);
    assert_eq!(
        nonzero.failure,
        Some(ThemeCheckProcessFailure::Exit(Some(23)))
    );
    assert_eq!(nonzero.output, b"failure-body");

    let large = run_theme_check_json(&context, &root, &command(&root, "large-json", "json"))
        .expect("unbounded JSON capture");
    assert_eq!(large.failure, None);
    assert!(large.output.len() > THEME_CHECK_TEXT_OUTPUT_LIMIT);
    assert_eq!(large.output.first(), Some(&b'\"'));
    assert_eq!(large.output.last(), Some(&b'\"'));

    let text_cancel_context = TargetProcessContext::background();
    let text_cancel_signal = text_cancel_context.clone();
    let text_cancel_marker_wait = text_cancel_marker.clone();
    let text_canceller = std::thread::spawn(move || {
        for _ in 0..400 {
            if text_cancel_marker_wait.exists() {
                text_cancel_signal.cancel();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("fake text child did not start");
    });
    let cancelled_text = run_theme_check_text(
        &text_cancel_context,
        &root,
        &command(&root, "cancel-text", "text"),
    )
    .expect("post-spawn text cancellation");
    text_canceller.join().expect("text canceller");
    assert!(cancelled_text.started);
    assert_eq!(
        cancelled_text.failure,
        Some(ThemeCheckProcessFailure::Cancelled)
    );

    let cancelled_before = TargetProcessContext::background();
    cancelled_before.cancel();
    let cancelled = run_theme_check_json(
        &cancelled_before,
        &root,
        &command(&root, "must-not-start", "json"),
    )
    .expect("pre-spawn cancellation");
    assert!(!cancelled.started);
    assert_eq!(cancelled.failure, Some(ThemeCheckProcessFailure::Cancelled));

    let cancel_context = TargetProcessContext::background();
    let cancel_signal = cancel_context.clone();
    let cancel_marker_wait = cancel_marker.clone();
    let canceller = std::thread::spawn(move || {
        for _ in 0..400 {
            if cancel_marker_wait.exists() {
                cancel_signal.cancel();
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("fake JSON child did not start");
    });
    let cancelled = run_theme_check_json(&cancel_context, &root, &command(&root, "cancel", "json"))
        .expect("post-spawn cancellation");
    canceller.join().expect("canceller");
    assert!(cancelled.started);
    assert_eq!(cancelled.failure, Some(ThemeCheckProcessFailure::Cancelled));

    // SAFETY: same isolated child invariant; restore the sampled PATH before
    // the after identity and before this test returns.
    unsafe {
        std::env::set_var("PATH", original_path);
    }
    let identity = sample_theme_check_cli_identity(&context, &root).expect("after system identity");
    assert_eq!(identity, identity_before);
    assert_eq!(
        identity.executable_path,
        root.join("bin/shopify-real")
            .canonicalize()
            .expect("resolved fake")
    );
    assert_eq!(identity.executable_sha256.len(), 64);
    assert!(!format!("{identity:?}").contains("credential-sentinel-version"));

    let calls = fs::read_to_string(log).expect("fake call log");
    assert_eq!(
        calls.matches("CALL\n").count(),
        8,
        "neutral fake call log={calls:?}"
    );
    let physical_root = root.canonicalize().expect("physical project root");
    assert_eq!(
        calls
            .matches(&format!("CWD\t{}\n", physical_root.display()))
            .count(),
        8
    );
    assert_eq!(
        calls
            .matches("AGENT_IDS\ts:shopify-theme-composer|r:deploy-execution\n")
            .count(),
        8
    );
    assert_eq!(
        calls
            .matches("AGENT_INFO\tn:shopify-theme-composer|v:0.1.0|p:none|m:none\n")
            .count(),
        8
    );
    assert!(calls.contains("KIND\ttext\nEXECUTABLE\talternate\nTTY\t111\nSIZE\t40 240\n"));
    assert!(calls.contains("KIND\tjson\nEXECUTABLE\talternate\nTTY\t000\nSTDIN\teof\n"));
    assert!(calls.contains("KIND\tversion\nEXECUTABLE\tprimary\nTTY\t000\nSTDIN\teof\n"));
    assert_eq!(calls.matches("EXECUTABLE\tprimary\n").count(), 2);
    assert_eq!(calls.matches("EXECUTABLE\talternate\n").count(), 6);
    assert!(!calls.contains("must-not-start"));
}

#[test]
fn system_text_json_version_use_literal_fake_shopify_with_exact_process_boundaries() {
    let fixture = tempfile::tempdir().expect("fixture root");
    let root = fixture.path();
    let bin = root.join("bin");
    let alternate_bin = root.join("alternate-bin");
    fs::create_dir(&bin).expect("create bin");
    fs::create_dir(&alternate_bin).expect("create alternate bin");
    fs::write(root.join("theme-check.yml"), b"root: .\n").expect("write config");
    let log = root.join("calls.log");
    let cancel_marker = root.join("cancel-started");
    let text_cancel_marker = root.join("text-cancel-started");
    let real = bin.join("shopify-real");
    let script = r#"#!/bin/sh
last=""
for argument in "$@"; do last="$argument"; done
kind="$last"
if [ "$1" = "version" ]; then kind="version"; fi
tty_state=""
if [ -t 0 ]; then tty_state="${tty_state}1"; else tty_state="${tty_state}0"; fi
if [ -t 1 ]; then tty_state="${tty_state}1"; else tty_state="${tty_state}0"; fi
if [ -t 2 ]; then tty_state="${tty_state}1"; else tty_state="${tty_state}0"; fi
size=""
stdin_state=""
if [ "$kind" = "text" ]; then
  size="$(stty size)"
else
  if IFS= read -r ignored; then stdin_state="data"; else stdin_state="eof"; fi
fi
{
  printf 'CALL\n'
  printf 'CWD\t%s\n' "$(pwd -P)"
  printf 'KIND\t%s\n' "$kind"
  printf 'EXECUTABLE\tEXECUTABLE_ID\n'
  printf 'TTY\t%s\n' "$tty_state"
  if [ "$kind" = "text" ]; then
    printf 'SIZE\t%s\n' "$size"
  else
    printf 'STDIN\t%s\n' "$stdin_state"
  fi
  printf 'AGENT_INFO\t%s\n' "$SHOPIFY_CLI_AGENT_INFO"
  printf 'AGENT_IDS\t%s\n' "$SHOPIFY_CLI_AGENT_IDS"
  for argument in "$@"; do printf 'ARG\t%s\n' "$argument"; done
} >> "$SHOPIFY_THEME_COMPOSER_THEME_CHECK_SYSTEM_LOG"
case "$*" in
  *exit23*) printf 'failure-body'; exit 23 ;;
  *large-json*) printf '"'; dd if=/dev/zero bs=1048576 count=64 2>/dev/null | tr '\000' 'j'; printf '"'; exit 0 ;;
  *cancel-text*) : > "$SHOPIFY_THEME_COMPOSER_THEME_CHECK_TEXT_CANCEL_MARKER"; while :; do :; done ;;
  *cancel*) : > "$SHOPIFY_THEME_COMPOSER_THEME_CHECK_CANCEL_MARKER"; while :; do :; done ;;
esac
if [ "$kind" = "text" ]; then
  printf 'text-body'
elif [ "$kind" = "json" ]; then
  printf 'json-body'
else
  printf ' credential-sentinel-version '
fi
"#;
    fs::write(&real, script.replace("EXECUTABLE_ID", "primary")).expect("write fake Shopify");
    fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).expect("make executable");
    std::os::unix::fs::symlink("shopify-real", bin.join("shopify"))
        .expect("create executable symlink");
    let alternate = alternate_bin.join("shopify");
    fs::write(&alternate, script.replace("EXECUTABLE_ID", "alternate"))
        .expect("write alternate fake Shopify");
    fs::set_permissions(&alternate, fs::Permissions::from_mode(0o755))
        .expect("make alternate executable");

    let inherited_path = std::env::var_os("PATH").unwrap_or_default();
    let mut path_entries = vec![bin.clone()];
    path_entries.extend(std::env::split_paths(&inherited_path));
    let path = std::env::join_paths(path_entries).expect("compose PATH");
    let output = Command::new(std::env::current_exe().expect("current test executable"))
        .arg("--exact")
        .arg("system_process_child_entry")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(CHILD_MARKER, "1")
        .env(ROOT_ENV, root)
        .env(LOG_ENV, &log)
        .env(CANCEL_MARKER_ENV, &cancel_marker)
        .env(TEXT_CANCEL_MARKER_ENV, &text_cancel_marker)
        .env(ALTERNATE_BIN_ENV, &alternate_bin)
        .env("PATH", path)
        .output()
        .expect("run isolated system child");
    assert!(
        output.status.success(),
        "isolated child failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}
