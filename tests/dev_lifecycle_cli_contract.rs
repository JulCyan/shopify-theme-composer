#![cfg(unix)]

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::os::unix::fs::PermissionsExt as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");

struct ReapedCliChild {
    child: Option<Child>,
}

impl ReapedCliChild {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("direct fake child is owned")
    }

    fn pid(&self) -> rustix::process::Pid {
        rustix::process::Pid::from_child(self.child.as_ref().expect("direct fake child is owned"))
    }

    fn wait_with_output(mut self) -> std::io::Result<Output> {
        self.child
            .take()
            .expect("normal wait owns direct fake child")
            .wait_with_output()
    }
}

impl Drop for ReapedCliChild {
    fn drop(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };

        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    let _ = child.wait();
                    return;
                }
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                Ok(None) | Err(_) => break,
            }
        }

        let _ = child.kill();
        let _ = child.wait();
    }
}

fn assert_direct_child_was_reaped(pid: rustix::process::Pid) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::NOHANG) {
            Err(error) if error == rustix::io::Errno::CHILD => return,
            Ok(Some((_pid, status))) => {
                panic!("panic observer, not the owner, reaped direct child {pid:?}: {status:?}")
            }
            Ok(None) => {
                assert!(
                    Instant::now() < deadline,
                    "direct child {pid:?} remained live after panic teardown"
                );
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("query direct child {pid:?} after panic teardown: {error}"),
        }
    }
}

struct DevReleaseGuard {
    stdin: Option<ChildStdin>,
}

impl DevReleaseGuard {
    fn new(stdin: ChildStdin) -> Self {
        Self { stdin: Some(stdin) }
    }

    fn release(&mut self) {
        let mut stdin = self.stdin.take().expect("fake dev release is single-use");
        stdin.write_all(b"release\n").expect("release fake dev");
        stdin.flush().expect("flush fake dev release");
    }
}

impl Drop for DevReleaseGuard {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"release after test failure\n");
            let _ = stdin.flush();
        }
    }
}

struct LiveProjectFixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    dev_started: PathBuf,
    list_started: PathBuf,
}

