#![cfg(unix)]

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};
use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitRunner, ConnectedProcessError,
};
use shopify_theme_composer::deploy::execution::{
    ExecutionAdapter, ExecutionError, ExecutionProcessCall, ExecutionProcessError,
    ExecutionProcessOutput, ExecutionProcessRunner, ExecutionStepResult, SystemExecutionAdapter,
    SystemExecutionProcessRunner,
};
use shopify_theme_composer::deploy::plan::{Plan, Step, StepId, ThemeCheckMode};
use shopify_theme_composer::deploy::sync::{SyncGitCall, SyncGitOutput, SyncGitRunner};
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target,
};

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[derive(Default)]
struct NoGitRunner;

impl ConnectedGitRunner for NoGitRunner {
    fn run(&mut self, _call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        panic!("artifact step must not invoke connected Git")
    }
}

impl SyncGitRunner for NoGitRunner {
    fn run(&mut self, _call: SyncGitCall) -> SyncGitOutput {
        panic!("artifact step must not invoke sync Git")
    }
}

#[derive(Default)]
struct RecordingProcessRunner {
    calls: Vec<ExecutionProcessCall>,
    outputs: VecDeque<ExecutionProcessOutput>,
}

impl ExecutionProcessRunner for RecordingProcessRunner {
    fn run(&mut self, call: ExecutionProcessCall) -> ExecutionProcessOutput {
        self.calls.push(call);
        self.outputs
            .pop_front()
            .expect("one fake execution process output")
    }
}

#[test]
fn system_process_runner_uses_structured_args_project_cwd_null_stdin_and_combined_capture() {
    let temporary = tempfile::tempdir().expect("create process fixture");
    let script = temporary.path().join("fake executable");
    let log = temporary.path().join("process.log");
    write_executable(
        &script,
        r#"#!/bin/sh
set -u
log=$1
shift
if IFS= read -r ignored; then stdin_state=data; else stdin_state=eof; fi
{
  printf 'cwd=%s\n' "$PWD"
  printf 'stdin=%s\n' "$stdin_state"
  for argument in "$@"; do printf 'arg=%s\n' "$argument"; done
} > "$log"
printf 'stdout-one\n'
printf 'stderr-one\n' >&2
printf 'stdout-two\n'
"#,
    );
    let working = temporary.path().join("project root");
    fs::create_dir(&working).expect("create process cwd");
    let working = fs::canonicalize(working).expect("canonical process cwd");
    let call = ExecutionProcessCall {
        command: vec![
            script.into_os_string(),
            log.clone().into_os_string(),
            OsString::from("a b"),
            OsString::from("$(not-executed)"),
            OsString::from("x'y"),
        ],
        cwd: Some(working.clone()),
    };

    let output = SystemExecutionProcessRunner.run(call);

    assert_eq!(output.error, None);
    assert_eq!(output.bytes, b"stdout-one\nstderr-one\nstdout-two\n");
    assert_eq!(
        fs::read_to_string(log).expect("read process log"),
        format!(
            "cwd={}\nstdin=eof\narg=a b\narg=$(not-executed)\narg=x'y\n",
            working.display()
        )
    );
}

#[test]
fn artifact_command_nonzero_preserves_exit_but_withholds_all_child_output() {
    let temporary = tempfile::tempdir().expect("create command failure fixture");
    let root = temporary.path().join("project");
    fs::create_dir(&root).expect("create project root");
    let mut plan = artifact_plan(&root, "command-failure");
    plan.steps[0].command = vec![
        "synthetic executable".to_owned(),
        "deploy-plan".to_owned(),
        "a b".to_owned(),
    ];
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([ExecutionProcessOutput::failed(
            ExecutionProcessError::Nonzero(Some(23)),
            b"synthetic-credential-sentinel\n".to_vec(),
        )]),
    };
    let mut adapter = SystemExecutionAdapter::with_runners(root.clone(), NoGitRunner, process);

    let (result, error) = adapter.run_step(&plan.steps[0], &plan);

    let error = error.expect("artifact command failure");
    assert_eq!(error.exit_code(), 23);
    assert_eq!(result.summary, "step artifact failed during command");
    assert_eq!(
        result.evidence,
        Some(serde_json::json!({
            "exit_status": 23,
            "failure_phase": "command",
            "process_category": "nonzero",
        }))
    );
    assert!(!error.to_string().contains("synthetic-credential-sentinel"));
    assert_eq!(adapter.process_runner().calls.len(), 1);
    assert_eq!(adapter.process_runner().calls[0].cwd, Some(root));
    assert_eq!(
        adapter.process_runner().calls[0]
            .command
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>(),
        ["synthetic executable", "deploy-plan", "a b"]
    );
}

