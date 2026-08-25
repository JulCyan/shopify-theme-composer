#![cfg(unix)]

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use shopify_theme_composer::external::shopify::{
    DevCommand, ListCommand, PullCommand, PushCommand, run_list, run_pull, run_push, spawn_dev,
};

const CHILD_MODE: &str = "SHOPIFY_THEME_COMPOSER_SHOPIFY_PROCESS_CHILD";
const CHILD_MODE_VALUE: &str = "task-5a-v1";
const PARENT_SENTINEL: &str = "SHOPIFY_THEME_COMPOSER_TEST_PARENT_SENTINEL";

struct FakeShopify {
    _temp: tempfile::TempDir,
    project_root: PathBuf,
    runtime_root: PathBuf,
    bin: PathBuf,
    log: PathBuf,
    shell_marker: PathBuf,
}

impl FakeShopify {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create fake Shopify fixture");
        let project = temp.path().join("project root");
        let runtime = project.join(".runtime/shopify/alpha-store");
        let bin = temp.path().join("bin");
        fs::create_dir_all(&runtime).expect("create runtime root");
        fs::create_dir(&bin).expect("create fake bin");

        let executable = bin.join("shopify");
        fs::write(
            &executable,
            r#"#!/bin/sh
family="$2"
{
  printf 'CWD\t%s\n' "$PWD"
  for arg in "$@"; do printf 'ARG\t%s\n' "$arg"; done
  printf 'ENV\t%s\t%s\t%s\n' \
    "$SHOPIFY_THEME_COMPOSER_TEST_PARENT_SENTINEL" \
    "$SHOPIFY_CLI_AGENT_INFO" "$SHOPIFY_CLI_AGENT_IDS"
  if IFS= read -r input; then
    printf 'STDIN\t%s\n' "$input"
  else
    printf 'STDIN\t<eof>\n'
  fi
} > "$FAKE_SHOPIFY_LOG"
printf 'fake-stdout-%s' "$family"
printf 'fake-stderr-%s' "$family" >&2
case "$family" in
  pull|dev) exit 0 ;;
  list) exit 23 ;;
  push) exit 24 ;;
  *) exit 91 ;;
esac
"#,
        )
        .expect("write fake Shopify executable");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Shopify executable runnable");

        Self {
            project_root: project.canonicalize().expect("canonical project root"),
            runtime_root: runtime.canonicalize().expect("canonical runtime root"),
            bin,
            log: temp.path().join("shopify.log"),
            shell_marker: temp.path().join("shell-marker"),
            _temp: temp,
        }
    }

    fn run(&self, scenario: &str) -> Output {
        run_isolated(
            scenario,
            &self.bin,
            &self.project_root,
            &self.runtime_root,
            &self.log,
            &self.shell_marker,
        )
    }
}

fn run_isolated(
    scenario: &str,
    bin: &Path,
    project_root: &Path,
    runtime_root: &Path,
    log: &Path,
    shell_marker: &Path,
) -> Output {
    let mut child = Command::new(std::env::current_exe().expect("resolve integration test binary"));
    child
        .arg("shopify_process_child_entry")
        .arg("--exact")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(CHILD_MODE, CHILD_MODE_VALUE)
        .env("SHOPIFY_PROCESS_SCENARIO", scenario)
        .env("SHOPIFY_PROCESS_PROJECT_ROOT", project_root)
        .env("SHOPIFY_PROCESS_RUNTIME_ROOT", runtime_root)
        .env("SHOPIFY_PROCESS_LOG", log)
        .env("SHOPIFY_PROCESS_SHELL_MARKER", shell_marker)
        .env("PATH", bin)
        .env("FAKE_SHOPIFY_LOG", log)
        .env(PARENT_SENTINEL, "inherited-parent")
        .env("SHOPIFY_CLI_AGENT_INFO", "poison-info")
        .env("SHOPIFY_CLI_AGENT_IDS", "poison-ids")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = child.spawn().expect("start isolated process-adapter test");
    child
        .stdin
        .take()
        .expect("isolated child stdin")
        .write_all(format!("input-for-{scenario}\n").as_bytes())
        .expect("write inherited stdin marker");
    child
        .wait_with_output()
        .expect("wait for isolated process-adapter test")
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
        "isolated adapter test failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn expected_record(fixture: &FakeShopify, args: &[String], ids: &str, scenario: &str) -> String {
    let mut expected = format!("CWD\t{}\n", fixture.project_root.display());
    for argument in args {
        expected.push_str(&format!("ARG\t{argument}\n"));
    }
    expected.push_str(&format!(
        "ENV\tinherited-parent\t{}\t{ids}\nSTDIN\tinput-for-{scenario}\n",
        expected_info()
    ));
    expected
}

