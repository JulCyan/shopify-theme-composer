#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};
use shopify_theme_composer::deploy::artifact::read_evidence;

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Sandbox {
    _directory: tempfile::TempDir,
    root: PathBuf,
    tools: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("create deploy artifact sandbox");
        let root = directory.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        let root = fs::canonicalize(root).expect("canonical project root");
        let tools = directory.path().join("tools");
        let git_dir = directory.path().join("git-dir");
        let common_dir = directory.path().join("git-common-dir");
        fs::create_dir(&tools).expect("create fake tool directory");
        fs::create_dir(&git_dir).expect("create fake Git directory");
        fs::create_dir(&common_dir).expect("create fake common directory");
        let git_dir = fs::canonicalize(git_dir).expect("canonical fake Git directory");
        let common_dir = fs::canonicalize(common_dir).expect("canonical fake common directory");
        write_executable(
            &tools.join("git"),
            r#"#!/bin/sh
set -u
tool_dir=${0%/*}
if IFS= read -r ignored; then stdin_state=data; else stdin_state=eof; fi
{
  printf '%s' "$stdin_state"
  for argument in "$@"; do printf '\t%s' "$argument"; done
  printf '\n'
} >> "$tool_dir/git-log"
call=$(wc -l < "$tool_dir/git-log" | tr -d ' ')
case "$*" in
  *" rev-parse HEAD")
    if [ "${FAKE_POST_REV_ERROR:-}" = "1" ] && [ "$call" = "8" ]; then
      exit 23
    elif [ "${FAKE_POST_NONCANONICAL:-}" = "1" ] && [ "$call" = "8" ]; then
      printf '%s\n' 'not-a-canonical-revision'
    elif [ "${FAKE_POST_DRIFT:-}" = "1" ] && [ "$call" = "8" ]; then
      printf '%s\n' 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
    else
      printf '%s\n' 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
    fi
    ;;
  *" status --porcelain")
    if [ "${FAKE_POST_STATUS_ERROR:-}" = "1" ] && [ "$call" = "9" ]; then
      exit 23
    elif [ "${FAKE_INITIAL_DIRTY:-}" = "1" ] && [ "$call" = "2" ]; then
      printf '%s\n' ' M synthetic.txt'
    elif [ "${FAKE_POST_DIRTY:-}" = "1" ] && [ "$call" = "9" ]; then
      printf '   \n'
    elif [ "${FAKE_POST_BRANCH_START_ERROR:-}" = "1" ] && [ "$call" = "9" ]; then
      mv "$0" "$0.disabled"
    fi
    ;;
  *" symbolic-ref --quiet HEAD")
    if [ "${FAKE_INITIAL_DETACHED:-}" = "1" ] && [ "$call" = "3" ]; then
      exit 23
    elif [ "${FAKE_POST_BRANCH_ERROR:-}" = "1" ] && [ "$call" = "10" ]; then
      exit 23
    fi
    printf '%s\n' 'refs/heads/dev'
    ;;
  *" rev-parse --show-toplevel") printf '%s\n' "$COMPOSER_PROJECT_ROOT" ;;
  *" rev-parse --absolute-git-dir") printf '%s\n' "$COMPOSER_GIT_DIR" ;;
  *" rev-parse --path-format=absolute --git-common-dir") printf '%s\n' "$COMPOSER_COMMON_DIR" ;;
  *" rev-parse --show-object-format=storage") printf '%s\n' 'sha1' ;;
  *) printf '%s\n' 'unexpected fake Git invocation' >&2; exit 97 ;;
esac
if [ "${FAKE_CORRUPT_RUNTIME_CALL:-}" = "$call" ]; then
  printf '{}\n' > "$COMPOSER_PROJECT_ROOT/.runtime/deploy-plan/alpha-store/$COMPOSER_RUN_ID/run-manifest.json"
fi
"#,
        );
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
            git_dir,
            common_dir,
        }
    }

    fn command(&self, run_id: &str, json: bool) -> Command {
        self.command_with_out(run_id, json, "dist/alpha-store")
    }

    fn command_with_out(&self, run_id: &str, json: bool, out: &str) -> Command {
        let mut path = self.tools.as_os_str().to_owned();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut command = Command::new(BINARY);
        command.args([
            "deploy-plan",
            "--root",
            self.root.to_str().expect("UTF-8 root"),
            "--store",
            "alpha-store",
            "--out",
            out,
            "--run-id",
            run_id,
        ]);
        if json {
            command.arg("--json");
        }
        command.env("PATH", path);
        command.env("COMPOSER_PROJECT_ROOT", &self.root);
        command.env("COMPOSER_GIT_DIR", &self.git_dir);
        command.env("COMPOSER_COMMON_DIR", &self.common_dir);
        command.env("COMPOSER_RUN_ID", run_id);
        command
    }

    fn run(&self, run_id: &str, json: bool) -> Output {
        self.command(run_id, json)
            .output()
            .expect("run deploy-plan CLI")
    }

    fn runtime_root(&self, run_id: &str) -> PathBuf {
        self.root
            .join(".runtime/deploy-plan/alpha-store")
            .join(run_id)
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
fn actual_deploy_plan_materializes_governed_artifact_and_two_runtime_evidence_files() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("artifact-json", true);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    assert_eq!(sandbox.shopify_calls(), 0);
    assert_eq!(sandbox.git_calls().len(), 10);
    assert!(sandbox.git_calls().iter().all(|call| call[0] == "eof"));

    let artifact = sandbox.root.join("dist/alpha-store");
    assert!(artifact.join("layout/theme.liquid").is_file());
    assert!(artifact.join("templates/product.json").is_file());

    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("merged report JSON");
    assert_eq!(merged["capability"], "deploy-plan");
    assert_eq!(merged["store"], "alpha-store");
    assert_eq!(merged["run_id"], "artifact-json");
    assert_eq!(merged["remote_write"], false);
    assert_eq!(merged["artifact_published"], true);
    assert_eq!(merged["overlay_evaluation"]["purpose"], "deploy");
    assert_eq!(merged["overlay_evaluation"]["deliverable"], true);
    assert_eq!(merged["overlay_governance"]["schema_version"], 1);
    assert_eq!(
        merged["overlay_governance"]["blocking_findings"],
        serde_json::json!([])
    );
    assert!(!stdout.contains("evidence_finalize"));

    let runtime = sandbox.runtime_root("artifact-json");
    let report_bytes =
        fs::read(runtime.join("reports/deploy-plan.json")).expect("read deploy-plan report");
    let report_text = String::from_utf8(report_bytes.clone()).expect("UTF-8 report");
    assert!(report_text.starts_with("{\n  \"store\""));
    assert!(!report_text.contains("\"capability\""));
    let report: serde_json::Value = serde_json::from_str(&report_text).expect("report JSON");
    assert_eq!(
        top_level_keys(&report_text),
        [
            "store",
            "shopify_store",
            "store_status",
            "source_root",
            "store_root",
            "output_root",
            "overlay_jsons",
            "registry_stores",
            "allowed_root_dirs",
            "theme_root_dirs",
            "overlays_enabled",
            "overlays_root",
            "overlays_manifest_id",
            "overlays_mode",
            "overlay_file_count",
            "overlay_files",
            "overlay_evaluation",
            "overlay_governance",
            "artifact_root_algorithm",
            "artifact_root_sha256",
            "control_file_leaks",
            "artifact_published",
            "remote_write",
            "runtime_root",
            "report_path",
        ]
    );
    assert_eq!(
        report["theme_root_dirs"],
        serde_json::json!(["config", "layout", "snippets", "templates"])
    );
    assert_eq!(
        report["runtime_root"],
        ".runtime/deploy-plan/alpha-store/artifact-json"
    );
    assert_eq!(
        report["report_path"],
        ".runtime/deploy-plan/alpha-store/artifact-json/reports/deploy-plan.json"
    );

    let evaluation_ref = report["overlay_governance"]["evaluation_ref"]
        .as_str()
        .expect("evaluation ref");
    let evaluation = fs::read(sandbox.root.join(evaluation_ref)).expect("read evaluation");
    let evaluation_sha = hex(&Sha256::digest(&evaluation));
    assert_eq!(
        report["overlay_governance"]["evaluation_sha256"],
        evaluation_sha
    );
    assert!(evaluation.ends_with(b"\n"));
    let evaluation_value: serde_json::Value =
        serde_json::from_slice(&evaluation).expect("evaluation JSON");
    assert_eq!(evaluation_value, report["overlay_evaluation"]);

    let manifest =
        fs::read_to_string(runtime.join("run-manifest.json")).expect("read runtime manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(manifest["status"], "succeeded");
    assert_eq!(manifest["remote_write"], false);
    assert_eq!(manifest["source_commit"], SHA);
    let artifacts = manifest["artifacts"].as_array().expect("runtime artifacts");
    assert_eq!(artifacts.len(), 2);
    assert!(
        artifacts[0]["path"]
            .as_str()
            .unwrap()
            .starts_with("evaluations/")
    );
    assert_eq!(artifacts[0]["role"], "evaluation");
    assert_eq!(artifacts[1]["path"], "reports/deploy-plan.json");
    assert_eq!(artifacts[1]["role"], "report");

    let loaded = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/artifact-json/reports/deploy-plan.json"),
    )
    .expect("consume governed deploy evidence");
    assert_eq!(loaded.store, "alpha-store");
    assert_eq!(
        loaded.artifact_root_sha256,
        report["artifact_root_sha256"]
            .as_str()
            .expect("report artifact root")
    );
}

#[test]
fn deploy_plan_production_entrypoint_encodes_merged_json_after_real_finalizer_precheck_failure() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .command("artifact-finalizer-failure", true)
        .env("FAKE_CORRUPT_RUNTIME_CALL", "10")
        .output()
        .expect("run deploy-plan finalizer failure");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 deploy-plan merged stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 deploy-plan finalizer stderr");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("deploy-plan merged JSON");
    assert_eq!(merged["capability"], "deploy-plan");
    assert_eq!(merged["run_id"], "artifact-finalizer-failure");
    assert_eq!(merged["artifact_published"], true);
    assert!(stderr.contains("runtime manifest parity mismatch"));
    let runtime = sandbox.runtime_root("artifact-finalizer-failure");
    assert!(!runtime.join("reports/deploy-plan.json").exists());
    assert_eq!(
        fs::read(runtime.join("run-manifest.json")).expect("read corrupt deploy-plan manifest"),
        b"{}\n"
    );
}

#[test]
fn evidence_reader_accepts_go_case_folded_duplicate_known_field_with_last_value_winning() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("case-folded-report", true);
    assert!(output.status.success());

    rewrite_report_and_manifest(&sandbox, "case-folded-report", |body| {
        body.replacen(
            "  \"store\": \"alpha-store\",",
            "  \"STORE\": \"wrong-store\",\n  \"store\": \"alpha-store\",",
            1,
        )
    });

    let loaded = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/case-folded-report/reports/deploy-plan.json"),
    )
    .expect("Go-compatible case-folded duplicate should decode");
    assert_eq!(loaded.store, "alpha-store");
}

#[test]
fn evidence_reader_rejects_report_bytes_artifact_tree_failed_run_and_implicit_latest() {
    let report_drift = Sandbox::new();
    assert!(report_drift.run("report-drift", true).status.success());
    let report_path = report_drift
        .runtime_root("report-drift")
        .join("reports/deploy-plan.json");
    fs::OpenOptions::new()
        .append(true)
        .open(&report_path)
        .expect("open report for mutation")
        .write_all(b" ")
        .expect("mutate report bytes");
    let error = read_evidence(&report_drift.root, "alpha-store", &report_path)
        .expect_err("report byte drift must be rejected");
    assert!(error.to_string().contains("artifact identity mismatch"));

    let artifact_drift = Sandbox::new();
    assert!(artifact_drift.run("artifact-drift", true).status.success());
    fs::OpenOptions::new()
        .append(true)
        .open(
            artifact_drift
                .root
                .join("dist/alpha-store/layout/theme.liquid"),
        )
        .expect("open artifact for mutation")
        .write_all(b"drift")
        .expect("mutate artifact bytes");
    let error = read_evidence(
        &artifact_drift.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/artifact-drift/reports/deploy-plan.json"),
    )
    .expect_err("artifact tree drift must be rejected");
    assert!(error.to_string().contains("actual deploy artifact root"));

    let failed_run = Sandbox::new();
    let failed = failed_run
        .command("failed-evidence", true)
        .env("FAKE_POST_DRIFT", "1")
        .output()
        .expect("produce failed deploy-plan runtime");
    assert_eq!(failed.status.code(), Some(1));
    let error = read_evidence(
        &failed_run.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/failed-evidence/reports/deploy-plan.json"),
    )
    .expect_err("failed runtime must not become deploy evidence");
    assert!(error.to_string().contains("status"));

    let error = read_evidence(&failed_run.root, "alpha-store", Path::new(""))
        .expect_err("implicit latest evidence must be forbidden");
    assert!(error.to_string().contains("latest fallback is forbidden"));
}

#[test]
fn evidence_reader_rejects_final_symlink_and_outside_path_before_consumption() {
    let symlinked = Sandbox::new();
    assert!(symlinked.run("final-symlink", true).status.success());
    let report = symlinked
        .runtime_root("final-symlink")
        .join("reports/deploy-plan.json");
    let retained = report.with_extension("synthetic-retained");
    fs::rename(&report, &retained).expect("retain report before symlink replacement");
    symlink(&retained, &report).expect("replace final report with symlink");
    let error = read_evidence(&symlinked.root, "alpha-store", &report)
        .expect_err("final report symlink must fail before runtime consumption");
    assert!(error.to_string().contains("must not be a symlink"));

    let outside = tempfile::tempdir().expect("outside evidence root");
    let outside_report = outside.path().join("deploy-plan.json");
    fs::write(&outside_report, b"{}\n").expect("write outside evidence");
    let error = read_evidence(&symlinked.root, "alpha-store", &outside_report)
        .expect_err("outside evidence must fail before runtime consumption");
    assert!(error.to_string().contains("outside the project root"));
}

#[test]
fn evidence_reader_enforces_authority_fields_but_accepts_evidence_only_co_mutation() {
    type Mutator = fn(&mut serde_json::Value);

    let sandbox = Sandbox::new();
    assert!(sandbox.run("authority-matrix", true).status.success());
    let runtime = sandbox.runtime_root("authority-matrix");
    let report_path = runtime.join("reports/deploy-plan.json");
    let manifest_path = runtime.join("run-manifest.json");
    let baseline_report = fs::read(&report_path).expect("read authority baseline report");
    let baseline_manifest = fs::read(&manifest_path).expect("read authority baseline manifest");
    let evidence =
        Path::new(".runtime/deploy-plan/alpha-store/authority-matrix/reports/deploy-plan.json");

    let authoritative: &[(&str, Mutator)] = &[
        ("store", |value| {
            value["store"] = serde_json::json!("beta-store")
        }),
        ("output root", |value| {
            value["output_root"] = serde_json::json!("dist/missing-store")
        }),
        ("remote write", |value| {
            value["remote_write"] = serde_json::json!(true)
        }),
        ("published", |value| {
            value["artifact_published"] = serde_json::json!(false)
        }),
        ("overlay enabled", |value| {
            value["overlays_enabled"] = serde_json::json!(false)
        }),
        ("manifest projection", |value| {
            value["overlays_manifest_id"] = serde_json::json!("neutral-drift")
        }),
        ("file count projection", |value| {
            value["overlay_file_count"] = serde_json::json!(-1)
        }),
        ("file projection", |value| {
            value["overlay_files"] = serde_json::json!(["sections/drift.liquid"])
        }),
        ("embedded evaluation", |value| {
            value["overlay_evaluation"]["store"] = serde_json::json!("beta-store")
        }),
        ("governance", |value| {
            value["overlay_governance"]["store"] = serde_json::json!("beta-store")
        }),
        ("artifact algorithm", |value| {
            value["artifact_root_algorithm"] = serde_json::json!("other-algorithm")
        }),
        ("artifact hash", |value| {
            value["artifact_root_sha256"] = serde_json::json!("0".repeat(64))
        }),
        ("control leaks", |value| {
            value["control_file_leaks"] = serde_json::json!(["config/unsafe.json"])
        }),
    ];
    for (name, mutate) in authoritative {
        fs::write(&report_path, &baseline_report).expect("restore authority report");
        fs::write(&manifest_path, &baseline_manifest).expect("restore authority manifest");
        rewrite_report_value_and_manifest(&sandbox, "authority-matrix", *mutate);
        assert!(
            read_evidence(&sandbox.root, "alpha-store", evidence).is_err(),
            "authoritative co-mutation was accepted: {name}"
        );
    }

    let evidence_only: &[(&str, Mutator)] = &[
        ("shopify store", |value| {
            value["shopify_store"] = serde_json::json!("alternate.example.invalid")
        }),
        ("store status", |value| {
            value["store_status"] = serde_json::json!("synthetic-status")
        }),
        ("source root", |value| {
            value["source_root"] = serde_json::json!("synthetic/source")
        }),
        ("store root", |value| {
            value["store_root"] = serde_json::json!("synthetic/store")
        }),
        ("overlay JSON count", |value| {
            value["overlay_jsons"] = serde_json::json!(-7)
        }),
        ("registry store count", |value| {
            value["registry_stores"] = serde_json::json!(-8)
        }),
        ("allowed roots", |value| {
            value["allowed_root_dirs"] = serde_json::json!(["synthetic-root"])
        }),
        ("theme roots", |value| {
            value["theme_root_dirs"] = serde_json::json!(["synthetic-theme-root"])
        }),
        ("overlays root", |value| {
            value["overlays_root"] = serde_json::json!("synthetic/overlays")
        }),
        ("cleanup warning", |value| {
            value["cleanup_warning"] = serde_json::json!("synthetic cleanup context")
        }),
        ("runtime root", |value| {
            value["runtime_root"] = serde_json::json!("synthetic/runtime")
        }),
        ("report path", |value| {
            value["report_path"] = serde_json::json!("synthetic/report.json")
        }),
    ];
    for (name, mutate) in evidence_only {
        fs::write(&report_path, &baseline_report).expect("restore evidence-only report");
        fs::write(&manifest_path, &baseline_manifest).expect("restore evidence-only manifest");
        rewrite_report_value_and_manifest(&sandbox, "authority-matrix", *mutate);
        read_evidence(&sandbox.root, "alpha-store", evidence).unwrap_or_else(|error| {
            panic!("evidence-only co-mutation was rejected: {name}: {error}")
        });
    }

    fs::write(report_path, baseline_report).expect("restore final authority report");
    fs::write(manifest_path, baseline_manifest).expect("restore final authority manifest");
}

#[test]
fn evidence_reader_keeps_lenient_manifest_shape_but_uses_first_matching_metadata() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run("manifest-leniency", true).status.success());
    let runtime = sandbox.runtime_root("manifest-leniency");
    let manifest_path = runtime.join("run-manifest.json");
    let baseline = fs::read(&manifest_path).expect("read manifest leniency baseline");
    let evidence =
        Path::new(".runtime/deploy-plan/alpha-store/manifest-leniency/reports/deploy-plan.json");

    let mut manifest: serde_json::Value =
        serde_json::from_slice(&baseline).expect("decode manifest leniency baseline");
    manifest["future_manifest_metadata"] = serde_json::json!({"synthetic": true});
    let artifacts = manifest["artifacts"]
        .as_array_mut()
        .expect("manifest artifacts");
    artifacts.reverse();
    for artifact in artifacts.iter_mut() {
        artifact["future_artifact_metadata"] = serde_json::json!("synthetic");
    }
    let mut invalid_duplicate = artifacts
        .iter()
        .find(|artifact| artifact["path"] == "reports/deploy-plan.json")
        .expect("registered report")
        .clone();
    invalid_duplicate["role"] = serde_json::json!("invalid-role");
    artifacts.push(invalid_duplicate.clone());
    write_json_value(&manifest_path, &manifest);

    read_evidence(&sandbox.root, "alpha-store", evidence)
        .expect("formatting, unknown metadata, order and a later duplicate remain lenient");

    let artifacts = manifest["artifacts"]
        .as_array_mut()
        .expect("manifest artifacts");
    artifacts.insert(0, invalid_duplicate);
    write_json_value(&manifest_path, &manifest);
    let error = read_evidence(&sandbox.root, "alpha-store", evidence)
        .expect_err("first matching report metadata must remain authoritative");
    assert!(error.to_string().contains("metadata"));

    fs::write(manifest_path, baseline).expect("restore manifest leniency baseline");
}

#[test]
fn evidence_reader_requires_registered_evaluation_identity_and_metadata() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run("evaluation-metadata", true).status.success());
    let runtime = sandbox.runtime_root("evaluation-metadata");
    let manifest_path = runtime.join("run-manifest.json");
    let baseline = fs::read(&manifest_path).expect("read evaluation metadata baseline");
    let evidence =
        Path::new(".runtime/deploy-plan/alpha-store/evaluation-metadata/reports/deploy-plan.json");

    let metadata_cases = [
        ("role", "invalid-role"),
        ("evidence_eligibility", "invalid-eligibility"),
        ("sensitivity", "invalid-sensitivity"),
        ("content_type", "text/plain"),
    ];
    for (field, replacement) in metadata_cases {
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&baseline).expect("decode evaluation metadata baseline");
        let evaluation = manifest["artifacts"]
            .as_array_mut()
            .expect("manifest artifacts")
            .iter_mut()
            .find(|artifact| {
                artifact["path"]
                    .as_str()
                    .is_some_and(|path| path.starts_with("evaluations/"))
            })
            .expect("registered evaluation");
        evaluation[field] = serde_json::json!(replacement);
        write_json_value(&manifest_path, &manifest);
        let error = read_evidence(&sandbox.root, "alpha-store", evidence)
            .expect_err("invalid evaluation metadata must be rejected");
        assert!(error.to_string().contains("metadata"), "{field}: {error}");
    }

    for field in ["sha256", "size_bytes"] {
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&baseline).expect("decode evaluation identity baseline");
        let evaluation = manifest["artifacts"]
            .as_array_mut()
            .expect("manifest artifacts")
            .iter_mut()
            .find(|artifact| {
                artifact["path"]
                    .as_str()
                    .is_some_and(|path| path.starts_with("evaluations/"))
            })
            .expect("registered evaluation");
        evaluation[field] = if field == "sha256" {
            serde_json::json!("0".repeat(64))
        } else {
            serde_json::json!(-1)
        };
        write_json_value(&manifest_path, &manifest);
        let error = read_evidence(&sandbox.root, "alpha-store", evidence)
            .expect_err("evaluation identity drift must be rejected");
        assert!(
            error.to_string().contains("identity mismatch"),
            "{field}: {error}"
        );
    }

    let mut manifest: serde_json::Value =
        serde_json::from_slice(&baseline).expect("decode missing evaluation baseline");
    manifest["artifacts"]
        .as_array_mut()
        .expect("manifest artifacts")
        .retain(|artifact| {
            !artifact["path"]
                .as_str()
                .is_some_and(|path| path.starts_with("evaluations/"))
        });
    write_json_value(&manifest_path, &manifest);
    let error = read_evidence(&sandbox.root, "alpha-store", evidence)
        .expect_err("unregistered evaluation must be rejected");
    assert!(error.to_string().contains("not registered"));

    fs::write(manifest_path, baseline).expect("restore evaluation metadata baseline");
}

#[test]
fn evidence_reader_rejects_unknown_report_field_even_when_manifest_is_co_mutated() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("unknown-report-field", true);
    assert!(output.status.success());

    rewrite_report_and_manifest(&sandbox, "unknown-report-field", |body| {
        body.replacen("{\n", "{\n  \"future_unknown_field\": true,\n", 1)
    });

    let error = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/unknown-report-field/reports/deploy-plan.json"),
    )
    .expect_err("unknown report field must be rejected");
    assert!(error.to_string().contains("parse deploy report"));
}

#[test]
fn evidence_reader_rejects_unknown_embedded_evaluation_field() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("unknown-evaluation-field", true);
    assert!(output.status.success());

    rewrite_report_and_manifest(&sandbox, "unknown-evaluation-field", |body| {
        body.replacen(
            "  \"overlay_evaluation\": {\n",
            "  \"overlay_evaluation\": {\n    \"futureUnknownField\": true,\n",
            1,
        )
    });

    let error = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(
            ".runtime/deploy-plan/alpha-store/unknown-evaluation-field/reports/deploy-plan.json",
        ),
    )
    .expect_err("unknown embedded evaluation field must be rejected");
    assert!(error.to_string().contains("parse deploy report"));
}

#[test]
fn evidence_reader_applies_go_last_wins_to_case_folded_embedded_evaluation_field() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("case-folded-evaluation", true);
    assert!(output.status.success());

    rewrite_report_and_manifest(&sandbox, "case-folded-evaluation", |body| {
        body.replacen(
            "  \"overlay_evaluation\": {\n    \"schemaVersion\": 2,\n    \"store\": \"alpha-store\",",
            "  \"overlay_evaluation\": {\n    \"schemaVersion\": 2,\n    \"store\": \"wrong-store\",\n    \"STORE\": \"alpha-store\",",
            1,
        )
    });

    let loaded = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(
            ".runtime/deploy-plan/alpha-store/case-folded-evaluation/reports/deploy-plan.json",
        ),
    )
    .expect("case-folded embedded duplicate should use the final value");
    assert_eq!(loaded.overlay_evaluation.store, "alpha-store");
}

#[test]
fn evidence_reader_preserves_go_duplicate_type_errors_and_scalar_null_noop() {
    let wrong_type = Sandbox::new();
    assert!(
        wrong_type
            .run("wrong-type-duplicate", true)
            .status
            .success()
    );
    rewrite_report_and_manifest(&wrong_type, "wrong-type-duplicate", |body| {
        body.replacen(
            "  \"store\": \"alpha-store\",",
            "  \"store\": 7,\n  \"store\": \"alpha-store\",",
            1,
        )
    });
    let error = read_evidence(
        &wrong_type.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/wrong-type-duplicate/reports/deploy-plan.json"),
    )
    .expect_err("an earlier known-field type error must not be erased by a later duplicate");
    assert!(error.to_string().contains("parse deploy report"));

    let null_noop = Sandbox::new();
    assert!(null_noop.run("scalar-null-noop", true).status.success());
    rewrite_report_and_manifest(&null_noop, "scalar-null-noop", |body| {
        body.replacen(
            "  \"store\": \"alpha-store\",",
            "  \"store\": \"alpha-store\",\n  \"STORE\": null,",
            1,
        )
    });
    let loaded = read_evidence(
        &null_noop.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/scalar-null-noop/reports/deploy-plan.json"),
    )
    .expect("null must be a no-op for an already decoded Go string field");
    assert_eq!(loaded.store, "alpha-store");
}

#[test]
fn evidence_reader_preserves_signed_go_ints_for_evidence_only_counts() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run("signed-evidence-counts", true).status.success());
    rewrite_report_and_manifest(&sandbox, "signed-evidence-counts", |body| {
        body.replacen("  \"overlay_jsons\": 1,", "  \"overlay_jsons\": -1,", 1)
            .replacen("  \"registry_stores\": 2,", "  \"registry_stores\": -2,", 1)
    });

    let loaded = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(
            ".runtime/deploy-plan/alpha-store/signed-evidence-counts/reports/deploy-plan.json",
        ),
    )
    .expect("signed evidence-only Go int fields should decode");
    assert_eq!(loaded.overlay_jsons, -1);
    assert_eq!(loaded.registry_stores, -2);
}

#[test]
fn evidence_reader_does_not_collapse_authoritative_null_array_into_empty_array() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run("null-authority-array", true).status.success());
    rewrite_report_and_manifest(&sandbox, "null-authority-array", |body| {
        body.replacen(
            "\n  \"control_file_leaks\": [],",
            "\n  \"control_file_leaks\": null,",
            1,
        )
    });

    let error = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/null-authority-array/reports/deploy-plan.json"),
    )
    .expect_err("Go nil slice must not compare equal to a canonical empty slice");
    assert!(error.to_string().contains("projection"));
}

#[test]
fn evidence_reader_replaces_unpaired_json_surrogate_like_go() {
    let sandbox = Sandbox::new();
    assert!(sandbox.run("surrogate-report", true).status.success());
    rewrite_report_and_manifest(&sandbox, "surrogate-report", |body| {
        body.replacen(
            "  \"store_root\": ",
            "  \"source_root\": \"\\ud800\",\n  \"store_root\": ",
            1,
        )
    });

    let loaded = read_evidence(
        &sandbox.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/surrogate-report/reports/deploy-plan.json"),
    )
    .expect("Go decoder replaces an unpaired surrogate");
    assert_eq!(loaded.source_root, "\u{fffd}");

    let invalid_utf8 = Sandbox::new();
    assert!(
        invalid_utf8
            .run("invalid-utf8-report", true)
            .status
            .success()
    );
    rewrite_report_bytes_and_manifest(&invalid_utf8, "invalid-utf8-report", |mut body| {
        let marker = b"  \"store_root\": ";
        let index = body
            .windows(marker.len())
            .position(|window| window == marker)
            .expect("store root marker");
        let mut duplicate = b"  \"source_root\": \"".to_vec();
        duplicate.push(0xff);
        duplicate.extend_from_slice(b"\",\n");
        body.splice(index..index, duplicate);
        body
    });
    let loaded = read_evidence(
        &invalid_utf8.root,
        "alpha-store",
        Path::new(".runtime/deploy-plan/alpha-store/invalid-utf8-report/reports/deploy-plan.json"),
    )
    .expect("Go decoder replaces invalid UTF-8 in a JSON string");
    assert_eq!(loaded.source_root, "\u{fffd}");
}

#[test]
fn post_build_source_drift_keeps_committed_artifact_but_fails_runtime_and_exit() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .command("source-drift", true)
        .env("FAKE_POST_DRIFT", "1")
        .output()
        .expect("run source drift case");

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(sandbox.git_calls().len(), 10);
    assert_eq!(sandbox.shopify_calls(), 0);
    assert!(
        sandbox
            .root
            .join("dist/alpha-store/layout/theme.liquid")
            .is_file()
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("merged JSON");
    assert_eq!(report["artifact_published"], true);
    assert!(!stdout.contains("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("source changed during deploy-plan build"));
    assert!(!stderr.contains("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));

    let runtime = sandbox.runtime_root("source-drift");
    let manifest =
        fs::read_to_string(runtime.join("run-manifest.json")).expect("read drift manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(manifest["status"], "failed");
    assert_eq!(manifest["artifacts"].as_array().unwrap().len(), 2);
}

#[test]
fn post_build_source_revalidation_preserves_three_child_error_and_drift_classes() {
    let cases = [
        (
            "FAKE_POST_REV_ERROR",
            23,
            8,
            "reinspect source after deploy-plan build",
        ),
        (
            "FAKE_POST_STATUS_ERROR",
            23,
            9,
            "reinspect source after deploy-plan build",
        ),
        (
            "FAKE_POST_BRANCH_ERROR",
            1,
            10,
            "source changed during deploy-plan build",
        ),
        (
            "FAKE_POST_BRANCH_START_ERROR",
            1,
            9,
            "source changed during deploy-plan build",
        ),
        (
            "FAKE_POST_DIRTY",
            1,
            10,
            "source changed during deploy-plan build",
        ),
        (
            "FAKE_POST_NONCANONICAL",
            1,
            10,
            "source changed during deploy-plan build",
        ),
    ];

    for (environment, exit_code, expected_calls, expected_error) in cases {
        let sandbox = Sandbox::new();
        let output = sandbox
            .command("post-source-matrix", true)
            .env(environment, "1")
            .output()
            .expect("run post-source matrix case");
        assert_eq!(output.status.code(), Some(exit_code), "{environment}");
        assert_eq!(sandbox.git_calls().len(), expected_calls, "{environment}");
        assert_eq!(sandbox.shopify_calls(), 0, "{environment}");
        let stdout: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("post-source report JSON");
        assert_eq!(stdout["artifact_published"], true, "{environment}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected_error),
            "{environment}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(
                sandbox
                    .runtime_root("post-source-matrix")
                    .join("run-manifest.json"),
            )
            .expect("read post-source manifest"),
        )
        .expect("decode post-source manifest");
        assert_eq!(manifest["status"], "failed", "{environment}");
    }
}

#[test]
fn initially_dirty_or_detached_source_skips_post_build_revalidation() {
    let cases = [
        ("FAKE_INITIAL_DIRTY", "source_worktree_dirty"),
        ("FAKE_INITIAL_DETACHED", "source_detached"),
    ];
    for (environment, manifest_field) in cases {
        let sandbox = Sandbox::new();
        let output = sandbox
            .command("initial-source-skip", true)
            .env(environment, "1")
            .output()
            .expect("run initial-source skip case");
        assert!(
            output.status.success(),
            "{environment}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(sandbox.git_calls().len(), 7, "{environment}");
        assert_eq!(sandbox.shopify_calls(), 0, "{environment}");
        let manifest: serde_json::Value = serde_json::from_slice(
            &fs::read(
                sandbox
                    .runtime_root("initial-source-skip")
                    .join("run-manifest.json"),
            )
            .expect("read initial-source manifest"),
        )
        .expect("decode initial-source manifest");
        assert_eq!(manifest["status"], "succeeded", "{environment}");
        assert_eq!(manifest[manifest_field], true, "{environment}");
    }
}

#[test]
fn creator_failure_still_runs_post_build_source_and_preserves_its_child_exit() {
    let sandbox = Sandbox::new();
    let outside = sandbox
        .root
        .parent()
        .expect("project parent")
        .join("creator-failure-outside");
    let output = sandbox
        .command_with_out(
            "creator-and-source-failure",
            true,
            outside.to_str().expect("UTF-8 outside path"),
        )
        .env("FAKE_POST_REV_ERROR", "1")
        .output()
        .expect("run creator plus source failure");

    assert_eq!(output.status.code(), Some(23));
    assert_eq!(sandbox.git_calls().len(), 8);
    assert_eq!(sandbox.shopify_calls(), 0);
    assert!(!outside.exists());
    let stdout: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("double-failure report JSON");
    assert_eq!(stdout["artifact_published"], false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("materialize"));
    assert!(stderr.contains("reinspect source after deploy-plan build"));
    let manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(
            sandbox
                .runtime_root("creator-and-source-failure")
                .join("run-manifest.json"),
        )
        .expect("read double-failure manifest"),
    )
    .expect("decode double-failure manifest");
    assert_eq!(manifest["status"], "failed");
}

#[test]
fn precommit_materialization_failure_writes_failed_zero_report_without_outside_artifact() {
    let sandbox = Sandbox::new();
    let outside = sandbox
        .root
        .parent()
        .expect("project parent")
        .join("outside-artifact");
    let output = sandbox
        .command_with_out(
            "outside-failure",
            true,
            outside.to_str().expect("UTF-8 outside path"),
        )
        .output()
        .expect("run outside output case");

    assert_eq!(output.status.code(), Some(1));
    assert!(!outside.exists());
    assert_eq!(sandbox.shopify_calls(), 0);
    assert_eq!(sandbox.git_calls().len(), 10);
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("merged JSON");
    assert_eq!(merged["artifact_published"], false);
    assert_eq!(merged["store"], "alpha-store");
    assert_eq!(merged["run_id"], "outside-failure");
    assert_eq!(merged["overlay_jsons"], 0);
    let runtime = sandbox.runtime_root("outside-failure");
    let report_text = fs::read_to_string(runtime.join("reports/deploy-plan.json"))
        .expect("read failed deploy-plan report");
    assert_eq!(
        top_level_keys(&report_text),
        [
            "store",
            "source_root",
            "store_root",
            "output_root",
            "overlay_jsons",
            "registry_stores",
            "allowed_root_dirs",
            "theme_root_dirs",
            "overlays_enabled",
            "overlay_file_count",
            "overlay_files",
            "overlay_evaluation",
            "overlay_governance",
            "artifact_root_algorithm",
            "artifact_root_sha256",
            "control_file_leaks",
            "artifact_published",
            "remote_write",
        ]
    );
    let manifest =
        fs::read_to_string(runtime.join("run-manifest.json")).expect("read failed manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(manifest["status"], "failed");
    assert_eq!(manifest["artifacts"].as_array().unwrap().len(), 1);
}

#[test]
fn deploy_plan_human_output_and_retired_flag_boundary_are_process_facing() {
    let sandbox = Sandbox::new();
    let output = sandbox.run("artifact-human", false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert!(stdout.starts_with(
        "deploy plan for alpha-store: out=dist/alpha-store overlay_json=1 registry_stores=2 artifact_published=true root_sha256="
    ));
    assert!(stdout.contains(" remote_write=false cleanup_warning=\"\"\n"));
    assert!(stdout.ends_with("runtime run: .runtime/deploy-plan/alpha-store/artifact-human\n"));
    assert!(!stdout.contains("evidence finalize"));

    let retired = sandbox
        .command("retired", true)
        .arg("--evidence-out")
        .arg("ignored.json")
        .output()
        .expect("run retired flag case");
    assert_eq!(retired.status.code(), Some(1));
    assert!(retired.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&retired.stderr)
            .contains("flag provided but not defined: -evidence-out")
    );
    assert!(!sandbox.runtime_root("retired").exists());
}

fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut output, "{byte:02x}").expect("write hex");
    }
    output
}

fn rewrite_report_and_manifest(
    sandbox: &Sandbox,
    run_id: &str,
    transform: impl FnOnce(String) -> String,
) {
    rewrite_report_bytes_and_manifest(sandbox, run_id, |body| {
        transform(String::from_utf8(body).expect("UTF-8 controlled report")).into_bytes()
    });
}

fn rewrite_report_value_and_manifest(
    sandbox: &Sandbox,
    run_id: &str,
    mutate: fn(&mut serde_json::Value),
) {
    rewrite_report_bytes_and_manifest(sandbox, run_id, |body| {
        let mut report: serde_json::Value =
            serde_json::from_slice(&body).expect("decode controlled report value");
        mutate(&mut report);
        let mut encoded =
            serde_json::to_vec_pretty(&report).expect("encode controlled report value");
        encoded.push(b'\n');
        encoded
    });
}

fn rewrite_report_bytes_and_manifest(
    sandbox: &Sandbox,
    run_id: &str,
    transform: impl FnOnce(Vec<u8>) -> Vec<u8>,
) {
    let runtime = sandbox.runtime_root(run_id);
    let report_path = runtime.join("reports/deploy-plan.json");
    let body = fs::read(&report_path).expect("read report for controlled mutation");
    let body = transform(body);
    fs::write(&report_path, &body).expect("write controlled report mutation");

    let manifest_path = runtime.join("run-manifest.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(&manifest_path).expect("read manifest for controlled mutation"),
    )
    .expect("decode manifest for controlled mutation");
    let report = manifest["artifacts"]
        .as_array_mut()
        .expect("manifest artifact array")
        .iter_mut()
        .find(|artifact| artifact["path"] == "reports/deploy-plan.json")
        .expect("registered report artifact");
    report["sha256"] = serde_json::Value::String(hex(&Sha256::digest(&body)));
    report["size_bytes"] = serde_json::json!(body.len());
    let mut bytes = serde_json::to_vec_pretty(&manifest).expect("encode controlled manifest");
    bytes.push(b'\n');
    fs::write(manifest_path, bytes).expect("write controlled manifest mutation");
}

fn write_json_value(path: &Path, value: &serde_json::Value) {
    let mut bytes = serde_json::to_vec_pretty(value).expect("encode controlled JSON value");
    bytes.push(b'\n');
    fs::write(path, bytes).expect("write controlled JSON value");
}

fn top_level_keys(json: &str) -> Vec<&str> {
    json.lines()
        .filter_map(|line| {
            let remainder = line.strip_prefix("  \"")?;
            if line.starts_with("    ") {
                return None;
            }
            remainder.split_once('\"').map(|(key, _)| key)
        })
        .collect()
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
