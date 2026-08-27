#![cfg(unix)]

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use shopify_theme_composer::composition::tree::{TreeKind, freeze_tree};
use shopify_theme_composer::deploy::connected::{
    ConnectedGitCall, ConnectedGitRunner, ConnectedProcessError, SystemConnectedGitRunner,
};
use shopify_theme_composer::deploy::execution::{
    DeploymentStatus, ExecutionAdapter, ExecutionError, ExecutionProcessCall,
    ExecutionProcessContext, ExecutionProcessError, ExecutionProcessOutput, ExecutionProcessRunner,
    ExecutionStatus, ExecutionStepResult, SystemExecutionAdapter, SystemExecutionProcessRunner,
    execute_with_adapter,
};
use shopify_theme_composer::deploy::plan::{Plan, Step, StepId, ThemeCheckMode};
use shopify_theme_composer::deploy::push::{PushGitCall, PushGitOutput, PushGitRunner};
use shopify_theme_composer::deploy::source_gate::{
    HeadIdentityKind, SourceBranchGate, SourceBranchGateStatus,
};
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

struct SequencedGitRunner {
    calls: Vec<ConnectedGitCall>,
    outputs: VecDeque<Result<Vec<u8>, ConnectedProcessError>>,
}

impl ConnectedGitRunner for SequencedGitRunner {
    fn run(&mut self, call: ConnectedGitCall) -> Result<Vec<u8>, ConnectedProcessError> {
        self.calls.push(call);
        self.outputs.pop_front().expect("one sequenced Git output")
    }
}

impl SyncGitRunner for SequencedGitRunner {
    fn run(&mut self, _call: SyncGitCall) -> SyncGitOutput {
        panic!("artifact-only execution must not invoke sync Git")
    }
}

impl PushGitRunner for SequencedGitRunner {
    fn run(&mut self, _call: PushGitCall) -> PushGitOutput {
        panic!("artifact-only execution must not invoke push Git")
    }
}

impl SyncGitRunner for NoGitRunner {
    fn run(&mut self, _call: SyncGitCall) -> SyncGitOutput {
        panic!("artifact step must not invoke sync Git")
    }
}