#[test]
fn artifact_success_loads_terminal_runtime_and_returns_exact_typed_evidence() {
    let run_id = "artifact-execution";
    let (_temporary, root, plan) = produced_artifact_fixture(run_id);
    let dist = root.join("dist/alpha-store");
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([ExecutionProcessOutput::success(
            b"ignored child stdout\nignored child stderr\n".to_vec(),
        )]),
    };
    let mut adapter = SystemExecutionAdapter::with_runners(root.clone(), NoGitRunner, process);

    let (result, error) = adapter.run_step(&plan.steps[0], &plan);

    assert_eq!(error, None);
    assert_eq!(result.summary, "Deploy artifact governance validated");
    let report = result.artifact_report.expect("typed artifact report");
    assert_eq!(report.store, "alpha-store");
    assert_eq!(report.output_root, dist.to_string_lossy());
    assert_eq!(
        result.evidence,
        Some(serde_json::json!({
            "artifact_published": true,
            "artifact_root_sha256": report.artifact_root_sha256,
            "deliverable": true,
            "evaluation_ref": report.overlay_governance.evaluation_ref,
            "evaluation_sha256": report.overlay_governance.evaluation_sha256,
        }))
    );
    assert_eq!(adapter.process_runner().calls.len(), 1);
    assert_eq!(adapter.process_runner().calls[0].cwd, Some(root));
}

#[test]
fn artifact_internal_failures_use_exact_phase_and_empty_domain_evidence() {
    let (_temporary, root, plan) = produced_artifact_fixture("failed-status");
    rewrite_manifest(&root, "failed-status", |manifest| {
        manifest["status"] = serde_json::json!("failed");
        manifest["error"] = serde_json::json!("synthetic-runtime-sentinel");
    });
    assert_internal_failure(
        run_recorded_artifact(&root, &plan),
        "runtime-report-load",
        "validation",
        "synthetic-runtime-sentinel",
    );

    let (_temporary, root, plan) = produced_artifact_fixture("invalid-metadata");
    rewrite_manifest(&root, "invalid-metadata", |manifest| {
        let report = report_registration_mut(manifest);
        report["role"] = serde_json::json!("diagnostic");
    });
    assert_internal_failure(
        run_recorded_artifact(&root, &plan),
        "runtime-report-load",
        "validation",
        "diagnostic",
    );

    let (_temporary, root, plan) = produced_artifact_fixture("registered-drift");
    fs::write(
        runtime_report_path(&root, "registered-drift"),
        b"synthetic-registered-byte-sentinel\n",
    )
    .expect("replace registered report without manifest update");
    assert_internal_failure(
        run_recorded_artifact(&root, &plan),
        "runtime-report-load",
        "validation",
        "synthetic-registered-byte-sentinel",
    );

    let (_temporary, root, plan) = produced_artifact_fixture("decode-failure");
    let invalid = b"{synthetic-decode-sentinel";
    fs::write(runtime_report_path(&root, "decode-failure"), invalid)
        .expect("write invalid registered report");
    rewrite_manifest(&root, "decode-failure", |manifest| {
        let report = report_registration_mut(manifest);
        report["sha256"] = serde_json::json!(sha256_hex(invalid));
        report["size_bytes"] = serde_json::json!(invalid.len());
    });
    assert_internal_failure(
        run_recorded_artifact(&root, &plan),
        "report-decode",
        "decode",
        "synthetic-decode-sentinel",
    );

    let (_temporary, root, plan) = produced_artifact_fixture("governance-drift");
    fs::write(
        root.join("dist/alpha-store/layout/theme.liquid"),
        b"synthetic-governance-drift\n",
    )
    .expect("drift materialized artifact");
    assert_internal_failure(
        run_recorded_artifact(&root, &plan),
        "governance-validation",
        "validation",
        "synthetic-governance-drift",
    );
}