impl LiveProjectFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create live CLI fixture");
        let root = temp.path().join("project");
        fs::create_dir(&root).expect("create project root");
        let root = root.canonicalize().expect("canonical project root");
        write(
            &root,
            "src/config/settings_schema.json",
            br#"[{"name":"theme_info","theme_name":"Synthetic Theme","theme_author":"Synthetic Author","theme_version":"1.0.0"}]"#,
        );
        write(&root, "src/layout/theme.liquid", b"managed-theme\n");
        write(
            &root,
            "stores/alpha-store/templates/product.json",
            br#"{"store":"alpha"}"#,
        );
        write(
            &root,
            "overlays/manifest.json",
            br#"{"version":2,"id":"synthetic-runtime","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
        );
        write(
            &root,
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        write(
            &root,
            "stores-config.yaml",
            br#"meta:
  version: 1
defaults:
  sourcePath: src
  runtimePath: .runtime/shopify
  distPath: dist
stores:
  - id: alpha-store
    label: Alpha Store
    shopifyStore: example.myshopify.com
    enabled: true
    golden: true
    overlayPath: stores/alpha-store
    rolloutStatus: baseline-imported
"#,
        );
        let initialized = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&root)
            .status()
            .expect("launch local git init");
        assert!(initialized.success());

        let bin = temp.path().join("bin");
        fs::create_dir(&bin).expect("create fake executable directory");
        let executable = bin.join("shopify");
        fs::write(
            &executable,
            r#"#!/bin/sh
family="$2"
{
  printf 'CALL\t%s\n' "$family"
  printf 'CWD\t%s\n' "$PWD"
  for argument in "$@"; do printf 'ARG\t%s\n' "$argument"; done
  printf 'ENV\t%s\t%s\n' "$SHOPIFY_CLI_AGENT_INFO" "$SHOPIFY_CLI_AGENT_IDS"
} >> "$FAKE_SHOPIFY_LOG"

case "$family" in
  pull)
    runtime=""
    previous=""
    for argument in "$@"; do
      if [ "$previous" = "--path" ]; then runtime="$argument"; fi
      previous="$argument"
    done
    if [ ! -d "$runtime" ] || [ -L "$runtime" ]; then exit 73; fi
    if [ -n "$(/usr/bin/find "$runtime" -mindepth 1 -maxdepth 1 -print -quit)" ]; then exit 74; fi
    printf 'fake-pull-stdout\n'
    printf 'fake-pull-stderr\n' >&2
    if [ "$FAKE_SHOPIFY_SCENARIO" = "pull-noop" ]; then exit 0; fi
    /bin/mkdir "$runtime/assets"
    printf 'pulled-partial\n' > "$runtime/assets/pulled.txt"
    if [ "$FAKE_SHOPIFY_SCENARIO" = "pull-fail-17" ]; then exit 17; fi
    exit 0
    ;;
  list)
    printf 'fake-list-stderr\n' >&2
    if [ "$FAKE_SHOPIFY_SCENARIO" = "initial-unsafe-wait" ]; then
      : > "$FAKE_LIST_STARTED"
      IFS= read -r _
    fi
    if [ "$FAKE_SHOPIFY_SCENARIO" = "list-fail-18" ]; then
      printf 'list-captured-hidden'
      exit 18
    fi
    if [ "$FAKE_SHOPIFY_SCENARIO" = "zero-development-real-cli" ]; then
      for argument in "$@"; do
        case "$argument" in
          --role|--name)
            printf 'no themes match the filtered Development lookup\n' >&2
            exit 1
            ;;
        esac
      done
      printf '[{"createdAtRuntime":"2026-01-01T00:00:00Z","id":"100001","name":"Synthetic Live","processing":false,"role":"live"},{"createdAtRuntime":"2026-01-01T00:00:00Z","id":"100002","name":"Synthetic Draft","processing":false,"role":"unpublished"}]'
      exit 0
    fi
    if [ "$FAKE_SHOPIFY_SCENARIO" = "unique-absent" ]; then
      printf '[]'
    else
      printf '[{"id":"004242","name":"Development (012345-alpha-host)","role":"development","captured_marker":"list-captured-hidden"}]'
    fi
    exit 0
    ;;
  push)
    printf 'fake-push-stderr\n' >&2
    printf '{"theme":{"id":424242,"role":"development","captured_marker":"push-captured-hidden"}}'
    if [ "$FAKE_SHOPIFY_SCENARIO" = "unique-absent" ]; then exit 19; fi
    exit 0
    ;;
  dev)
    printf 'fake-dev-stdout\n'
    printf 'fake-dev-stderr\n' >&2
    if [ "$FAKE_SHOPIFY_SCENARIO" = "watch-wait" ]; then
      : > "$FAKE_DEV_STARTED"
      IFS= read -r _
    fi
    if [ "$FAKE_SHOPIFY_SCENARIO" = "dev-exit-23" ]; then exit 23; fi
    exit 0
    ;;
  delete)
    printf 'automatic delete is forbidden\n' >&2
    exit 91
    ;;
