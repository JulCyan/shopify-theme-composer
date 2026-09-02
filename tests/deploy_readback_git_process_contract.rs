#![cfg(unix)]

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use shopify_theme_composer::deploy::push::PushProcessContext;
use shopify_theme_composer::deploy::readback::{
    GovernedReadbackOptions, SystemGovernedReadbackGitRunner,
    git_commit_path_bytes_if_exists_with_runner,
    readback_deletion_has_boundary_evidence_with_runner,
};

const CHILD_MODE: &str = "SHOPIFY_THEME_COMPOSER_READBACK_GIT_CHILD";
const CHILD_MODE_VALUE: &str = "deploy-readback-git-v1";
const PARENT_SENTINEL: &str = "SHOPIFY_THEME_COMPOSER_TEST_GIT_INHERITANCE_SENTINEL";
const TAINT: &str = "synthetic-git-credential-sentinel";
const DEPLOY: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";
const LINEAGE_PARENT: &str = "3333333333333333333333333333333333333333";
const LINEAGE: &str = "4444444444444444444444444444444444444444";
const ARTIFACT: &str = "5555555555555555555555555555555555555555";
const OID: &str = "6666666666666666666666666666666666666666";

struct Fixture {
    _temporary: tempfile::TempDir,
    bin: PathBuf,
    empty_bin: PathBuf,
    caller_cwd: PathBuf,
    log: PathBuf,
    result: PathBuf,
    ready: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().expect("create governed Git process fixture");
        let bin = temporary.path().join("bin");
        let empty_bin = temporary.path().join("empty-bin");
        let caller_cwd = temporary.path().join("caller cwd");
        fs::create_dir(&bin).expect("create fake Git directory");
        fs::create_dir(&empty_bin).expect("create empty Git directory");
        fs::create_dir(&caller_cwd).expect("create caller cwd");
        let caller_cwd = caller_cwd.canonicalize().expect("canonicalize caller cwd");
        let executable = bin.join("git");
        fs::write(
            &executable,
            format!(
                r#"#!/bin/sh
{{
  printf 'BEGIN\n'
  printf 'CWD\t%s\n' "$PWD"
  for arg in "$@"; do printf 'ARG\t%s\n' "$arg"; done
  printf 'ENV\t%s\n' "$SHOPIFY_THEME_COMPOSER_TEST_GIT_INHERITANCE_SENTINEL"
  if IFS= read -r input; then
    printf 'STDIN\t%s\n' "$input"
  else
    printf 'STDIN\t<eof>\n'
  fi
}} >> "$FAKE_READBACK_GIT_LOG"

printf '{TAINT}' >&2
case "$FAKE_READBACK_GIT_SCENARIO:$3" in
  cancel:show)
    : > "$FAKE_READBACK_GIT_READY"
    while :; do :; done
    ;;
  nonzero:ls-tree)
    printf '{TAINT}'
    exit 19
    ;;
  *:show)
    if [ "$6" = "{LINEAGE}" ]; then
      printf '{LINEAGE_PARENT} {ARTIFACT}\n'
    else
      printf '\n'
    fi
    ;;
  *:ls-tree)
    printf '100644 blob {OID}\tblocks/retired.liquid\000'
    ;;
  *:cat-file)
    printf 'historical-body\n'
    ;;
  *) exit 91 ;;
esac
"#
            ),
        )
        .expect("write fake Git executable");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Git executable runnable");
        Self {
            bin,
            empty_bin,
            caller_cwd,
            log: temporary.path().join("process.log"),
            result: temporary.path().join("result.txt"),
            ready: temporary.path().join("ready"),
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
            std::env::current_exe().expect("resolve governed Git integration test binary"),
        );
        command
            .arg("governed_git_process_child_entry")
            .arg("--exact")
            .arg("--nocapture")
            .arg("--test-threads=1")
            .current_dir(&self.caller_cwd)
            .env(CHILD_MODE, CHILD_MODE_VALUE)
            .env("FAKE_READBACK_GIT_SCENARIO", scenario)
            .env("FAKE_READBACK_GIT_LOG", &self.log)
            .env("FAKE_READBACK_GIT_RESULT", &self.result)
            .env("FAKE_READBACK_GIT_READY", &self.ready)
            .env(PARENT_SENTINEL, "inherited-parent")
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .expect("start isolated governed Git process test");
        child
            .stdin
            .take()
            .expect("isolated governed Git child stdin")
            .write_all(b"caller-stdin-must-not-reach-git\n")
            .expect("write caller stdin sentinel");
        wait_with_timeout(child, Duration::from_secs(6))
    }
}

fn wait_with_timeout(mut child: Child, timeout: Duration) -> Output {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .expect("collect governed Git process output");
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("governed Git process test exceeded its test-owned deadline");
            }
        }
    }
}