impl PushGitRunner for NoGitRunner {
    fn run(&mut self, _call: PushGitCall) -> PushGitOutput {
        panic!("artifact and lineage steps must not invoke push Git")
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

#[derive(Default)]
struct RecordedArtifactThenSystemRunner {
    calls: Vec<ExecutionProcessCall>,
}

impl ExecutionProcessRunner for RecordedArtifactThenSystemRunner {
    fn run(&mut self, call: ExecutionProcessCall) -> ExecutionProcessOutput {
        self.calls.push(call.clone());
        if self.calls.len() == 1 {
            ExecutionProcessOutput::success(b"ignored artifact child output\n".to_vec())
        } else {
            SystemExecutionProcessRunner.run(call)
        }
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
        context: shopify_theme_composer::deploy::connected::ConnectedProcessContext::caller(),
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
fn system_process_runner_honors_cancellation_before_spawn_and_after_direct_child_start() {
    let temporary = tempfile::tempdir().expect("create cancellation fixture");
    let script = temporary.path().join("blocking executable");
    write_executable(
        &script,
        r#"#!/bin/sh
set -u
: > "$1"
while :; do :; done
"#,
    );

    let before_marker = temporary.path().join("before.marker");
    let before_context =
        shopify_theme_composer::deploy::connected::ConnectedProcessContext::caller();
    before_context.cancel();
    let before = SystemExecutionProcessRunner.run(ExecutionProcessCall {
        command: vec![
            script.clone().into_os_string(),
            before_marker.clone().into_os_string(),
        ],
        cwd: Some(temporary.path().to_owned()),
        context: before_context,
    });
    assert_eq!(
        before.error,
        Some(ExecutionProcessError::CancelledBeforeSpawn)
    );
    assert!(!before_marker.exists());

    let after_marker = temporary.path().join("after.marker");
    let after_context =
        shopify_theme_composer::deploy::connected::ConnectedProcessContext::caller();
    let cancel_context = after_context.clone();
    let cancel_marker = after_marker.clone();
    let cancellation = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cancel_marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(cancel_marker.exists(), "direct child did not start");
        cancel_context.cancel();
    });
    let started = Instant::now();
    let after = SystemExecutionProcessRunner.run(ExecutionProcessCall {
        command: vec![script.into_os_string(), after_marker.into_os_string()],
        cwd: Some(temporary.path().to_owned()),
        context: after_context,
    });
    cancellation.join().expect("join cancellation trigger");
    assert_eq!(after.error, Some(ExecutionProcessError::Cancelled));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancelled direct child did not return promptly"
    );
}

#[test]
fn artifact_and_lineage_receive_the_same_cancelled_executor_context() {
    let run_id = "generic-executor-context";
    let (_temporary, root, plan, lineage) = produced_lineage_fixture(run_id);
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            ExecutionProcessOutput::success(Vec::new()),
            ExecutionProcessOutput::success(Vec::new()),
        ]),
    };
    let context = ExecutionProcessContext::background();
    context.cancel();
    let mut adapter =
        SystemExecutionAdapter::with_runners_and_context(root, NoGitRunner, process, context);

    let (artifact, artifact_error) = adapter.run_step(&plan.steps[0], &plan);
    assert_eq!(artifact_error, None);
    assert!(artifact.artifact_report.is_some());
    let (lineage_result, lineage_error) = adapter.run_step(&lineage, &plan);
    assert_eq!(lineage_error, None);
    assert!(lineage_result.lineage_report.is_some());

    assert_eq!(adapter.process_runner().calls.len(), 2);
    assert!(
        adapter
            .process_runner()
            .calls
            .iter()
            .all(|call| call.context.is_cancelled())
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
    assert!(!result.runtime_report_reader_attempted);
    assert_eq!(
        result.evidence,
        Some(serde_json::json!({
            "exit_status": 23,
            "failure_phase": "command",
            "process_category": "nonzero",
        }))
    );
    assert!(result.cannot_claim.is_empty());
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
fn artifact_self_child_exit_23_survives_the_serial_executor_and_stops_report_loading() {
    let temporary = tempfile::tempdir().expect("create serial artifact failure fixture");
    let root = temporary.path().join("project");
    fs::create_dir_all(root.join("connected")).expect("create connected fixture root");
    let plan = artifact_plan(&root, "serial-artifact-23");
    let origin = plan.connected_origin.clone();
    let runner = SequencedGitRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            Ok(SHA.as_bytes().to_vec()),
            Ok(plan.deploy_branch.as_bytes().to_vec()),
            Ok(Vec::new()),
            Ok(origin.clone()),
            Ok(origin),
            Ok(SHA.as_bytes().to_vec()),
        ]),
    };
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([ExecutionProcessOutput::failed(
            ExecutionProcessError::Nonzero(Some(23)),
            b"synthetic-credential-sentinel".to_vec(),
        )]),
    };
    let mut adapter = SystemExecutionAdapter::with_runners(root, runner, process);

    let outcome = execute_with_adapter(plan, &mut adapter);

    assert_eq!(outcome.report.status, ExecutionStatus::Failed);
    assert_eq!(outcome.report.deployment_status, DeploymentStatus::Failed);
    assert_eq!(outcome.report.steps.len(), 1);
    assert_eq!(
        outcome.report.steps[0].evidence,
        Some(serde_json::json!({
            "exit_status": 23,
            "failure_phase": "command",
            "process_category": "nonzero",
        }))
    );
    let error = outcome.error.expect("serial artifact child failure");
    assert_eq!(error.observed_exit_code(), Some(23));
    assert_eq!(error.exit_code(), 23);
    assert_eq!(adapter.process_runner().calls.len(), 1);
    assert_eq!(adapter.runner().calls.len(), 6);
    let encoded = serde_json::to_string(&outcome.report).expect("encode safe failure report");
    assert!(!encoded.contains("synthetic-credential-sentinel"));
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
    assert!(result.runtime_report_reader_attempted);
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