esac
exit 92
"#,
        )
        .expect("write fake Shopify executable");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake executable runnable");

        let dev_started = temp.path().join("fake-dev-started");
        let list_started = temp.path().join("fake-list-started");
        Self {
            root,
            bin,
            log: temp.path().join("shopify.log"),
            dev_started,
            list_started,
            _temp: temp,
        }
    }

    fn run(&self, scenario: &str, extra: &[String]) -> Output {
        self.command(scenario, extra)
            .output()
            .expect("run live CLI")
    }

    fn spawn(&self, scenario: &str, extra: &[String]) -> Child {
        let mut command = self.command(scenario, extra);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn live CLI")
    }

    fn command(&self, scenario: &str, extra: &[String]) -> Command {
        let mut command = Command::new(BINARY);
        command
            .args(["dev", "--root"])
            .arg(&self.root)
            .args(["--store", "alpha-store"])
            .args(extra)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.bin.display()),
            )
            .env("FAKE_SHOPIFY_LOG", &self.log)
            .env("FAKE_SHOPIFY_SCENARIO", scenario)
            .env("FAKE_DEV_STARTED", &self.dev_started)
            .env("FAKE_LIST_STARTED", &self.list_started)
            .env("SHOPIFY_CLI_AGENT_INFO", "poison-info")
            .env("SHOPIFY_CLI_AGENT_IDS", "poison-ids");
        command
    }

    fn wait_for_dev_start(&self, child: &mut Child) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.dev_started.is_file() {
            assert_eq!(
                child.try_wait().expect("query live CLI before dev release"),
                None,
                "live CLI exited before fake dev reached its release gate"
            );
            assert!(
                Instant::now() < deadline,
                "fake dev did not reach its release gate"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_list_start(&self, child: &mut Child) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.list_started.is_file() {
            assert_eq!(
                child
                    .try_wait()
                    .expect("query live CLI before list release"),
                None,
                "live CLI exited before fake list reached its release gate"
            );
            assert!(
                Instant::now() < deadline,
                "fake list did not reach its release gate"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn runtime(&self) -> PathBuf {
        self.root.join(".runtime/shopify/alpha-store")
    }

    fn state_path(&self) -> PathBuf {
        self.root.join(".runtime/shopify/worktree-dev.json")
    }

    fn selected_port(&self) -> u16 {
        let state: serde_json::Value = serde_json::from_slice(
            &fs::read(self.state_path()).expect("read worktree state for selected port"),
        )
        .expect("parse worktree state for selected port");
        state["ports"]["alpha-store"]
            .as_u64()
            .and_then(|port| u16::try_from(port).ok())
            .expect("selected worktree port")
    }

    fn seed_state(&self) {
        write(
            &self.root,
            ".runtime/shopify/worktree-dev.json",
            b"{\n  \"version\": 2,\n  \"id\": \"0123456789abcdef0123456789abcdef\",\n  \"development_context\": \"Development (012345-alpha-host)\"\n}\n",
        );
    }

    fn install_existing_runtime(&self) {
        write(&self.runtime(), "assets/unmanaged.txt", b"unmanaged\n");
    }

    fn remove_shopify_executable(&self) {
        fs::remove_file(self.bin.join("shopify")).expect("remove fixture Shopify executable");
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture parent");
    fs::write(path, bytes).expect("write fixture path");
}

fn expected_info() -> String {
    format!(
        "n:shopify-theme-composer|v:{}|p:none|m:none",
        env!("CARGO_PKG_VERSION")
    )
}

fn expected_call(root: &Path, family: &str, args: &[String], agent_ids: &str) -> String {
    let mut expected = format!("CALL\t{family}\nCWD\t{}\n", root.display());
    for argument in args {
        expected.push_str(&format!("ARG\t{argument}\n"));
    }
    expected.push_str(&format!("ENV\t{}\t{agent_ids}\n", expected_info()));
    expected
}

fn unique_arguments(port: u16, watch: bool) -> Vec<String> {
    vec![
        "--worktree-dev".to_owned(),
        "--port".to_owned(),
        port.to_string(),
        format!("--watch={watch}"),
    ]
}

#[test]
fn existing_unique_context_lists_then_devs_with_appended_id_and_exact_manual_output() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    fixture.seed_state();

    let output = fixture.run("unique-existing", &unique_arguments(0, false));

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stdout.contains("resolving isolated Development theme: context=Development (012345-alpha-host) bootstrap_write=if-missing publish=false\n"));
    assert!(stdout.contains(
        "development theme resolved: id=004242 context=Development (012345-alpha-host)\n"
    ));
    assert!(stdout.contains(
        "development themes: shopify theme list --store example.myshopify.com --json --no-color\n"
    ));
    assert!(stdout.contains("cleanup is manual; stopping dev does not delete the theme: shopify theme delete --store example.myshopify.com --theme 004242\n"));
    assert!(stdout.ends_with("fake-dev-stdout\n"));
    assert!(!stdout.contains("list-captured-hidden"));
    assert!(!stdout.contains("push-captured-hidden"));
    assert!(stderr.contains("fake-list-stderr\n"));
    assert!(stderr.contains("fake-dev-stderr\n"));

    let runtime = fixture.runtime().display().to_string();
    let environment = "dev-alpha-store-wt-0123456789ab".to_owned();
    let port = fixture.selected_port();
    let expected = expected_call(
        &fixture.root,
        "list",
        &[
            "theme".into(),
            "list".into(),
            "--store".into(),
            "example.myshopify.com".into(),
            "--json".into(),
            "--no-color".into(),
        ],
        "s:shopify-theme-composer|r:dev-hot-reload",
    ) + &expected_call(
        &fixture.root,
        "dev",
        &[
            "theme".into(),
            "dev".into(),
            "--environment".into(),
            environment,
            "--path".into(),
            runtime,
            "--nodelete".into(),
            "--theme-editor-sync".into(),
            "--port".into(),
            port.to_string(),
            "--live-reload".into(),
            "hot-reload".into(),
            "--no-color".into(),
            "--theme".into(),
            "004242".into(),
        ],
        "s:shopify-theme-composer|r:dev-hot-reload",
    );
    assert_eq!(fixture.log(), expected);
    assert!(fixture.state_path().is_file());
}

#[test]
fn absent_unique_context_pushes_once_and_accepts_valid_allocation_from_nonzero_push() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    fixture.seed_state();

    let output = fixture.run("unique-absent", &unique_arguments(0, false));

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("development theme resolved: id=424242"));
    assert!(!stdout.contains("push-captured-hidden"));
    let log = fixture.log();
    let families = log
        .lines()
        .filter_map(|line| line.strip_prefix("CALL\t"))
        .collect::<Vec<_>>();
    assert_eq!(families, ["list", "push", "dev"]);
    assert_eq!(log.matches("CALL\tpush\n").count(), 1);
    assert!(!log.contains("CALL\tdelete\n"));
}