fn options(context: PushProcessContext) -> GovernedReadbackOptions {
    GovernedReadbackOptions {
        connected_root: PathBuf::from("/synthetic/connected root"),
        deploy_commit: DEPLOY.to_owned(),
        readback_base: BASE.to_owned(),
        deploy_ref: String::new(),
        lineage_commit: LINEAGE.to_owned(),
        artifact_commit: ARTIFACT.to_owned(),
        context,
    }
}

fn assert_child_success(output: &Output) {
    assert!(
        output.status.success(),
        "isolated governed Git test failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!contains(&output.stdout, TAINT.as_bytes()));
    assert!(!contains(&output.stderr, TAINT.as_bytes()));
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn governed_git_process_child_entry() {
    if std::env::var(CHILD_MODE).as_deref() != Ok(CHILD_MODE_VALUE) {
        return;
    }
    let scenario = std::env::var("FAKE_READBACK_GIT_SCENARIO").expect("Git child scenario");
    let context = PushProcessContext::background();
    if scenario == "cancel-before" {
        context.cancel();
    } else if scenario == "cancel" {
        let cancellation = context.clone();
        let ready = PathBuf::from(
            std::env::var_os("FAKE_READBACK_GIT_READY").expect("governed Git ready path"),
        );
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            cancellation.cancel();
        });
    }
    let mut runner = SystemGovernedReadbackGitRunner;
    let result = if matches!(scenario.as_str(), "success" | "cancel" | "cancel-before") {
        readback_deletion_has_boundary_evidence_with_runner(
            &options(context),
            "blocks/retired.liquid",
            &mut runner,
        )
        .map(|found| format!("ok\n{found}\n"))
    } else {
        git_commit_path_bytes_if_exists_with_runner(
            PathBuf::from("/synthetic/connected root").as_path(),
            DEPLOY,
            "blocks/retired.liquid",
            &mut runner,
        )
        .map(|body| format!("ok\n{}\n", body.is_some()))
    };
    let rendered = result.unwrap_or_else(|error| format!("error\n{error}\n"));
    fs::write(
        std::env::var_os("FAKE_READBACK_GIT_RESULT").expect("governed Git result path"),
        rendered,
    )
    .expect("write governed Git result");
}

#[test]
fn system_boundary_runs_context_parents_then_unbounded_blob_with_exact_process_policy() {
    let fixture = Fixture::new();
    let output = fixture.run("success");
    assert_child_success(&output);
    assert_eq!(
        fs::read_to_string(&fixture.result).expect("read governed Git success result"),
        "ok\ntrue\n"
    );
    let record = fs::read_to_string(&fixture.log).expect("read governed Git process log");
    assert_eq!(record.matches("BEGIN\n").count(), 4);
    assert_eq!(
        record
            .matches(&format!("CWD\t{}\n", fixture.caller_cwd.display()))
            .count(),
        4
    );
    assert_eq!(record.matches("ENV\tinherited-parent\n").count(), 4);
    assert_eq!(record.matches("STDIN\t<eof>\n").count(), 4);
    assert_eq!(
        record
            .matches(concat!(
                "ARG\t-C\n",
                "ARG\t/synthetic/connected root\n",
                "ARG\tshow\n",
                "ARG\t-s\n",
                "ARG\t--format=%P\n",
            ))
            .count(),
        2
    );
    assert!(record.contains(&format!(
        concat!(
            "ARG\t-C\n",
            "ARG\t/synthetic/connected root\n",
            "ARG\tls-tree\n",
            "ARG\t-z\n",
            "ARG\t{}\n",
            "ARG\t--\n",
            "ARG\tblocks/retired.liquid\n"
        ),
        BASE
    )));
    assert!(record.contains(&format!("ARG\tcat-file\nARG\tblob\nARG\t{}\n", OID)));
}

#[test]
fn system_boundary_closes_missing_nonzero_and_parent_cancellation_without_tainted_output() {
    for (scenario, expected) in [
        ("missing", "Git process start failed"),
        ("nonzero", "status 19"),
        ("cancel-before", "cancelled"),
        ("cancel", "cancelled"),
    ] {
        let fixture = Fixture::new();
        let output = fixture.run(scenario);
        assert_child_success(&output);
        let result = fs::read_to_string(&fixture.result).expect("read governed Git failure");
        assert!(result.starts_with("error\n"), "{scenario}: {result}");
        assert!(result.contains(expected), "{scenario}: {result}");
        assert!(!result.contains(TAINT));
        if matches!(scenario, "missing" | "cancel-before") {
            assert!(!fixture.log.exists(), "{scenario} must start zero child");
        } else {
            assert_eq!(
                fs::read_to_string(&fixture.log)
                    .expect("read spawned governed Git log")
                    .matches("BEGIN\n")
                    .count(),
                1,
                "{scenario} must start exactly one direct child"
            );
        }
    }
}
