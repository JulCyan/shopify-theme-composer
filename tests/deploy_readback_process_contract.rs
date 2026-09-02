#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use shopify_theme_composer::deploy::readback::{PullOptions, verify_theme_pull};
use shopify_theme_composer::deploy::target::TargetProcessContext;

const CHILD_MODE: &str = "SHOPIFY_THEME_COMPOSER_READBACK_PROCESS_CHILD";
const CHILD_MODE_VALUE: &str = "deploy-readback-pull-v1";
const PARENT_SENTINEL: &str = "SHOPIFY_THEME_COMPOSER_TEST_INHERITANCE_SENTINEL";
const TAINT: &str = "synthetic-credential-sentinel";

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
        let temporary = tempfile::tempdir().expect("create readback process fixture");
        let bin = temporary.path().join("bin");
        let empty_bin = temporary.path().join("empty-bin");
        let caller_cwd = temporary.path().join("caller cwd");
        fs::create_dir(&bin).expect("create fake executable directory");
        fs::create_dir(&empty_bin).expect("create empty executable directory");
        fs::create_dir(&caller_cwd).expect("create caller cwd");
        let caller_cwd = caller_cwd.canonicalize().expect("canonicalize caller cwd");
        let executable = bin.join("shopify");
        fs::write(
            &executable,
            r#"#!/bin/sh
{
  printf 'BEGIN\n'
  printf 'CWD\t%s\n' "$PWD"
  for arg in "$@"; do printf 'ARG\t%s\n' "$arg"; done
  printf 'ENV\t%s\t%s\t%s\n' \
    "$SHOPIFY_THEME_COMPOSER_TEST_INHERITANCE_SENTINEL" \
    "$SHOPIFY_CLI_AGENT_INFO" "$SHOPIFY_CLI_AGENT_IDS"
  if IFS= read -r input; then
    printf 'STDIN\t%s\n' "$input"
  else
    printf 'STDIN\t<eof>\n'
  fi
} >> "$FAKE_PULL_LOG"

root=''
paths=''
while [ "$#" -gt 0 ]; do
  case "$1" in
    --path)
      shift
      root=$1
      ;;
    --only)
      shift
      paths="${paths}${1}
"
      ;;
  esac
  shift
done

case "$FAKE_PULL_SCENARIO" in
  success)
    old_ifs=$IFS
    IFS='
'
    for only in $paths; do
      [ -n "$only" ] || continue
      /bin/mkdir -p "$root/${only%/*}"
      printf 'exact-body\n' > "$root/$only"
    done
    IFS=$old_ifs
    printf 'success-stdout'
    printf 'success-stderr' >&2
    exit 0
    ;;
  nonzero)
    printf 'synthetic-credential-sentinel' >&1
    printf 'synthetic-credential-sentinel' >&2
    exit 23
    ;;
  cancel)
    : > "$FAKE_PULL_READY"
    while :; do :; done
    ;;
  *) exit 91 ;;
esac
"#,
        )
        .expect("write fake Shopify executable");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Shopify executable runnable");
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
            std::env::current_exe().expect("resolve readback integration test binary"),
        );
        command
            .arg("readback_process_child_entry")
            .arg("--exact")
            .arg("--nocapture")
            .arg("--test-threads=1")
            .current_dir(&self.caller_cwd)
            .env(CHILD_MODE, CHILD_MODE_VALUE)
            .env("FAKE_PULL_SCENARIO", scenario)
            .env("FAKE_PULL_LOG", &self.log)
            .env("FAKE_PULL_RESULT", &self.result)
            .env("FAKE_PULL_READY", &self.ready)
            .env(PARENT_SENTINEL, "inherited-parent")
            .env("SHOPIFY_CLI_AGENT_INFO", "poison-info")
            .env("SHOPIFY_CLI_AGENT_IDS", "poison-ids")
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .expect("start isolated readback process test");
        child
            .stdin
            .take()
            .expect("isolated readback child stdin")
            .write_all(b"caller-stdin-must-not-reach-shopify\n")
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
                    .expect("collect isolated readback process output");
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("isolated readback process test exceeded its test-owned deadline");
            }
        }
    }
}

fn pull_options(scenario: &str) -> PullOptions {
    let paths = if scenario == "nul" {
        vec!["assets/nul\0.js".to_owned()]
    } else {
        vec![
            "assets/theme.js".to_owned(),
            "sections/header.liquid".to_owned(),
        ]
    };
    let expected_files = if scenario == "success" {
        Some(
            paths
                .iter()
                .map(|path| (path.clone(), b"exact-body\n".to_vec()))
                .collect::<BTreeMap<_, _>>(),
        )
    } else {
        None
    };
    PullOptions {
        store: "example.myshopify.com".to_owned(),
        theme_id: "100000000001".to_owned(),
        paths,
        dist_root: None,
        expected_files,
        expected_missing_paths: Vec::new(),
    }
}

fn expected_info() -> String {
    format!(
        "n:shopify-theme-composer|v:{}|p:none|m:none",
        env!("CARGO_PKG_VERSION")
    )
}