#[test]
fn lineage_command_uses_same_generic_boundary_and_withholds_nonzero_output() {
    let run_id = "lineage-command-failure";
    let (_temporary, root, plan) = produced_artifact_fixture(run_id);
    let lineage = lineage_step(&plan);
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            ExecutionProcessOutput::success(b"ignored artifact child output\n".to_vec()),
            ExecutionProcessOutput::failed(
                ExecutionProcessError::Nonzero(Some(23)),
                b"synthetic-lineage-credential-sentinel\n".to_vec(),
            ),
        ]),
    };
    let mut adapter = SystemExecutionAdapter::with_runners(root.clone(), NoGitRunner, process);
    let (artifact_result, artifact_error) = adapter.run_step(&plan.steps[0], &plan);
    assert_eq!(artifact_error, None);
    assert!(artifact_result.artifact_report.is_some());

    let (result, error) = adapter.run_step(&lineage, &plan);

    let error = error.expect("lineage child failure");
    assert_eq!(error.exit_code(), 23);
    assert_eq!(
        result.summary,
        "step artifact-lineage-merge failed during command"
    );
    assert!(!result.runtime_report_reader_attempted);
    assert_eq!(
        result.evidence,
        Some(serde_json::json!({
            "exit_status": 23,
            "failure_phase": "command",
            "process_category": "nonzero",
        }))
    );
    assert!(result.cannot_claim.is_empty());
    assert!(
        !error
            .to_string()
            .contains("synthetic-lineage-credential-sentinel")
    );
    assert_eq!(adapter.process_runner().calls.len(), 2);
    assert_eq!(adapter.process_runner().calls[1].cwd, Some(root));
    assert_eq!(
        adapter.process_runner().calls[1]
            .command
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>(),
        lineage.command
    );
}

#[test]
fn lineage_success_consumes_runtime_and_revalidates_governed_commits() {
    let run_id = "lineage-execution-success";
    let (_temporary, root, plan, lineage) = produced_lineage_fixture(run_id);
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            ExecutionProcessOutput::success(b"ignored artifact child output\n".to_vec()),
            ExecutionProcessOutput::success(b"ignored lineage child output\n".to_vec()),
        ]),
    };
    let mut adapter = SystemExecutionAdapter::with_runners(root.clone(), NoGitRunner, process);
    let (artifact_result, artifact_error) = adapter.run_step(&plan.steps[0], &plan);
    assert_eq!(artifact_error, None);
    assert!(artifact_result.artifact_report.is_some());

    let (result, error) = adapter.run_step(&lineage, &plan);

    assert_eq!(error, None);
    assert_eq!(result.summary, "Governed artifact lineage validated");
    assert!(result.runtime_report_reader_attempted);
    let report = result.lineage_report.expect("typed lineage report");
    assert_eq!(report.store, "alpha-store");
    assert_eq!(report.current_branch, plan.deploy_branch);
    assert_eq!(report.parent_commit, plan.deploy_ref);
    assert_eq!(report.readback_base, plan.remote_deploy_ref);
    assert!(report.deploy_commit.as_deref().is_some_and(full_sha));
    assert!(report.lineage_commit.as_deref().is_some_and(full_sha));
    assert!(report.artifact_commit.as_deref().is_some_and(full_sha));
    assert_eq!(result.deploy_commit, report.deploy_commit);
    assert_eq!(result.artifact_commit, report.artifact_commit);
    assert_eq!(result.lineage_commit, report.lineage_commit);
    assert_eq!(result.lineage_outcome, report.outcome);
    assert_eq!(
        result.readback_paths,
        report.readback_paths.clone().unwrap()
    );
    let evidence = result
        .evidence
        .as_ref()
        .and_then(serde_json::Value::as_object)
        .expect("lineage evidence");
    assert_eq!(
        evidence.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "artifact_commit",
            "artifact_root_sha256",
            "deploy_commit",
            "lineage_commit",
            "outcome",
            "parent_commit",
            "readback_base",
            "readback_paths",
            "readback_paths_withheld",
            "source_commit",
        ]
    );
    assert_eq!(evidence["readback_paths_withheld"], false);
    let encoded = serde_json::to_string(&result.evidence).expect("encode lineage evidence");
    assert!(!encoded.contains("ignored lineage child output"));
}