#[test]
fn zero_development_collection_lists_all_themes_then_bootstraps_once() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    fixture.seed_state();

    let output = fixture.run("zero-development-real-cli", &unique_arguments(0, false));

    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8(output.stdout)
            .expect("UTF-8 stdout")
            .contains("development theme resolved: id=424242")
    );
    let log = fixture.log();
    assert_eq!(
        log.lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["list", "push", "dev"]
    );
    assert_eq!(log.matches("CALL\tpush\n").count(), 1);
    assert!(!log.contains("CALL\tdelete\n"));
}

#[test]
fn lookup_failure_retains_state_prints_manual_placeholder_and_never_devs() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    fixture.seed_state();

    let output = fixture.run("list-fail-18", &unique_arguments(0, false));

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("resolving isolated Development theme:"));
    assert!(!stdout.contains("list-captured-hidden"));
    assert!(stderr.contains("development-theme-list-failed"));
    assert!(stderr.contains("local worktree state was retained"));
    assert!(stderr.contains("shopify theme list --store example.myshopify.com --json --no-color"));
    assert!(
        stderr.contains("shopify theme delete --store example.myshopify.com --theme <theme-id>")
    );
    assert_eq!(
        fixture
            .log()
            .lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["list"]
    );
    assert!(fixture.state_path().is_file());
}

#[test]
fn watch_true_allocates_after_local_declaration_starts_child_and_ignores_legacy_sentinel() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    let legacy = fixture.root.join(".shopify/dev-context.json");
    write(
        &fixture.root,
        ".shopify/dev-context.json",
        b"corrupt legacy sentinel\n",
    );
    let output = fixture.run("unique-absent", &unique_arguments(0, true));

    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("runtime_json_sync=true\n"));
    assert!(stdout.contains("development theme resolved: id=424242"));
    assert!(stderr.contains("fake-list-stderr\n"));
    assert!(stderr.contains("fake-push-stderr\n"));
    assert!(stderr.contains("fake-dev-stderr\n"));
    assert_eq!(
        fixture
            .log()
            .lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["list", "push", "dev"]
    );
    assert_eq!(fs::read(&legacy).unwrap(), b"corrupt legacy sentinel\n");
    assert!(fixture.state_path().is_file());
    assert!(fixture.root.join("shopify.theme.toml").is_file());
}

