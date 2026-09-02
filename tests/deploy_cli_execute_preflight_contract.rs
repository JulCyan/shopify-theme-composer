#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");
const SOURCE_HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CONNECTED_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SOURCE_BRANCH: &str = "main";
const DEPLOY_BRANCH: &str = "deploy/main/store/default";
const ORIGIN_URL: &str = "ssh://synthetic@example.invalid/theme.git";

struct Sandbox {
    _directory: tempfile::TempDir,
    root: PathBuf,
    connected: PathBuf,
    tools: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("create execute CLI sandbox");
        let root = directory.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        let root = fs::canonicalize(root).expect("canonical project root");
        let connected = directory.path().join("connected root");
        let tools = directory.path().join("tools");
        let git_dir = directory.path().join("git-dir");
        let common_dir = directory.path().join("git-common-dir");
        fs::create_dir(&connected).expect("create connected root");
        fs::create_dir(&tools).expect("create fake tool directory");
        fs::create_dir(&git_dir).expect("create fake Git directory");
        fs::create_dir(&common_dir).expect("create fake common directory");
        let connected = fs::canonicalize(connected).expect("canonical connected root");
        let tools = fs::canonicalize(tools).expect("canonical fake tool directory");
        let git_dir = fs::canonicalize(git_dir).expect("canonical fake Git directory");
        let common_dir = fs::canonicalize(common_dir).expect("canonical fake common directory");
        write_executable(
            &tools.join("git"),
            r#"#!/bin/sh
set -u
tool_dir=${0%/*}
call=$(command cat "$tool_dir/git-count")
call=$((call + 1))
printf '%s\n' "$call" > "$tool_dir/git-count"
{
  printf 'CALL\t%s' "$call"
  for argument in "$@"; do printf '\t%s' "$argument"; done
  printf '\n'
} >> "$tool_dir/git-log"
if [ "${FAKE_GIT_FAIL_CALL:-}" = "$call" ]; then
  printf '%s\n' 'synthetic-lineage-child-diagnostic' >&2
  exit 23
fi
case "$call" in
  1) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  2) : ;;
  3) printf 'refs/heads/%s\n' "$FAKE_SOURCE_BRANCH" ;;
  4) printf '%s\n' "$FAKE_SOURCE_BRANCH" ;;
  5) printf '%s\n' 'ignored fetch diagnostic' ;;
  6) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  7) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  8) : ;;
  9) printf '%s\n' '0 0' ;;
  10) printf '%s' "$FAKE_ORIGIN_URL" ;;
  11) printf '%s\n' "$FAKE_ORIGIN_URL" ;;
  12) printf '%s\n' "$FAKE_DEPLOY_BRANCH" ;;
  13) : ;;
  14)
    printf '%s\n' "$FAKE_CONNECTED_HEAD"
    printf '%s' 'head-success-stderr-is-discarded' >&2
    ;;
  15) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  16) printf '%s\n' "$FAKE_DEPLOY_BRANCH" ;;
  17) : ;;
  18) printf '%s' "$FAKE_ORIGIN_URL" ;;
  19) printf '%s\n' "$FAKE_ORIGIN_URL" ;;
  20) printf '%s\n' "$FAKE_CONNECTED_HEAD" ;;
  21) : ;;
  22) printf '%s\n' "$FAKE_CONNECTED_HEAD" ;;
  23) printf '%s\n' "$FAKE_CONNECTED_HEAD" ;;
  24) : ;;
  25) : ;;
  26) printf '%s\n' "$FAKE_DEPLOY_BRANCH" ;;
  27) : ;;
  28) printf '%s\n' 'source fetch diagnostic' ;;
  29) printf '%s\n' "$FAKE_CONNECTED_HEAD" ;;
  30) : ;;
  31)
    printf '%s\trefs/heads/%s\n' "$FAKE_CONNECTED_HEAD" "$FAKE_DEPLOY_BRANCH"
    printf '%s' 'ls-remote-success-stderr-is-discarded' >&2
    ;;
  32) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  33) : ;;
  34) printf 'refs/heads/%s\n' "$FAKE_SOURCE_BRANCH" ;;
  35) printf '%s\n' "$FAKE_PROJECT_ROOT" ;;
  36) printf '%s\n' "$FAKE_GIT_DIR" ;;
  37) printf '%s\n' "$FAKE_COMMON_DIR" ;;
  38) printf '%s\n' 'sha1' ;;
  39) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  40) : ;;
  41) printf 'refs/heads/%s\n' "$FAKE_SOURCE_BRANCH" ;;
  42) printf '%s\n' "$FAKE_SOURCE_BRANCH" ;;
  43) printf '%s\n' 'ignored source revalidation fetch diagnostic' ;;
  44) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  45) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  46) : ;;
  47) printf '%s\n' '0 0' ;;
  48) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  49) : ;;
  50) printf 'refs/heads/%s\n' "$FAKE_SOURCE_BRANCH" ;;
  51) printf '%s\n' "$FAKE_SOURCE_HEAD" ;;
  *) printf '%s\n' 'unexpected fake Git invocation' >&2; exit 97 ;;
esac
if [ "${FAKE_CORRUPT_RUNTIME_CALL:-}" = "$call" ]; then
  printf '{}\n' > "$FAKE_PROJECT_ROOT/.runtime/deploy/alpha-store/$FAKE_RUN_ID/run-manifest.json"
fi
"#,
        );
        fs::write(tools.join("git-count"), b"0\n").expect("initialize Git count");
        fs::write(tools.join("git-log"), b"").expect("initialize Git log");
        write_executable(
            &tools.join("shopify"),
            r#"#!/bin/sh
set -u
tool_dir=${0%/*}
{
  printf 'CALL'
  for argument in "$@"; do printf '\t%s' "$argument"; done
  printf '\n'
} >> "$tool_dir/shopify-log"
if [ "${FAKE_SHOPIFY_FAIL:-}" = "1" ]; then
  printf '%s\n' 'synthetic-target-child-diagnostic' >&2
  exit 23
fi
if [ "$1:$2:$3:$5" != 'theme:list:--store:--json' ]; then
  printf '%s\n' 'unexpected Shopify invocation' >&2
  exit 98
fi
printf '[{"id":"42","name":"Target Theme","role":"%s"}]\n' "$FAKE_THEME_ROLE"
"#,
        );
        Self {
            _directory: directory,
            root,
            connected,
            tools,
            git_dir,
            common_dir,
        }
    }

    fn command(&self, run_id: &str) -> Command {
        let mut path = self.tools.as_os_str().to_owned();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut command = Command::new(BINARY);
        command
            .args([
                "deploy",
                "--root",
                self.root.to_str().expect("UTF-8 project root"),
                "--store",
                "alpha-store",
                "--source-class",
                SOURCE_BRANCH,
                "--yes",
                "--run-id",
                run_id,
            ])
            .env("PATH", path)
            .env("FAKE_SOURCE_HEAD", SOURCE_HEAD)
            .env("FAKE_SOURCE_BRANCH", SOURCE_BRANCH)
            .env("FAKE_DEPLOY_BRANCH", DEPLOY_BRANCH)
            .env("FAKE_CONNECTED_HEAD", CONNECTED_HEAD)
            .env("FAKE_ORIGIN_URL", ORIGIN_URL)
            .env("FAKE_PROJECT_ROOT", &self.root)
            .env("FAKE_GIT_DIR", &self.git_dir)
            .env("FAKE_COMMON_DIR", &self.common_dir)
            .env("FAKE_RUN_ID", run_id)
            .env("FAKE_THEME_ROLE", "unpublished");
        command
    }

    fn configured_command(&self, run_id: &str) -> Command {
        let mut command = self.command(run_id);
        command.args([
            "--target-theme-id",
            "42",
            "--target-connected-branch",
            DEPLOY_BRANCH,
            "--connected-root",
            self.connected.to_str().expect("UTF-8 connected root"),
        ]);
        command
    }

    fn report(&self, run_id: &str) -> serde_json::Value {
        let path = self
            .root
            .join(".runtime/deploy/alpha-store")
            .join(run_id)
            .join("reports/deploy.json");
        serde_json::from_slice(&fs::read(path).expect("read execute report"))
            .expect("decode execute report")
    }

    fn git_calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.tools.join("git-log"))
            .expect("read Git log")
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    }

    fn shopify_calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.tools.join("shopify-log"))
            .map(|body| {
                body.lines()
                    .map(|line| line.split('\t').map(str::to_owned).collect())
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn assert_failed(output: &Output) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}

#[test]
fn missing_selector_and_explicit_branch_stop_before_shopify_and_connected_git() {
    for (run_id, add_selector, expected_phase) in [
        ("missing-selector", false, "target-identity-validation"),
        (
            "missing-connected-branch",
            true,
            "target-connected-branch-validation",
        ),
    ] {
        let sandbox = Sandbox::new();
        let mut command = sandbox.command(run_id);
        if add_selector {
            command.args(["--target-theme-id", "42"]);
        }
        let output = command.output().expect("run execute early gate");
        assert_failed(&output);
        assert_eq!(sandbox.git_calls().len(), 9);
        assert!(sandbox.shopify_calls().is_empty());
        assert_eq!(sandbox.report(run_id)["phase"], expected_phase);
    }
}

#[test]
fn blank_connected_root_and_live_gate_run_list_but_zero_connected_git() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .command("blank-connected-root")
        .args([
            "--target-theme-id",
            "42",
            "--target-connected-branch",
            DEPLOY_BRANCH,
        ])
        .output()
        .expect("run blank connected root gate");
    assert_failed(&output);
    assert_eq!(sandbox.git_calls().len(), 9);
    assert_eq!(sandbox.shopify_calls().len(), 1);
    assert_eq!(
        sandbox.report("blank-connected-root")["phase"],
        "connected-repository-identity"
    );

    let sandbox = Sandbox::new();
    let output = sandbox
        .configured_command("live-invalid-mode")
        .args(["--confirm-live", "42", "--theme-check-mode", "post"])
        .env("FAKE_THEME_ROLE", "main")
        .output()
        .expect("run Live mode gate");
    assert_failed(&output);
    assert_eq!(sandbox.git_calls().len(), 9);
    assert_eq!(sandbox.shopify_calls().len(), 1);
    assert_eq!(
        sandbox.report("live-invalid-mode")["phase"],
        "live-theme-check-gate"
    );
}

#[test]
fn target_list_child_exit_is_intentionally_typed_to_one_without_raw_output() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .configured_command("target-list-failure")
        .env("FAKE_SHOPIFY_FAIL", "1")
        .output()
        .expect("run typed target-list failure");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(sandbox.git_calls().len(), 9);
    assert_eq!(sandbox.shopify_calls().len(), 1);
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 target stderr");
    assert!(!stderr.contains("synthetic-target-child-diagnostic"));
    let report = sandbox.report("target-list-failure");
    assert_eq!(report["phase"], "target-resolution");
    assert!(
        !report
            .to_string()
            .contains("synthetic-target-child-diagnostic")
    );
}

#[test]
fn lineage_parent_child_exit_is_preserved_as_twenty_three_without_raw_output() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .configured_command("lineage-parent-failure")
        .env("FAKE_GIT_FAIL_CALL", "14")
        .output()
        .expect("run lineage parent child failure");

    assert_eq!(output.status.code(), Some(23));
    assert!(output.stdout.is_empty());
    assert_eq!(sandbox.git_calls().len(), 14);
    assert_eq!(sandbox.shopify_calls().len(), 1);
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 lineage stderr");
    assert!(!stderr.contains("synthetic-lineage-child-diagnostic"));
    let report = sandbox.report("lineage-parent-failure");
    assert_eq!(report["phase"], "deploy-lineage-parent-resolution");
    assert!(
        !report
            .to_string()
            .contains("synthetic-lineage-child-diagnostic")
    );
}

#[test]
fn non_live_late_plan_validation_runs_one_list_and_all_five_connected_git_calls() {
    for (run_id, extra) in [
        ("invalid-mode", vec!["--theme-check-mode", "invalid"]),
        (
            "relative-config",
            vec!["--theme-check-config", "relative.yml"],
        ),
    ] {
        let sandbox = Sandbox::new();
        let output = sandbox
            .configured_command(run_id)
            .args(extra)
            .output()
            .expect("run late Plan validation");
        assert_failed(&output);
        assert_eq!(sandbox.git_calls().len(), 14);
        assert_eq!(sandbox.shopify_calls().len(), 1);
        assert_eq!(sandbox.report(run_id)["phase"], "plan-validation");
    }
}

#[test]
fn valid_preflight_runs_sync_and_artifact_then_contains_lineage_child_failure_without_remote_write()
{
    let sandbox = Sandbox::new();
    fs::create_dir_all(
        sandbox
            .root
            .join(".runtime/deploy-lineage/alpha-store/prepared"),
    )
    .expect("create deterministic lineage runtime collision");
    let output = sandbox
        .configured_command("prepared")
        .output()
        .expect("run prepared execute path");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).starts_with(
        "deploy execution for alpha-store: status=failed deploy_branch=deploy/main/store/default\n"
    ));
    let git = sandbox.git_calls();
    assert_eq!(git.len(), 51);
    assert!(git.iter().flatten().all(|value| value != "push"));
    let shopify = sandbox.shopify_calls();
    assert_eq!(
        shopify,
        [[
            "CALL",
            "theme",
            "list",
            "--store",
            "example.myshopify.com",
            "--json",
        ]]
    );
    assert!(shopify.iter().flatten().all(|value| value != "publish"));

    let report = sandbox.report("prepared");
    assert_eq!(report["stage"], "Shopify Theme Composer deploy execution");
    assert_eq!(report["status"], "failed");
    assert_eq!(report["deployment_status"], "failed");
    assert_eq!(report["plan"]["remote_write"], true);
    assert_eq!(report["plan"]["target"]["theme_id"], "42");
    assert_eq!(report["plan"]["deploy_ref"], CONNECTED_HEAD);
    assert_eq!(report["plan"]["remote_deploy_ref"], CONNECTED_HEAD);
    assert_eq!(report["plan"]["connected_head_before"], CONNECTED_HEAD);
    let steps = report["steps"].as_array().expect("report steps");
    assert_eq!(steps[0]["status"], "passed");
    assert_eq!(steps[1]["status"], "passed");
    assert_eq!(steps[2]["status"], "failed");
    assert_eq!(steps[2]["evidence"]["failure_phase"], "command");
    assert_eq!(steps[2]["evidence"]["process_category"], "nonzero");
    assert!(steps[3..].iter().all(|step| step["status"] == "skipped"));
    let encoded = serde_json::to_string(&report).expect("encode report for leak assertion");
    assert!(!encoded.contains(ORIGIN_URL));
    assert!(!encoded.contains("head-success-stderr-is-discarded"));
    assert!(!encoded.contains("ls-remote-success-stderr-is-discarded"));
    assert!(encoded.contains("lineage child process failed"));
}

#[test]
fn executor_failure_still_writes_report_and_attempts_merged_json_stdout() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(
        sandbox
            .root
            .join(".runtime/deploy-lineage/alpha-store/executor-json"),
    )
    .expect("create deterministic lineage runtime collision");
    let output = sandbox
        .configured_command("executor-json")
        .arg("--json")
        .output()
        .expect("run executor JSON failure");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 merged stdout");
    assert!(stdout.starts_with("{\n  \"cannot_claim\""));
    assert!(stdout.ends_with('\n'));
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("merged JSON");
    assert_eq!(merged["capability"], "deploy");
    assert_eq!(merged["run_id"], "executor-json");
    assert_eq!(merged["stage"], "Shopify Theme Composer deploy execution");
    assert_eq!(merged["status"], "failed");
    assert_eq!(merged["deployment_status"], "failed");
    assert_eq!(merged["theme_check_status"], "not_requested");

    let report_path = sandbox
        .root
        .join(".runtime/deploy/alpha-store/executor-json/reports/deploy.json");
    let report_bytes = fs::read_to_string(&report_path).expect("read executor report bytes");
    assert!(report_bytes.starts_with("{\n  \"schema_version\""));
    assert!(report_bytes.ends_with('\n'));
    assert!(!report_bytes.contains("\"capability\""));
    assert!(!report_bytes.contains("\"report_path\""));
    assert!(!report_bytes.contains("\"deploy_commit\""));
    assert!(!report_bytes.contains("\"pushed_ref\""));
    assert!(
        !sandbox
            .root
            .join(".runtime/deploy/alpha-store/latest")
            .exists()
    );
    let manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(
            sandbox
                .root
                .join(".runtime/deploy/alpha-store/executor-json/run-manifest.json"),
        )
        .expect("read executor manifest"),
    )
    .expect("decode executor manifest");
    assert_eq!(manifest["status"], "failed");
    assert_eq!(manifest["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["artifacts"][0]["path"], "reports/deploy.json");
}

#[test]
fn executor_child_exit_twenty_three_crosses_report_json_and_cli_boundaries_without_raw_output() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .configured_command("executor-child-23")
        .arg("--json")
        .env("FAKE_GIT_FAIL_CALL", "16")
        .output()
        .expect("run executor child failure");

    assert_eq!(output.status.code(), Some(23));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 merged stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 executor stderr");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("merged JSON");
    assert_eq!(merged["run_id"], "executor-child-23");
    assert_eq!(merged["status"], "failed");
    assert_eq!(merged["deployment_status"], "not_started");
    assert!(!stdout.contains("synthetic-lineage-child-diagnostic"));
    assert!(!stderr.contains("synthetic-lineage-child-diagnostic"));

    let report = sandbox.report("executor-child-23");
    assert_eq!(report["status"], "failed");
    assert_eq!(report["deployment_status"], "not_started");
    assert!(
        !report
            .to_string()
            .contains("synthetic-lineage-child-diagnostic")
    );
}

#[test]
fn executor_production_entrypoint_encodes_merged_json_after_real_finalizer_precheck_failure() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(
        sandbox
            .root
            .join(".runtime/deploy-lineage/alpha-store/executor-finalizer-failure"),
    )
    .expect("create deterministic executor operation failure");
    let output = sandbox
        .configured_command("executor-finalizer-failure")
        .arg("--json")
        .env("FAKE_CORRUPT_RUNTIME_CALL", "51")
        .output()
        .expect("run executor finalizer failure");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 executor merged stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 executor finalizer stderr");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("executor merged JSON");
    assert_eq!(merged["capability"], "deploy");
    assert_eq!(merged["run_id"], "executor-finalizer-failure");
    assert_eq!(merged["status"], "failed");
    assert!(stderr.contains("runtime manifest parity mismatch"));
    let runtime = sandbox
        .root
        .join(".runtime/deploy/alpha-store/executor-finalizer-failure");
    assert!(!runtime.join("reports/deploy.json").exists());
    assert_eq!(
        fs::read(runtime.join("run-manifest.json")).expect("read corrupt executor manifest"),
        b"{}\n"
    );
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write fake executable");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .expect("make fake executable runnable");
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create fixture destination");
    for entry in fs::read_dir(source).expect("read fixture") {
        let entry = entry.expect("read fixture entry");
        let target = destination.join(entry.file_name());
        if entry.file_type().expect("fixture type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy fixture file");
        }
    }
}