#[test]
fn lineage_source_binding_rejects_only_after_child_creates_local_residue() {
    let run_id = "late-lineage-source-binding";
    let (_temporary, root, mut plan) = produced_artifact_fixture(run_id);
    let source_a = plan
        .source_branch_gate
        .as_ref()
        .and_then(|gate| gate.head.clone())
        .expect("frozen source A");
    let source_tree = git_stdout(&root, &["rev-parse", "HEAD^{tree}"]);
    let source_b = git_stdout(
        &root,
        &[
            "commit-tree",
            &source_tree,
            "-p",
            &source_a,
            "-m",
            "synthetic alternate source",
        ],
    );
    assert_ne!(source_b, source_a);
    rewrite_manifest(&root, run_id, |manifest| {
        manifest["source_commit"] = serde_json::json!(source_b);
    });

    let connected = root.parent().expect("fixture parent").join("connected");
    copy_tree(&root.join("dist/alpha-store"), &connected);
    fs::write(
        connected.join("layout/theme.liquid"),
        b"synthetic older connected theme\n",
    )
    .expect("write older connected theme");
    let parent = initialize_connected_git(&connected, &plan.deploy_branch, &source_a);
    plan.connected_root = connected.to_string_lossy().into_owned();
    plan.deploy_ref = parent.clone();
    plan.remote_deploy_ref = parent.clone();
    plan.connected_head_before = parent.clone();
    let lineage = lineage_step(&plan);
    let mut adapter = SystemExecutionAdapter::with_runners(
        root.clone(),
        NoGitRunner,
        RecordedArtifactThenSystemRunner::default(),
    );
    let (artifact, artifact_error) = adapter.run_step(&plan.steps[0], &plan);
    assert_eq!(artifact_error, None);
    assert!(artifact.artifact_report.is_some());
    assert_eq!(git_stdout(&connected, &["rev-parse", "HEAD"]), parent);

    let (result, error) = adapter.run_step(&lineage, &plan);

    assert_lineage_internal_failure((result, error), "report-binding", "validation", &source_b);
    assert_eq!(adapter.process_runner().calls.len(), 2);
    assert_eq!(
        adapter.process_runner().calls[1]
            .command
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>(),
        lineage.command
    );
    assert_ne!(git_stdout(&connected, &["rev-parse", "HEAD"]), parent);
    let report: serde_json::Value = serde_json::from_slice(
        &fs::read(lineage_report_path(&root, run_id)).expect("read residual lineage report"),
    )
    .expect("decode residual lineage report");
    assert_eq!(report["source_commit"], source_b);
}

#[test]
fn system_adapter_pushes_governed_lineage_only_to_an_isolated_local_bare_remote() {
    let run_id = "local-push-success";
    let (_temporary, root, plan, lineage) = produced_lineage_fixture(run_id);
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            ExecutionProcessOutput::success(b"ignored artifact child output\n".to_vec()),
            ExecutionProcessOutput::success(b"ignored lineage child output\n".to_vec()),
        ]),
    };
    let mut adapter = SystemExecutionAdapter::with_runners(root, SystemConnectedGitRunner, process);
    let (artifact, artifact_error) = adapter.run_step(&plan.steps[0], &plan);
    assert_eq!(artifact_error, None);
    assert!(artifact.artifact_report.is_some());
    let (lineage_result, lineage_error) = adapter.run_step(&lineage, &plan);
    assert_eq!(lineage_error, None);
    let deploy_commit = lineage_result
        .deploy_commit
        .expect("governed deploy commit");
    let push = governed_push_step(&plan, &deploy_commit);

    let (result, error) = adapter.run_step(&push, &plan);

    assert_eq!(error, None);
    assert_eq!(
        result.summary,
        "Deploy branch push and post-push remote-ref verification passed"
    );
    assert_eq!(
        result.pushed_ref.as_deref(),
        Some(format!("origin/{}", plan.deploy_branch).as_str())
    );
    let report = result.push_report.expect("typed push success report");
    assert_eq!(report.deploy_commit, deploy_commit);
    assert_eq!(report.remote_sha, deploy_commit);
    let remote = git_stdout(
        Path::new(&plan.connected_root),
        &[
            "ls-remote",
            "--refs",
            "origin",
            &format!("refs/heads/{}", plan.deploy_branch),
        ],
    );
    assert_eq!(
        remote.split_whitespace().next(),
        Some(deploy_commit.as_str())
    );
}