#[test]
fn initial_unsafe_runtime_after_allocation_fails_readiness_with_zero_dev_child() {
    use std::os::unix::fs::symlink;

    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    fixture.seed_state();
    let mut child =
        ReapedCliChild::new(fixture.spawn("initial-unsafe-wait", &unique_arguments(0, true)));
    let mut release =
        DevReleaseGuard::new(child.child_mut().stdin.take().expect("piped CLI stdin"));
    fixture.wait_for_list_start(child.child_mut());

    let external = fixture.root.join("synthetic-initial-unsafe.json");
    fs::write(&external, br#"{"external":true}"#).expect("write external sentinel");
    let unsafe_runtime = fixture.runtime().join("templates/unsafe.json");
    symlink(&external, &unsafe_runtime).expect("install pre-readiness runtime symlink");
    release.release();
    let output = child.wait_with_output().expect("wait and reap CLI process");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stdout.contains("runtime_json_sync=true\n"), "{stdout}");
    assert!(
        stdout.contains("development theme resolved: id=004242"),
        "{stdout}"
    );
    assert!(
        stderr.contains("dev-watch-runtime-capture-unsafe")
            && stderr.contains("templates/unsafe.json"),
        "{stderr}"
    );
    assert_eq!(
        fixture
            .log()
            .lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["list"],
        "readiness failure must stop before the direct dev child"
    );
    assert!(fixture.state_path().is_file());
    assert!(fixture.root.join("shopify.theme.toml").is_file());
    assert_eq!(fs::read(&external).unwrap(), br#"{"external":true}"#);
}

#[test]
fn after_ready_unsafe_runtime_capture_is_recoverable_and_direct_child_is_reaped() {
    use std::os::unix::fs::symlink;

    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    let arguments = vec![
        "--theme".to_owned(),
        "explicit-theme".to_owned(),
        "--port".to_owned(),
        "0".to_owned(),
        "--watch=true".to_owned(),
        "--watch-interval".to_owned(),
        "20ms".to_owned(),
        "--watch-debounce".to_owned(),
        "20ms".to_owned(),
    ];
    let mut child = ReapedCliChild::new(fixture.spawn("watch-wait", &arguments));
    let mut release =
        DevReleaseGuard::new(child.child_mut().stdin.take().expect("piped CLI stdin"));
    let stderr = child.child_mut().stderr.take().expect("piped CLI stderr");
    let (stderr_lines, observed_lines) = mpsc::channel();
    let stderr_reader = thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            if stderr_lines
                .send(line.expect("read fake CLI stderr"))
                .is_err()
            {
                break;
            }
        }
    });
    fixture.wait_for_dev_start(child.child_mut());

    let external = fixture.root.join("synthetic-unsafe.json");
    fs::write(&external, br#"{"external":true}"#).expect("write external sentinel");
    let unsafe_runtime = fixture.runtime().join("templates/unsafe.json");
    symlink(&external, &unsafe_runtime).expect("install after-ready runtime symlink");
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut stderr = Vec::new();
    let mut observed_error = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Ok(line) = observed_lines.recv_timeout(remaining) else {
            break;
        };
        observed_error =
            line.contains("watch: rebuild failed:") && line.contains("templates/unsafe.json");
        stderr.push(line);
        if observed_error {
            break;
        }
    }
    assert_eq!(
        child.child_mut().try_wait().expect("query running CLI"),
        None,
        "recoverable watcher capture error must not terminate the direct child"
    );

    release.release();
    let output = child.wait_with_output().expect("wait and reap CLI process");
    stderr_reader.join().expect("join CLI stderr reader");
    stderr.extend(observed_lines.try_iter());
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert!(
        observed_error && stderr.iter().any(|line| line == "fake-dev-stderr"),
        "stdout={stdout:?} stderr={stderr:?}"
    );
    assert_eq!(
        fixture
            .log()
            .lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["dev"]
    );
    assert_eq!(fs::read(&external).unwrap(), br#"{"external":true}"#);
    assert!(
        !fixture
            .root
            .join("stores/alpha-store/templates/unsafe.json")
            .exists()
    );
}

#[test]
fn panic_before_explicit_wait_releases_and_reaps_the_owned_direct_child() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    let arguments = vec![
        "--theme".to_owned(),
        "explicit-theme".to_owned(),
        "--port".to_owned(),
        "0".to_owned(),
        "--watch=true".to_owned(),
        "--watch-interval".to_owned(),
        "20ms".to_owned(),
        "--watch-debounce".to_owned(),
        "20ms".to_owned(),
    ];
    let mut direct_pid = None;

    let unwind = catch_unwind(AssertUnwindSafe(|| {
        let mut child = ReapedCliChild::new(fixture.spawn("watch-wait", &arguments));
        direct_pid = Some(child.pid());
        let _release =
            DevReleaseGuard::new(child.child_mut().stdin.take().expect("piped CLI stdin"));
        fixture.wait_for_dev_start(child.child_mut());
        panic!("synthetic panic before the normal wait_with_output path");
    }));

    assert!(unwind.is_err(), "synthetic panic must be observed");
    assert_direct_child_was_reaped(direct_pid.expect("record direct child PID before panic"));
}