fn produced_artifact_fixture(run_id: &str) -> (tempfile::TempDir, PathBuf, Plan) {
    let temporary = tempfile::tempdir().expect("create artifact fixture");
    let root = temporary.path().join("project");
    copy_tree(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
        &root,
    );
    let root = fs::canonicalize(root).expect("canonical project root");
    fs::write(root.join(".gitignore"), b".runtime/\ndist/\n").expect("write fixture ignore rules");
    initialize_git(&root);
    let dist = root.join("dist/alpha-store");
    let producer = Command::new(BINARY)
        .args([
            "deploy-plan",
            "--root",
            root.to_str().expect("UTF-8 root"),
            "--store",
            "alpha-store",
            "--out",
            dist.to_str().expect("UTF-8 dist"),
            "--run-id",
            run_id,
            "--json",
        ])
        .output()
        .expect("run local deploy-plan producer");
    assert!(
        producer.status.success(),
        "{}",
        String::from_utf8_lossy(&producer.stderr)
    );
    let plan = artifact_plan(&root, run_id);
    (temporary, root, plan)
}

fn run_recorded_artifact(
    root: &Path,
    plan: &Plan,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([ExecutionProcessOutput::success(
            b"synthetic-child-output-sentinel\n".to_vec(),
        )]),
    };
    let mut adapter =
        SystemExecutionAdapter::with_runners(root.to_path_buf(), NoGitRunner, process);
    adapter.run_step(&plan.steps[0], plan)
}

fn assert_internal_failure(
    outcome: (ExecutionStepResult, Option<ExecutionError>),
    phase: &str,
    category: &str,
    withheld: &str,
) {
    let (result, error) = outcome;
    assert_eq!(
        result.summary,
        format!("step artifact failed during {phase}")
    );
    assert_eq!(
        result.evidence,
        Some(serde_json::json!({
            "failure_phase": phase,
            "process_category": category,
        }))
    );
    assert!(result.artifact_report.is_none());
    let error = error.expect("artifact internal failure");
    assert_eq!(error.exit_code(), 1);
    let visible = format!(
        "{}\n{}",
        error,
        serde_json::to_string(&result.evidence).expect("encode evidence")
    );
    assert!(!visible.contains(withheld));
    assert!(!visible.contains("synthetic-child-output-sentinel"));
}

fn runtime_report_path(root: &Path, run_id: &str) -> PathBuf {
    root.join(".runtime/deploy-plan/alpha-store")
        .join(run_id)
        .join("reports/deploy-plan.json")
}