#[test]
fn four_families_preserve_exact_argv_cwd_environment_and_stdio() {
    let cases = [
        (
            "pull",
            vec![
                "theme".into(),
                "pull".into(),
                "--store".into(),
                "example.myshopify.com".into(),
                "--path".into(),
                String::new(),
                "--no-color".into(),
            ],
            "s:shopify-theme-composer|r:dev-runtime-hydration",
            true,
        ),
        (
            "dev",
            vec![
                "theme".into(),
                "dev".into(),
                "--environment".into(),
                "alpha-preview".into(),
                "--theme".into(),
                "424242".into(),
                "--path".into(),
                String::new(),
                "--nodelete".into(),
                "--theme-editor-sync".into(),
                "--port".into(),
                "9296".into(),
                "--live-reload".into(),
                "hot-reload".into(),
                "--no-color".into(),
            ],
            "s:shopify-theme-composer|r:dev-hot-reload",
            true,
        ),
        (
            "list",
            vec![
                "theme".into(),
                "list".into(),
                "--store".into(),
                "example.myshopify.com".into(),
                "--role".into(),
                "development".into(),
                "--name".into(),
                "Development (a1b2c3-alpha)".into(),
                "--json".into(),
                "--no-color".into(),
            ],
            "s:shopify-theme-composer|r:dev-hot-reload",
            false,
        ),
        (
            "push",
            vec![
                "theme".into(),
                "push".into(),
                "--environment".into(),
                "alpha-preview".into(),
                "--path".into(),
                String::new(),
                "--development".into(),
                "--development-context".into(),
                "Development (a1b2c3-alpha)".into(),
                "--nodelete".into(),
                "--json".into(),
                "--no-color".into(),
            ],
            "s:shopify-theme-composer|r:dev-hot-reload",
            false,
        ),
    ];

    for (scenario, mut args, ids, inherits_stdout) in cases {
        let fixture = FakeShopify::new();
        for argument in &mut args {
            if argument.is_empty() {
                *argument = fixture.runtime_root.display().to_string();
            }
        }
        let output = fixture.run(scenario);
        assert_child_success(&output);
        assert_eq!(
            fs::read_to_string(&fixture.log).expect("read fake Shopify record"),
            expected_record(&fixture, &args, ids, scenario),
            "{scenario} record"
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("fake-stdout-{scenario}")),
            inherits_stdout,
            "{scenario} stdout inheritance"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(&format!("fake-stderr-{scenario}")),
            "{scenario} stderr must be inherited"
        );
    }
}

#[test]
fn dev_without_explicit_theme_omits_the_optional_pair() {
    let fixture = FakeShopify::new();
    let output = fixture.run("dev-no-theme");
    assert_child_success(&output);
    let args = [
        "theme",
        "dev",
        "--environment",
        "alpha-preview",
        "--path",
        fixture.runtime_root.to_str().expect("UTF-8 runtime root"),
        "--nodelete",
        "--theme-editor-sync",
        "--port",
        "9296",
        "--live-reload",
        "hot-reload",
        "--no-color",
    ]
    .map(String::from);
    assert_eq!(
        fs::read_to_string(&fixture.log).expect("read fake Shopify record"),
        expected_record(
            &fixture,
            &args,
            "s:shopify-theme-composer|r:dev-hot-reload",
            "dev-no-theme"
        )
    );
}

#[test]
fn shell_looking_context_remains_one_literal_argument() {
    let fixture = FakeShopify::new();
    let output = fixture.run("list-shell-literal");
    assert_child_success(&output);
    assert!(
        !fixture.shell_marker.exists(),
        "adapter interpreted an argument as shell syntax"
    );
    let record = fs::read_to_string(&fixture.log).expect("read fake Shopify record");
    let literal = format!("$(/usr/bin/touch {})", fixture.shell_marker.display());
    assert!(record.contains(&format!("ARG\t{literal}\n")));
}