#[test]
fn system_adapter_passes_caller_cancellation_to_push_preflight_without_remote_write() {
    let run_id = "local-push-cancelled";
    let (_temporary, root, plan, lineage) = produced_lineage_fixture(run_id);
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            ExecutionProcessOutput::success(Vec::new()),
            ExecutionProcessOutput::success(Vec::new()),
        ]),
    };
    let context = ExecutionProcessContext::background();
    let mut adapter = SystemExecutionAdapter::with_runners_and_context(
        root,
        SystemConnectedGitRunner,
        process,
        context.clone(),
    );
    let (artifact, artifact_error) = adapter.run_step(&plan.steps[0], &plan);
    assert_eq!(artifact_error, None);
    assert!(artifact.artifact_report.is_some());
    let (lineage_result, lineage_error) = adapter.run_step(&lineage, &plan);
    assert_eq!(lineage_error, None);
    let deploy_commit = lineage_result
        .deploy_commit
        .expect("governed deploy commit");
    context.cancel();

    let (result, error) = adapter.run_step(&governed_push_step(&plan, &deploy_commit), &plan);

    assert!(error.is_some());
    assert!(result.push_report.is_none());
    assert_eq!(
        result.evidence,
        Some(serde_json::json!({
            "failure_phase": "remote-preflight",
            "process_category": "cancelled",
        }))
    );
    let remote = git_stdout(
        Path::new(&plan.connected_root),
        &[
            "ls-remote",
            "--refs",
            "origin",
            &format!("refs/heads/{}", plan.deploy_branch),
        ],
    );
    assert_eq!(
        remote.split_whitespace().next(),
        Some(plan.remote_deploy_ref.as_str())
    );
}

