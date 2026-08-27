#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use shopify_theme_composer::deploy::plan::INITIAL_CANNOT_CLAIM;

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Sandbox {
    _directory: tempfile::TempDir,
    root: PathBuf,
    tools: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("create deploy CLI sandbox");
        let root = directory.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        let tools = directory.path().join("tools");
        fs::create_dir(&tools).expect("create fake tool directory");
        write_executable(
            &tools.join("git"),
            r#"#!/bin/sh
set -u
tool_dir=${0%/*}
call=$(command cat "$tool_dir/git-count")
call=$((call + 1))
printf '%s\n' "$call" > "$tool_dir/git-count"
if IFS= read -r ignored; then stdin_state=data; else stdin_state=eof; fi
{
  printf '%s' "$stdin_state"
  for argument in "$@"; do printf '\t%s' "$argument"; done
  printf '\n'
} >> "$tool_dir/git-log"
if [ "${FAKE_FAIL_CALL:-}" = "$call" ]; then
  printf '%s\n' 'unclassified-diagnostic-sentinel' >&2
  exit 23
fi
case "$call" in
  1) printf '%s\n' 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' ;;
  2) : ;;
  3) printf '%s\n' 'refs/heads/dev' ;;
  4) printf '%s\n' 'dev' ;;
  5) printf '%s\n' 'ignored fetch diagnostic' ;;
  6) printf '%s\n' 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' ;;
  7) printf '%s\n' 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' ;;
  8) : ;;
  9) printf '%s\n' '0 0' ;;
  *) printf '%s\n' 'unexpected fake Git call' >&2; exit 97 ;;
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
tool_dir=${0%/*}
printf '%s\n' 'unexpected Shopify invocation' >> "$tool_dir/shopify-log"
exit 98
"#,
        );
        Self {
            _directory: directory,
            root,
            tools,
        }
    }

    fn run(&self, run_id: &str, json: bool) -> Output {
        self.command(run_id, json).output().expect("run deploy CLI")
    }

    fn command(&self, run_id: &str, json: bool) -> Command {
        let mut path = self.tools.as_os_str().to_owned();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut command = Command::new(BINARY);
        command.args([
            "deploy",
            "--root",
            self.root.to_str().expect("UTF-8 root"),
            "--store",
            "alpha-store",
            "--source-class",
            "dev",
            "--run-id",
            run_id,
        ]);
        if json {
            command.arg("--json");
        }
        command
            .env("PATH", path)
            .env("FAKE_PROJECT_ROOT", &self.root)
            .env("FAKE_RUN_ID", run_id);
        command
    }

    fn runtime_root(&self, run_id: &str) -> PathBuf {
        self.root.join(".runtime/deploy/alpha-store").join(run_id)
    }

    fn git_calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.tools.join("git-log"))
            .expect("read Git log")
            .lines()
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    }

    fn shopify_calls(&self) -> usize {
        fs::read_to_string(self.tools.join("shopify-log"))
            .map(|value| value.lines().count())
            .unwrap_or(0)
    }
}

#[test]
fn pre_runtime_failure_creates_no_runtime_or_report_and_emits_no_json() {
    let sandbox = Sandbox::new();
    let missing_root = sandbox.root.join("missing-project");
    let output = Command::new(BINARY)
        .args([
            "deploy",
            "--root",
            missing_root.to_str().expect("UTF-8 missing root"),
            "--store",
            "alpha-store",
            "--source-class",
            "dev",
            "--run-id",
            "pre-runtime-failure",
            "--json",
        ])
        .output()
        .expect("run pre-runtime failure");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!missing_root.join(".runtime").exists());
    assert!(!sandbox.runtime_root("pre-runtime-failure").exists());
}

#[test]
fn actual_dry_json_writes_plan_runtime_and_merged_stdout_with_zero_remote_families() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("dry-json", true);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    assert_eq!(sandbox.shopify_calls(), 0);
    assert_eq!(sandbox.git_calls().len(), 9);
    assert!(sandbox.git_calls().iter().all(|call| call[0] == "eof"));
    assert!(!sandbox.root.join("dist/alpha-store").exists());

    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert!(stdout.starts_with("{\n  \"binding_matched\""));
    assert!(stdout.ends_with('\n'));
    assert!(!stdout.contains("evidence_finalize"));
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("merged JSON");
    assert_eq!(merged["capability"], "deploy");
    assert_eq!(merged["store"], "alpha-store");
    assert_eq!(merged["run_id"], "dry-json");
    assert_eq!(merged["remote_write"], false);
    assert_eq!(
        merged["target_resolution"]["summary"],
        "target resolution not executed in dry-run"
    );
    assert_eq!(merged["source_branch_gate"]["status"], "passed");
    assert_eq!(
        merged["source_branch_gate"]["head_identity_kind"],
        "canonical-pair"
    );
    assert_eq!(merged["steps"][1]["command"][0], BINARY);

    let runtime = sandbox.runtime_root("dry-json");
    let report =
        fs::read_to_string(runtime.join("reports/deploy.json")).expect("read deploy report");
    assert!(report.starts_with("{\n  \"store\""));
    assert!(!report.contains("\"capability\""));
    assert!(!report.contains("\"manifest_path\""));
    let report_value: serde_json::Value = serde_json::from_str(&report).expect("report JSON");
    assert_eq!(
        report_value["cannot_claim"],
        serde_json::json!(INITIAL_CANNOT_CLAIM)
    );
    assert_eq!(report_value["publish_invoked"], false);
    assert!(
        report_value["steps"]
            .as_array()
            .expect("dry steps")
            .iter()
            .flat_map(|step| step["command"].as_array().expect("step command"))
            .all(|argument| argument.as_str() != Some("publish"))
    );

    let manifest =
        fs::read_to_string(runtime.join("run-manifest.json")).expect("read runtime manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(manifest["status"], "succeeded");
    assert_eq!(manifest["remote_write"], false);
    assert_eq!(manifest["source_commit"], SHA);
    assert_eq!(manifest["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["artifacts"][0]["path"], "reports/deploy.json");
    assert_eq!(
        manifest["cannot_claim"],
        serde_json::json!([
            "Shopify remote state was not read back by this local run",
            "runtime path preflight does not bind subsequent directory creation or mutation to the validated root"
        ])
    );
}

#[test]
fn actual_dry_human_lists_structured_steps_and_runtime_without_legacy_finalizer() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("dry-human", false);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    assert_eq!(sandbox.shopify_calls(), 0);
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert!(stdout.starts_with(
        "deploy dry-run for alpha-store: source_class=dev deploy_branch=deploy/dev/store/default remote_write=false\n"
    ));
    assert!(stdout.contains("- deploy-branch-sync: git -C '<connected-root>' pull"));
    assert!(stdout.contains("- artifact: "));
    assert!(stdout.contains("runtime run: .runtime/deploy/alpha-store/dry-human\n"));
    assert!(!stdout.contains("evidence finalize"));
    assert!(!stdout.contains("shopify theme push"));
    assert_eq!(sandbox.git_calls().len(), 9);
}

#[test]
fn dry_production_entrypoint_encodes_merged_json_after_real_finalizer_precheck_failure() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .command("dry-finalizer-failure", true)
        .env("FAKE_CORRUPT_RUNTIME_CALL", "9")
        .output()
        .expect("run dry finalizer failure");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 dry merged stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 dry finalizer stderr");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("dry merged JSON");
    assert_eq!(merged["capability"], "deploy");
    assert_eq!(merged["run_id"], "dry-finalizer-failure");
    assert_eq!(merged["remote_write"], false);
    assert!(stderr.contains("runtime manifest parity mismatch"));
    let runtime = sandbox.runtime_root("dry-finalizer-failure");
    assert!(!runtime.join("reports/deploy.json").exists());
    assert_eq!(
        fs::read(runtime.join("run-manifest.json")).expect("read corrupt dry manifest"),
        b"{}\n"
    );
}

#[test]
fn source_gate_child_exit_is_preserved_and_raw_diagnostics_never_leave_the_process() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .command("gate-failure", true)
        .env("FAKE_FAIL_CALL", "4")
        .output()
        .expect("run failing deploy CLI");

    assert_eq!(output.status.code(), Some(23));
    assert!(output.stdout.is_empty());
    assert_eq!(sandbox.git_calls().len(), 4);
    assert_eq!(sandbox.shopify_calls(), 0);

    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("source branch gate failed during current-branch"));
    assert!(!stderr.contains("unclassified-diagnostic-sentinel"));

    let runtime = sandbox.runtime_root("gate-failure");
    let report =
        fs::read_to_string(runtime.join("reports/deploy.json")).expect("read failed deploy report");
    assert!(report.starts_with("{\n  \"cannot_claim\""));
    assert!(!report.contains("unclassified-diagnostic-sentinel"));
    let report: serde_json::Value = serde_json::from_str(&report).expect("report JSON");
    assert_eq!(
        report.as_object().unwrap().keys().collect::<Vec<_>>(),
        [
            "cannot_claim",
            "deploy_branch",
            "error",
            "phase",
            "source_branch_gate",
            "source_class",
            "status",
            "store",
        ]
    );
    assert_eq!(report["status"], "failed");
    assert_eq!(report["phase"], "source-branch-gate");
    assert_eq!(
        report["source_branch_gate"]["head_identity_kind"],
        "unavailable"
    );

    let manifest = fs::read_to_string(runtime.join("run-manifest.json"))
        .expect("read failed runtime manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(manifest["status"], "failed");
    assert_eq!(manifest["artifacts"].as_array().unwrap().len(), 1);
    assert!(
        !manifest
            .to_string()
            .contains("unclassified-diagnostic-sentinel")
    );
    assert!(
        !sandbox
            .root
            .join(".runtime/deploy/alpha-store/latest")
            .exists()
    );
}

#[test]
fn help_lists_the_single_high_level_workflow_and_both_internal_steps() {
    let top = Command::new(BINARY)
        .arg("--help")
        .output()
        .expect("run top-level help");
    assert!(top.status.success());
    let stdout = String::from_utf8(top.stdout).expect("UTF-8 help");
    for command in ["deploy", "deploy-plan", "deploy-lineage-merge"] {
        assert!(stdout.contains(command), "missing {command}: {stdout}");
    }

    let deploy = Command::new(BINARY)
        .args(["deploy", "--help"])
        .output()
        .expect("run deploy help");
    assert_eq!(deploy.status.code(), Some(1));
    assert!(deploy.stdout.is_empty());
    let stderr = String::from_utf8(deploy.stderr).expect("UTF-8 deploy help");
    for flag in [
        "--source-class",
        "--feature-slug",
        "--connected-root",
        "--target-connected-branch",
        "--dry-run",
        "--yes",
        "--json",
    ] {
        assert!(stderr.contains(flag), "missing {flag}: {stderr}");
    }
    for retired in ["--bootstrap", "--legacy", "--evidence-out"] {
        assert!(!stderr.contains(retired), "retired flag leaked: {retired}");
    }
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