#[test]
fn missing_executable_fails_only_when_each_family_executes() {
    for scenario in [
        "missing-pull",
        "missing-dev",
        "missing-list",
        "missing-push",
    ] {
        let fixture = FakeShopify::new();
        let empty_bin = fixture._temp.path().join("empty-bin");
        fs::create_dir(&empty_bin).expect("create empty PATH");
        let output = run_isolated(
            scenario,
            &empty_bin,
            &fixture.project_root,
            &fixture.runtime_root,
            &fixture.log,
            &fixture.shell_marker,
        );
        assert_child_success(&output);
        assert!(
            !fixture.log.exists(),
            "missing executable unexpectedly ran a child"
        );
    }
}

#[test]
fn shopify_process_child_entry() {
    if std::env::var(CHILD_MODE).as_deref() != Ok(CHILD_MODE_VALUE) {
        return;
    }

    let scenario = std::env::var("SHOPIFY_PROCESS_SCENARIO").expect("child scenario");
    let project_root = PathBuf::from(
        std::env::var_os("SHOPIFY_PROCESS_PROJECT_ROOT").expect("child project root"),
    );
    let runtime_root = PathBuf::from(
        std::env::var_os("SHOPIFY_PROCESS_RUNTIME_ROOT").expect("child runtime root"),
    );
    let context = if scenario == "list-shell-literal" {
        format!(
            "$(/usr/bin/touch {})",
            PathBuf::from(
                std::env::var_os("SHOPIFY_PROCESS_SHELL_MARKER").expect("child shell marker")
            )
            .display()
        )
    } else {
        "Development (a1b2c3-alpha)".into()
    };

    let result = match scenario.as_str() {
        "pull" => run_pull(&PullCommand::new(
            &project_root,
            "example.myshopify.com",
            &runtime_root,
        ))
        .map(|status| {
            assert_eq!(status.code(), Some(0));
        }),
        "dev" | "dev-no-theme" => spawn_dev(&DevCommand::new(
            &project_root,
            "alpha-preview",
            (scenario == "dev").then(|| "424242".to_owned()),
            &runtime_root,
            9296,
            "hot-reload",
        ))
        .and_then(|mut child| child.wait())
        .map(|status| {
            assert_eq!(status.code(), Some(0));
        }),
        "list" | "list-shell-literal" => run_list(&ListCommand::new(
            &project_root,
            "example.myshopify.com",
            context,
        ))
        .map(|output| {
            assert_eq!(output.status.code(), Some(23));
            assert_eq!(output.stdout, b"fake-stdout-list");
            assert!(output.stderr.is_empty());
        }),
        "push" => run_push(&PushCommand::new(
            &project_root,
            "alpha-preview",
            &runtime_root,
            context,
        ))
        .map(|output| {
            assert_eq!(output.status.code(), Some(24));
            assert_eq!(output.stdout, b"fake-stdout-push");
            assert!(output.stderr.is_empty());
        }),
        "missing-pull" => run_pull(&PullCommand::new(
            &project_root,
            "example.myshopify.com",
            &runtime_root,
        ))
        .map(|_| ()),
        "missing-dev" => spawn_dev(&DevCommand::new(
            &project_root,
            "alpha-preview",
            None,
            &runtime_root,
            9296,
            "hot-reload",
        ))
        .map(|_| ()),
        "missing-list" => run_list(&ListCommand::new(
            &project_root,
            "example.myshopify.com",
            context,
        ))
        .map(|_| ()),
        "missing-push" => run_push(&PushCommand::new(
            &project_root,
            "alpha-preview",
            &runtime_root,
            context,
        ))
        .map(|_| ()),
        unexpected => panic!("unexpected isolated scenario {unexpected}"),
    };

    if scenario.starts_with("missing-") {
        assert_eq!(
            result
                .expect_err("missing executable must fail at execution")
                .kind(),
            std::io::ErrorKind::NotFound
        );
    } else {
        result.expect("fake Shopify family execution");
    }
}