#[test]
fn missing_runtime_pull_success_then_default_watch_allocates_and_runs_child() {
    let fixture = LiveProjectFixture::new();
    fixture.seed_state();

    let output = fixture.run(
        "pull-success",
        &[
            "--worktree-dev".to_owned(),
            "--port".to_owned(),
            "0".to_owned(),
        ],
    );

    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    let hydration = stdout
        .find("runtime hydration:")
        .expect("hydration declaration");
    let pull = stdout
        .find("fake-pull-stdout\n")
        .expect("inherited pull stdout");
    let plan = stdout
        .find("dev plan for alpha-store:")
        .expect("final plan declaration");
    let target = stdout
        .find("dev target: store=alpha-store")
        .expect("final target declaration");
    assert!(hydration < pull && pull < plan && plan < target, "{stdout}");
    let resolving = stdout
        .find("resolving isolated Development theme:")
        .expect("allocation declaration");
    assert!(target < resolving, "{stdout}");
    assert!(stderr.contains("fake-pull-stderr\n"));
    assert!(stderr.contains("fake-list-stderr\n"));
    assert!(!stderr.contains("fake-push-stderr"));
    assert!(stderr.contains("fake-dev-stderr\n"));

    let log = fixture.log();
    let families = log
        .lines()
        .filter_map(|line| line.strip_prefix("CALL\t"))
        .collect::<Vec<_>>();
    assert_eq!(families, ["pull", "list", "dev"]);
    assert!(!families.contains(&"delete"));
    assert!(fixture.runtime().join("assets/pulled.txt").is_file());
    assert!(fixture.runtime().join("layout/theme.liquid").is_file());
    assert!(fixture.root.join("shopify.theme.toml").is_file());
    assert!(fixture.state_path().is_file());
}

#[test]
fn unavailable_unique_port_retains_state_and_stops_before_every_remote_family() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();
    fixture.seed_state();
    let state_before = fs::read(fixture.state_path()).expect("read seeded state");
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("occupy explicit test port");
    let port = listener.local_addr().unwrap().port();

    let output = fixture.run("must-not-run", &unique_arguments(port, false));

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("dev-worktree-port-unavailable")
    );
    assert!(!fixture.log.exists());
    assert_eq!(fs::read(fixture.state_path()).unwrap(), state_before);
    assert!(!fixture.root.join("shopify.theme.toml").exists());
}

#[test]
fn normal_explicit_child_exit_is_preserved_and_theme_pair_stays_before_path() {
    let fixture = LiveProjectFixture::new();
    fixture.install_existing_runtime();

    let output = fixture.run(
        "dev-exit-23",
        &[
            "--theme".to_owned(),
            "explicit-theme".to_owned(),
            "--watch=false".to_owned(),
        ],
    );

    assert_eq!(output.status.code(), Some(23));
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .ends_with("fake-dev-stdout\n")
    );
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("dev-shopify-exited")
    );
    let log = fixture.log();
    let arguments = log
        .lines()
        .filter_map(|line| line.strip_prefix("ARG\t"))
        .collect::<Vec<_>>();
    assert_eq!(
        arguments,
        [
            "theme",
            "dev",
            "--environment",
            "dev-alpha-store",
            "--theme",
            "explicit-theme",
            "--path",
            fixture.runtime().to_str().unwrap(),
            "--nodelete",
            "--theme-editor-sync",
            "--port",
            "9292",
            "--live-reload",
            "hot-reload",
            "--no-color",
        ]
    );
}