#[test]
fn lineage_consumer_failures_keep_empty_domain_evidence_and_exact_phase() {
    let (_temporary, root, plan, lineage) = produced_lineage_fixture("lineage-status");
    rewrite_lineage_manifest(&root, "lineage-status", |manifest| {
        manifest["status"] = serde_json::json!("failed");
        manifest["error"] = serde_json::json!("synthetic-lineage-runtime-sentinel");
    });
    assert_lineage_internal_failure(
        run_recorded_lineage(&root, &plan, &lineage),
        "runtime-report-load",
        "validation",
        "synthetic-lineage-runtime-sentinel",
    );

    let (_temporary, root, plan, lineage) = produced_lineage_fixture("lineage-decode");
    let invalid = b"{synthetic-lineage-decode-sentinel";
    rewrite_lineage_report(&root, "lineage-decode", invalid);
    assert_lineage_internal_failure(
        run_recorded_lineage(&root, &plan, &lineage),
        "report-decode",
        "decode",
        "synthetic-lineage-decode-sentinel",
    );

    let (_temporary, root, plan, lineage) = produced_lineage_fixture("lineage-binding");
    mutate_lineage_report(&root, "lineage-binding", |report| {
        report["parent_commit"] = serde_json::json!("e".repeat(40));
    });
    assert_lineage_internal_failure(
        run_recorded_lineage(&root, &plan, &lineage),
        "report-binding",
        "validation",
        &"e".repeat(40),
    );

    let (_temporary, root, plan, lineage) = produced_lineage_fixture("lineage-governed");
    mutate_lineage_report(&root, "lineage-governed", |report| {
        report["lineage_commit"] = serde_json::json!("e".repeat(40));
    });
    assert_lineage_internal_failure(
        run_recorded_lineage(&root, &plan, &lineage),
        "governed-commit-validation",
        "validation",
        &"e".repeat(40),
    );

    let (_temporary, root, plan, lineage) = produced_lineage_fixture("lineage-paths");
    mutate_lineage_report(&root, "lineage-paths", |report| {
        report["readback_paths"] = serde_json::json!([]);
    });
    assert_lineage_internal_failure(
        run_recorded_lineage(&root, &plan, &lineage),
        "readback-path-authority",
        "validation",
        "layout/theme.liquid",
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
    let source_head = git_stdout(&root, &["rev-parse", "HEAD"]);
    let source_branch = git_stdout(&root, &["branch", "--show-current"]);
    let mut plan = artifact_plan(&root, run_id);
    plan.source_branch_gate = Some(SourceBranchGate {
        expected_branch: source_branch.clone(),
        current_branch: Some(source_branch.clone()),
        current_branch_matched: true,
        origin_ref: format!("origin/{source_branch}"),
        head: Some(source_head.clone()),
        origin_head: Some(source_head),
        head_identity_kind: HeadIdentityKind::CanonicalPair,
        head_matches_origin: true,
        worktree_clean: true,
        ahead_count: 0,
        behind_count: 0,
        main_origin_ref: None,
        main_head: None,
        main_head_canonical: None,
        main_ancestor: None,
        status: SourceBranchGateStatus::Passed,
    });
    (temporary, root, plan)
}

fn produced_lineage_fixture(run_id: &str) -> (tempfile::TempDir, PathBuf, Plan, Step) {
    let (temporary, root, mut plan) = produced_artifact_fixture(run_id);
    let connected = root.parent().expect("fixture parent").join("connected");
    copy_tree(&root.join("dist/alpha-store"), &connected);
    fs::write(
        connected.join("layout/theme.liquid"),
        b"synthetic older connected theme\n",
    )
    .expect("write older connected theme");
    let source_commit = plan
        .source_branch_gate
        .as_ref()
        .and_then(|gate| gate.head.as_deref())
        .expect("frozen source commit");
    let parent = initialize_connected_git(&connected, &plan.deploy_branch, source_commit);
    let remote = root.parent().expect("fixture parent").join("remote.git");
    initialize_local_bare_remote(&connected, &remote, &plan.deploy_branch);
    plan.connected_root = connected.to_string_lossy().into_owned();
    plan.connected_origin = remote.to_string_lossy().into_owned().into_bytes();
    plan.connected_push_urls = vec![plan.connected_origin.clone()];
    plan.deploy_ref = parent.clone();
    plan.remote_deploy_ref = parent.clone();
    plan.connected_head_before = parent;
    let lineage = lineage_step(&plan);
    let producer = Command::new(BINARY)
        .args(&lineage.command[1..])
        .current_dir(&root)
        .output()
        .expect("run local lineage producer");
    assert!(
        producer.status.success(),
        "{}",
        String::from_utf8_lossy(&producer.stderr)
    );
    (temporary, root, plan, lineage)
}

fn governed_push_step(plan: &Plan, deploy_commit: &str) -> Step {
    Step {
        id: StepId::Push,
        command: vec![
            "git".to_owned(),
            "-C".to_owned(),
            plan.connected_root.clone(),
            "push".to_owned(),
            "origin".to_owned(),
            format!("{deploy_commit}:refs/heads/{}", plan.deploy_branch),
        ],
        remote_write: true,
        required: true,
        summary: "planned push".to_owned(),
        status: None,
        evidence: None,
    }
}

fn initialize_local_bare_remote(connected: &Path, remote: &Path, branch: &str) {
    let output = Command::new("git")
        .args([
            "init",
            "--bare",
            remote.to_str().expect("UTF-8 bare remote"),
        ])
        .output()
        .expect("initialize local bare remote");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for arguments in [
        vec![
            "remote",
            "add",
            "origin",
            remote.to_str().expect("UTF-8 bare remote"),
        ],
        vec!["push", "origin", branch],
    ] {
        let output = Command::new("git")
            .args(arguments)
            .current_dir(connected)
            .output()
            .expect("configure isolated local remote");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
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

fn run_recorded_lineage(
    root: &Path,
    plan: &Plan,
    lineage: &Step,
) -> (ExecutionStepResult, Option<ExecutionError>) {
    let process = RecordingProcessRunner {
        calls: Vec::new(),
        outputs: VecDeque::from([
            ExecutionProcessOutput::success(b"ignored artifact child output\n".to_vec()),
            ExecutionProcessOutput::success(b"ignored lineage child output\n".to_vec()),
        ]),
    };
    let mut adapter =
        SystemExecutionAdapter::with_runners(root.to_path_buf(), NoGitRunner, process);
    let (artifact_result, artifact_error) = adapter.run_step(&plan.steps[0], plan);
    assert_eq!(artifact_error, None);
    assert!(artifact_result.artifact_report.is_some());
    adapter.run_step(lineage, plan)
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
    assert!(result.runtime_report_reader_attempted);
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

fn assert_lineage_internal_failure(
    outcome: (ExecutionStepResult, Option<ExecutionError>),
    phase: &str,
    category: &str,
    withheld: &str,
) {
    let (result, error) = outcome;
    assert_eq!(
        result.summary,
        format!("step artifact-lineage-merge failed during {phase}")
    );
    assert_eq!(
        result.evidence,
        Some(serde_json::json!({
            "failure_phase": phase,
            "process_category": category,
        }))
    );
    assert!(result.lineage_report.is_none());
    assert!(result.runtime_report_reader_attempted);
    let visible = format!(
        "{}\n{}",
        error.expect("lineage internal failure"),
        serde_json::to_string(&result.evidence).expect("encode lineage failure evidence")
    );
    assert!(!visible.contains(withheld));
    assert!(!visible.contains("ignored lineage child output"));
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

fn rewrite_lineage_manifest(
    root: &Path,
    run_id: &str,
    mutate: impl FnOnce(&mut serde_json::Value),
) {
    let path = root
        .join(".runtime/deploy-lineage/alpha-store")
        .join(run_id)
        .join("run-manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("read lineage runtime manifest"))
            .expect("decode lineage runtime manifest");
    mutate(&mut manifest);
    let mut body = serde_json::to_vec_pretty(&manifest).expect("encode lineage runtime manifest");
    body.push(b'\n');
    fs::write(path, body).expect("write lineage runtime manifest");
}

fn lineage_report_path(root: &Path, run_id: &str) -> PathBuf {
    root.join(".runtime/deploy-lineage/alpha-store")
        .join(run_id)
        .join("reports/deploy-lineage.json")
}

fn mutate_lineage_report(root: &Path, run_id: &str, mutate: impl FnOnce(&mut serde_json::Value)) {
    let path = lineage_report_path(root, run_id);
    let mut report: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("read lineage report"))
            .expect("decode lineage report");
    mutate(&mut report);
    let mut body = serde_json::to_vec_pretty(&report).expect("encode lineage report");
    body.push(b'\n');
    rewrite_lineage_report(root, run_id, &body);
}

fn rewrite_lineage_report(root: &Path, run_id: &str, body: &[u8]) {
    fs::write(lineage_report_path(root, run_id), body).expect("write lineage report");
    rewrite_lineage_manifest(root, run_id, |manifest| {
        let registration = manifest["artifacts"]
            .as_array_mut()
            .expect("lineage runtime artifacts")
            .iter_mut()
            .find(|artifact| artifact["path"] == "reports/deploy-lineage.json")
            .expect("lineage report registration");
        registration["sha256"] = serde_json::json!(sha256_hex(body));
        registration["size_bytes"] = serde_json::json!(body.len());
    });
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
        connected_origin: b"ssh://synthetic@example.invalid/theme.git".to_vec(),
        connected_push_urls: vec![b"ssh://synthetic@example.invalid/theme.git".to_vec()],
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

fn lineage_step(plan: &Plan) -> Step {
    Step {
        id: StepId::ArtifactLineageMerge,
        command: vec![
            BINARY.to_owned(),
            "deploy-lineage-merge".to_owned(),
            "--store".to_owned(),
            plan.store.clone(),
            "--root".to_owned(),
            plan.project_root.to_string_lossy().into_owned(),
            "--dist".to_owned(),
            plan.dist_root.clone(),
            "--connected-root".to_owned(),
            plan.connected_root.clone(),
            "--expected-branch".to_owned(),
            plan.deploy_branch.clone(),
            "--artifact-evidence".to_owned(),
            format!(
                ".runtime/deploy-plan/{}/{}/reports/deploy-plan.json",
                plan.store, plan.run_id
            ),
            "--expected-parent".to_owned(),
            plan.deploy_ref.clone(),
            "--readback-base".to_owned(),
            plan.remote_deploy_ref.clone(),
            "--run-id".to_owned(),
            plan.run_id.clone(),
            "--json".to_owned(),
        ],
        remote_write: false,
        required: true,
        summary: "planned lineage".to_owned(),
        status: None,
        evidence: None,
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

fn initialize_connected_git(root: &Path, branch: &str, source_commit: &str) -> String {
    let old_hash = freeze_tree(root, TreeKind::Source)
        .expect("freeze connected theme")
        .root_sha256
        .expect("connected theme root hash");
    for arguments in [
        vec!["init", "-b", branch],
        vec!["config", "user.name", "Synthetic Integrator"],
        vec!["config", "user.email", "integrator@example.invalid"],
        vec!["add", "."],
        vec!["commit", "-m", "synthetic connected base"],
    ] {
        let output = Command::new("git")
            .args(arguments)
            .current_dir(root)
            .output()
            .expect("run connected fixture Git");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let base = git_stdout(root, &["rev-parse", "HEAD"]);
    let tree = git_stdout(root, &["rev-parse", "HEAD^{tree}"]);
    let artifact = git_with_input(
        root,
        &["commit-tree", &tree],
        artifact_message("alpha-store", source_commit, &old_hash).as_bytes(),
    );
    let parent = git_with_input(
        root,
        &["commit-tree", &tree, "-p", &base, "-p", &artifact],
        deploy_message("alpha-store", branch, &artifact, &old_hash, source_commit).as_bytes(),
    );
    git_stdout(
        root,
        &["update-ref", &format!("refs/heads/{branch}"), &parent],
    );
    assert_eq!(git_stdout(root, &["status", "--porcelain"]), "");
    parent
}

fn git_stdout(root: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .output()
        .expect("run fixture Git query");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 fixture Git output")
        .trim()
        .to_owned()
}

fn git_with_input(root: &Path, arguments: &[&str], input: &[u8]) -> String {
    let mut child = Command::new("git")
        .args(arguments)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start fixture Git with stdin");
    child
        .stdin
        .take()
        .expect("fixture Git stdin")
        .write_all(input)
        .expect("write fixture Git stdin");
    let output = child.wait_with_output().expect("wait fixture Git");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 fixture Git output")
        .trim()
        .to_owned()
}

fn artifact_message(store: &str, source: &str, root_hash: &str) -> String {
    format!(
        "build(artifact): materialize {store} theme\n\nShopify-Theme-Composer-Artifact-Lineage-Version: 1\nShopify-Theme-Composer-Artifact-Store: {store}\nShopify-Theme-Composer-Artifact-Source: {source}\nShopify-Theme-Composer-Artifact-Root-SHA256: {root_hash}\n"
    )
}

fn deploy_message(
    store: &str,
    branch: &str,
    artifact: &str,
    root_hash: &str,
    source: &str,
) -> String {
    format!(
        "chore(deploy): merge {store} artifact lineage\n\nShopify-Theme-Composer-Deploy-Lineage-Version: 1\nShopify-Theme-Composer-Deploy-Lineage-Store: {store}\nShopify-Theme-Composer-Deploy-Lineage-Branch: {branch}\nShopify-Theme-Composer-Deploy-Lineage-Artifact: {artifact}\nShopify-Theme-Composer-Deploy-Lineage-Artifact-Root-SHA256: {root_hash}\nShopify-Theme-Composer-Deploy-Lineage-Source: {source}\nShopify-Theme-Composer-Deploy-Lineage-Bootstrap: false\n"
    )
}

fn full_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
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