fn rewrite_manifest(root: &Path, run_id: &str, mutate: impl FnOnce(&mut serde_json::Value)) {
    let path = root
        .join(".runtime/deploy-plan/alpha-store")
        .join(run_id)
        .join("run-manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("read runtime manifest"))
            .expect("decode runtime manifest");
    mutate(&mut manifest);
    let mut body = serde_json::to_vec_pretty(&manifest).expect("encode runtime manifest");
    body.push(b'\n');
    fs::write(path, body).expect("write runtime manifest");
}

fn report_registration_mut(manifest: &mut serde_json::Value) -> &mut serde_json::Value {
    manifest["artifacts"]
        .as_array_mut()
        .expect("runtime artifacts")
        .iter_mut()
        .find(|artifact| artifact["path"] == "reports/deploy-plan.json")
        .expect("report registration")
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn artifact_plan(root: &Path, run_id: &str) -> Plan {
    let connected = root.join("connected");
    let dist = root.join("dist/alpha-store");
    let requested = RequestedTarget {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: "main".to_owned(),
        expected_name: String::new(),
        target_theme_id: "42".to_owned(),
        target_theme_name: String::new(),
        expected_role: String::new(),
        expected_connected_branch: "deploy/main/store/default".to_owned(),
    };
    let artifact = Step {
        id: StepId::Artifact,
        command: vec![
            BINARY.to_owned(),
            "deploy-plan".to_owned(),
            "--store".to_owned(),
            "alpha-store".to_owned(),
            "--root".to_owned(),
            root.to_string_lossy().into_owned(),
            "--out".to_owned(),
            dist.to_string_lossy().into_owned(),
            "--run-id".to_owned(),
            run_id.to_owned(),
            "--json".to_owned(),
        ],
        remote_write: false,
        required: true,
        summary: "planned artifact".to_owned(),
        status: None,
        evidence: None,
    };
    Plan {
        project_root: root.to_path_buf(),
        store: "alpha-store".to_owned(),
        source_class: "main".to_owned(),
        feature_slug: "default".to_owned(),
        feature_slug_source: "default-feature-slug".to_owned(),
        source_branch_gate: None,
        deploy_branch: requested.expected_connected_branch.clone(),
        dist_root: dist.to_string_lossy().into_owned(),
        connected_root: connected.to_string_lossy().into_owned(),
        connected_origin: "ssh://synthetic@example.invalid/theme.git".to_owned(),
        connected_push_urls: vec!["ssh://synthetic@example.invalid/theme.git".to_owned()],
        theme_check_mode: ThemeCheckMode::None,
        theme_check_config_path: root
            .join("config/theme-check.deploy.yml")
            .to_string_lossy()
            .into_owned(),
        requested_target: requested.clone(),
        target_resolution: Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: false,
            summary: "synthetic resolved target".to_owned(),
            error: None,
        },
        target: Some(Target {
            store: requested.store.clone(),
            store_label: requested.store_label.clone(),
            shopify_store: requested.shopify_store.clone(),
            theme_id: "42".to_owned(),
            theme_name: "Synthetic Target".to_owned(),
            expected_name: String::new(),
            role: "unpublished".to_owned(),
            connected_branch: requested.expected_connected_branch.clone(),
            binding_matched: false,
            preview_url: "https://example.myshopify.com?preview_theme_id=42".to_owned(),
            editor_url: "https://example.myshopify.com/admin/themes/42/editor".to_owned(),
        }),
        binding_matched: false,
        readback_paths: Vec::new(),
        steps: vec![artifact],
        remote_write: true,
        requires_confirm: true,
        live_write: false,
        publish_invoked: false,
        cannot_claim: vec!["remote evidence is incomplete".to_owned()],
        deploy_ref: SHA.to_owned(),
        remote_deploy_ref: SHA.to_owned(),
        connected_head_before: String::new(),
        run_id: run_id.to_owned(),
    }
}

fn initialize_git(root: &Path) {
    for arguments in [
        vec!["init"],
        vec!["config", "user.name", "Synthetic Fixture"],
        vec!["config", "user.email", "fixture@example.invalid"],
        vec!["add", "."],
        vec!["commit", "-m", "synthetic fixture"],
    ] {
        let output = Command::new("git")
            .args(arguments)
            .current_dir(root)
            .output()
            .expect("run fixture Git");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create fixture directory");
    for entry in fs::read_dir(source).expect("read fixture directory") {
        let entry = entry.expect("read fixture entry");
        let target = destination.join(entry.file_name());
        if entry.file_type().expect("read fixture type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy fixture file");
        }
    }
}

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).expect("write fake executable");
    let mut permissions = fs::metadata(path).expect("fake metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("mark fake executable");
}