#[test]
fn missing_runtime_pull_success_continues_but_positive_failure_retains_partial_tree() {
    let success = LiveProjectFixture::new();
    let success_output = success.run("pull-success", &["--watch=false".to_owned()]);
    assert_eq!(success_output.status.code(), Some(0));
    let success_stdout = String::from_utf8(success_output.stdout).unwrap();
    let success_stderr = String::from_utf8(success_output.stderr).unwrap();
    let hydration = success_stdout.find("runtime hydration:").unwrap();
    let pull_stream = success_stdout.find("fake-pull-stdout").unwrap();
    let plan = success_stdout.find("dev plan for alpha-store:").unwrap();
    let child = success_stdout.find("fake-dev-stdout").unwrap();
    assert!(hydration < pull_stream && pull_stream < plan && plan < child);
    assert!(success_stderr.contains("fake-pull-stderr"));
    assert!(success_stderr.contains("fake-dev-stderr"));
    assert_eq!(
        success
            .log()
            .lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["pull", "dev"]
    );
    assert!(success.runtime().join("assets/pulled.txt").is_file());

    let failed = LiveProjectFixture::new();
    let failed_output = failed.run("pull-fail-17", &["--watch=false".to_owned()]);
    assert_eq!(failed_output.status.code(), Some(17));
    let failed_stdout = String::from_utf8(failed_output.stdout).unwrap();
    let failed_stderr = String::from_utf8(failed_output.stderr).unwrap();
    assert!(failed_stdout.contains("runtime hydration:"));
    assert!(failed_stdout.contains("fake-pull-stdout"));
    assert!(!failed_stdout.contains("dev target:"));
    assert!(failed_stderr.contains("dev-runtime-hydration-failed"));
    assert!(failed_stderr.contains("retained"));
    assert_eq!(
        failed
            .log()
            .lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["pull"]
    );
    assert!(failed.runtime().join("assets/pulled.txt").is_file());
    assert!(failed.root.join("shopify.theme.toml").is_file());
}

#[test]
fn missing_runtime_status_zero_without_theme_files_stops_before_dev() {
    let fixture = LiveProjectFixture::new();

    let output = fixture.run("pull-noop", &["--watch=false".to_owned()]);

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("runtime hydration:"), "{stdout}");
    assert!(stdout.contains("fake-pull-stdout"), "{stdout}");
    assert!(!stdout.contains("dev target:"), "{stdout}");
    assert!(stderr.contains("dev-runtime-hydration-invalid"), "{stderr}");
    assert!(stderr.contains("regular theme file"), "{stderr}");
    assert_eq!(
        fixture
            .log()
            .lines()
            .filter_map(|line| line.strip_prefix("CALL\t"))
            .collect::<Vec<_>>(),
        ["pull"]
    );
    assert!(fixture.runtime().is_dir());
    assert!(fs::read_dir(fixture.runtime()).unwrap().next().is_none());
}

#[test]
fn missing_executable_fails_at_the_selected_family_after_prior_declarations() {
    let normal = LiveProjectFixture::new();
    normal.install_existing_runtime();
    normal.remove_shopify_executable();
    let output = normal.run("must-not-run", &["--watch=false".to_owned()]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("dev plan for alpha-store:"));
    assert!(stdout.contains("dev target: store=alpha-store"));
    assert!(stderr.contains("dev-shopify-start-failed"));
    assert!(!normal.log.exists());

    let unique = LiveProjectFixture::new();
    unique.install_existing_runtime();
    unique.seed_state();
    unique.remove_shopify_executable();
    let output = unique.run("must-not-run", &unique_arguments(0, false));
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("dev target: store=alpha-store"));
    assert!(stdout.contains("resolving isolated Development theme:"));
    assert!(stderr.contains("development-theme-list-start-failed"));
    assert!(stderr.contains("local worktree state was retained"));
    assert!(
        stderr.contains("shopify theme delete --store example.myshopify.com --theme <theme-id>")
    );
    assert!(!unique.log.exists());

    let hydration = LiveProjectFixture::new();
    hydration.remove_shopify_executable();
    let output = hydration.run("must-not-run", &["--watch=false".to_owned()]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.starts_with("runtime hydration: store=alpha-store"));
    assert!(!stdout.contains("dev target:"));
    assert!(stderr.contains("dev-runtime-hydration-start-failed"));
    assert!(stderr.contains("retained"));
    assert!(!hydration.log.exists());
}