fn assert_child_success(output: &Output) {
    assert!(
        output.status.success(),
        "isolated readback test failed\nstdout:\n{}\nstderr:\n{}",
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
fn readback_process_child_entry() {
    if std::env::var(CHILD_MODE).as_deref() != Ok(CHILD_MODE_VALUE) {
        return;
    }
    let scenario = std::env::var("FAKE_PULL_SCENARIO").expect("pull child scenario");
    let context = TargetProcessContext::background();
    if scenario == "cancel-before" {
        context.cancel();
    } else if scenario == "cancel" {
        let cancellation = context.clone();
        let ready = PathBuf::from(std::env::var_os("FAKE_PULL_READY").expect("pull ready path"));
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            cancellation.cancel();
        });
    }
    let options = pull_options(if scenario == "nul" {
        "nul"
    } else if scenario == "success" {
        "success"
    } else {
        scenario.as_str()
    });
    let result = match verify_theme_pull(options, &context) {
        Ok(paths) => format!("ok\n{}\n", paths.join("\n")),
        Err(error) => format!("error\n{error}\n"),
    };
    fs::write(
        std::env::var_os("FAKE_PULL_RESULT").expect("pull result path"),
        result,
    )
    .expect("write pull process result");
}

#[test]
fn system_pull_preserves_structured_argv_cwd_null_stdin_env_and_fresh_cleanup() {
    let fixture = Fixture::new();
    for _ in 0..2 {
        let output = fixture.run("success");
        assert_child_success(&output);
        assert_eq!(
            fs::read_to_string(&fixture.result).expect("read success result"),
            "ok\nassets/theme.js\nsections/header.liquid\n"
        );
    }
    let record = fs::read_to_string(&fixture.log).expect("read fake pull log");
    assert_eq!(record.matches("BEGIN\n").count(), 2);
    assert_eq!(
        record
            .matches(&format!("CWD\t{}\n", fixture.caller_cwd.display()))
            .count(),
        2
    );
    assert_eq!(record.matches("STDIN\t<eof>\n").count(), 2);
    assert_eq!(
        record
            .matches(&format!(
                "ENV\tinherited-parent\t{}\ts:shopify-theme-composer|r:deploy-execution\n",
                expected_info()
            ))
            .count(),
        2
    );
    let fixed = concat!(
        "ARG\ttheme\n",
        "ARG\tpull\n",
        "ARG\t--store\n",
        "ARG\texample.myshopify.com\n",
        "ARG\t--theme\n",
        "ARG\t100000000001\n",
        "ARG\t--only\n",
        "ARG\tassets/theme.js\n",
        "ARG\t--only\n",
        "ARG\tsections/header.liquid\n",
        "ARG\t--path\n",
    );
    assert_eq!(record.matches(fixed).count(), 2);
    assert_eq!(record.matches("ARG\t--force\n").count(), 2);

    let roots = path_arguments(&record);
    assert_eq!(roots.len(), 2);
    assert_ne!(roots[0], roots[1], "each attempt needs a fresh root");
    for root in roots {
        assert!(
            root.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("shopify-theme-composer-readback-"))
        );
        assert!(!root.exists(), "successful attempt must try cleanup");
    }
}

fn path_arguments(record: &str) -> Vec<PathBuf> {
    let lines: Vec<_> = record.lines().collect();
    let mut roots = Vec::new();
    for pair in lines.windows(2) {
        if pair[0] == "ARG\t--path" {
            let value = pair[1].strip_prefix("ARG\t").expect("path argument record");
            roots.push(PathBuf::from(value));
        }
    }
    roots
}

#[test]
fn system_pull_closes_start_nonzero_cancel_and_nul_without_tainted_output() {
    for (scenario, expected) in [
        ("missing", "shopify-cli-start-failed"),
        ("cancel-before", "shopify-cli-cancelled"),
        ("nonzero", "status 23"),
        ("cancel", "shopify-cli-cancelled"),
        ("nul", "shopify-cli-start-failed"),
    ] {
        let fixture = Fixture::new();
        let output = fixture.run(scenario);
        assert_child_success(&output);
        let result = fs::read_to_string(&fixture.result).expect("read pull failure result");
        assert!(result.starts_with("error\n"), "{scenario}: {result}");
        assert!(result.contains(expected), "{scenario}: {result}");
        assert!(!result.contains(TAINT), "{scenario}: {result}");
        if matches!(scenario, "missing" | "cancel-before" | "nul") {
            assert!(!fixture.log.exists(), "{scenario} must start zero child");
        } else {
            assert_eq!(
                fs::read_to_string(&fixture.log)
                    .expect("read spawned pull log")
                    .matches("BEGIN\n")
                    .count(),
                1,
                "{scenario} must start exactly one child"
            );
        }
    }
}

#[test]
fn no_system_process_test_uses_a_real_shopify_target() {
    let fixture = Fixture::new();
    assert!(fixture.bin.join("shopify").exists());
    assert!(!Path::new("/definitely-not-a-real-shopify-write").exists());
}
