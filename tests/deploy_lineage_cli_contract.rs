#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use shopify_theme_composer::composition::tree::{TreeKind, freeze_tree};

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");
const STORE: &str = "alpha-store";
const RUN_ID: &str = "lineage-cli";
const BRANCH: &str = "deploy/dev/alpha-store";

struct Sandbox {
    _temp: tempfile::TempDir,
    root: PathBuf,
    connected: PathBuf,
    dist: PathBuf,
    source_commit: String,
    parent: String,
}

impl Sandbox {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create lineage CLI sandbox");
        let root = temp.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        fs::write(root.join(".gitignore"), b".runtime/\ndist/\n").expect("write project ignores");
        git(&root, &["init", "-b", "dev"]);
        configure_identity(&root, "Neutral Source", "source@example.invalid");
        git(&root, &["add", "."]);
        git_with_input(
            &root,
            &["commit", "--no-gpg-sign", "-F", "-"],
            b"chore: synthetic source\n",
        );
        let source_commit = git(&root, &["rev-parse", "HEAD"]);

        let deploy_plan = Command::new(BINARY)
            .args([
                "deploy-plan",
                "--root",
                root.to_str().expect("UTF-8 root"),
                "--store",
                STORE,
                "--out",
                "dist/alpha-store",
                "--run-id",
                RUN_ID,
                "--json",
            ])
            .output()
            .expect("run deploy-plan producer");
        assert!(
            deploy_plan.status.success(),
            "{}",
            String::from_utf8_lossy(&deploy_plan.stderr)
        );
        let dist = root.join("dist/alpha-store");

        let connected = temp.path().join("connected");
        copy_tree(&dist, &connected);
        fs::write(
            connected.join("layout/theme.liquid"),
            b"synthetic older connected theme\n",
        )
        .expect("write older connected theme");
        let old_hash = artifact_hash(&connected);
        git(&connected, &["init", "-b", BRANCH]);
        configure_identity(
            &connected,
            "Neutral Integrator",
            "integrator@example.invalid",
        );
        git(&connected, &["add", "."]);
        git_with_input(
            &connected,
            &["commit", "--no-gpg-sign", "-F", "-"],
            b"chore: synthetic connected base\n",
        );
        let base = git(&connected, &["rev-parse", "HEAD"]);
        let tree = git(&connected, &["rev-parse", "HEAD^{tree}"]);
        let initial_artifact = git_with_input(
            &connected,
            &["commit-tree", &tree],
            artifact_message(STORE, &source_commit, &old_hash).as_bytes(),
        );
        let parent = git_with_input(
            &connected,
            &["commit-tree", &tree, "-p", &base, "-p", &initial_artifact],
            deploy_message(STORE, BRANCH, &initial_artifact, &old_hash, &source_commit).as_bytes(),
        );
        git(
            &connected,
            &["update-ref", &format!("refs/heads/{BRANCH}"), &parent],
        );
        assert_eq!(git(&connected, &["status", "--porcelain"]), "");

        Self {
            _temp: temp,
            root,
            connected,
            dist,
            source_commit,
            parent,
        }
    }

    fn command(&self, json: bool) -> Command {
        let mut command = Command::new(BINARY);
        command.args([
            "deploy-lineage-merge",
            "--root",
            self.root.to_str().expect("UTF-8 project root"),
            "--store",
            STORE,
            "--dist",
            self.dist.to_str().expect("UTF-8 dist"),
            "--connected-root",
            self.connected.to_str().expect("UTF-8 connected root"),
            "--expected-branch",
            BRANCH,
            "--artifact-evidence",
            ".runtime/deploy-plan/alpha-store/lineage-cli/reports/deploy-plan.json",
            "--expected-parent",
            &self.parent,
            "--run-id",
            RUN_ID,
        ]);
        if json {
            command.arg("--json");
        }
        command
    }

    fn run(&self, json: bool) -> Output {
        self.command(json).output().expect("run lineage CLI")
    }

    fn runtime_root(&self) -> PathBuf {
        self.root
            .join(".runtime/deploy-lineage/alpha-store/lineage-cli")
    }
}

#[test]
fn direct_lineage_cli_consumes_exact_evidence_merges_and_finalizes_local_runtime() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(true);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 lineage stdout");
    assert!(stdout.ends_with('\n'));
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("merged lineage JSON");
    assert_eq!(merged["capability"], "deploy-lineage");
    assert_eq!(merged["store"], STORE);
    assert_eq!(merged["run_id"], RUN_ID);
    assert_eq!(merged["outcome"], "merged");
    assert_eq!(merged["readback_base"], sandbox.parent);
    assert_eq!(merged["source_commit"], sandbox.source_commit);
    assert_eq!(merged["remote_write"], false);
    assert_eq!(
        merged["readback_paths"],
        serde_json::json!(["layout/theme.liquid"])
    );

    let runtime = sandbox.runtime_root();
    let report_text = fs::read_to_string(runtime.join("reports/deploy-lineage.json"))
        .expect("read lineage report");
    assert!(report_text.starts_with("{\n  \"stage\""));
    let report: serde_json::Value = serde_json::from_str(&report_text).expect("report JSON");
    assert_eq!(report["stage"], "Shopify Theme Composer deploy lineage");
    assert_eq!(report["outcome"], "merged");
    assert!(!report.as_object().unwrap().contains_key("capability"));

    let manifest =
        fs::read_to_string(runtime.join("run-manifest.json")).expect("read lineage manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(manifest["status"], "succeeded");
    assert_eq!(manifest["source_commit"], sandbox.source_commit);
    assert_eq!(manifest["remote_write"], false);
    assert_eq!(
        manifest["artifacts"][0]["path"],
        "reports/deploy-lineage.json"
    );
    assert_eq!(
        git(&sandbox.connected, &["rev-parse", "HEAD"]),
        report["deploy_commit"]
    );
}

#[test]
fn early_evidence_failure_still_finalizes_failed_lineage_json_with_raw_empty_readback_base() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .command(true)
        .args(["--artifact-evidence", "missing-evidence.json"])
        .output()
        .expect("run failing lineage CLI");
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 failed lineage JSON");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("failed merged JSON");
    assert_eq!(merged["readback_base"], "");
    assert_eq!(merged["artifact_root_sha256"], "");
    assert_eq!(merged["source_commit"], "");
    assert_eq!(merged["capability"], "deploy-lineage");
    assert!(merged["error"].is_string());
    let manifest = fs::read_to_string(sandbox.runtime_root().join("run-manifest.json"))
        .expect("read failed lineage manifest");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).expect("manifest JSON");
    assert_eq!(manifest["status"], "failed");
}

#[test]
fn lineage_production_entrypoint_encodes_merged_json_after_real_finalizer_precheck_failure() {
    let sandbox = Sandbox::new();
    let tools = sandbox._temp.path().join("lineage-finalizer-tools");
    fs::create_dir(&tools).expect("create lineage finalizer fake tools");
    let fake = tools.join("git");
    fs::write(
        &fake,
        "#!/bin/sh\n/usr/bin/git \"$@\"\nstatus=$?\nif [ -f \"${FAULT_MANIFEST:-}\" ]; then printf '{}\\n' > \"$FAULT_MANIFEST\"; fi\nexit $status\n",
    )
    .expect("write lineage finalizer Git wrapper");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755))
        .expect("make lineage finalizer Git executable");
    let mut path = tools.as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let manifest_path = sandbox.runtime_root().join("run-manifest.json");
    let output = sandbox
        .command(true)
        .env("PATH", path)
        .env("FAULT_MANIFEST", &manifest_path)
        .output()
        .expect("run lineage finalizer failure");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 lineage merged stdout");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 lineage finalizer stderr");
    let merged: serde_json::Value = serde_json::from_str(&stdout).expect("lineage merged JSON");
    assert_eq!(merged["capability"], "deploy-lineage");
    assert_eq!(merged["run_id"], RUN_ID);
    assert!(merged["outcome"].is_string());
    assert!(stderr.contains("runtime manifest parity mismatch"));
    assert!(
        !sandbox
            .runtime_root()
            .join("reports/deploy-lineage.json")
            .exists()
    );
    assert_eq!(
        fs::read(manifest_path).expect("read corrupt lineage manifest"),
        b"{}\n"
    );
}

#[test]
fn whitespace_run_id_creates_auto_runtime_then_fails_raw_second_load_without_lineage_mutation() {
    let sandbox = Sandbox::new();
    let output = sandbox
        .command(true)
        .args(["--run-id", " "])
        .output()
        .expect("run whitespace run-id lineage CLI");
    assert_eq!(output.status.code(), Some(1));
    let merged: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("whitespace run-id JSON");
    let generated = merged["run_id"].as_str().expect("generated run id");
    assert_ne!(generated, " ");
    assert_ne!(generated, RUN_ID);
    assert_eq!(merged["readback_base"], "");
    assert_eq!(merged["artifact_root_sha256"], "");
    assert_eq!(merged["source_commit"], "");
    let manifest = sandbox
        .root
        .join(".runtime/deploy-lineage/alpha-store")
        .join(generated)
        .join("run-manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(manifest).expect("auto runtime manifest"))
            .expect("auto runtime JSON");
    assert_eq!(manifest["status"], "failed");
    assert_eq!(
        git(&sandbox.connected, &["rev-parse", "HEAD"]),
        sandbox.parent
    );
}

#[test]
fn whitespace_branch_and_readback_base_reach_low_level_late_gates() {
    let branch_sandbox = Sandbox::new();
    let branch = branch_sandbox
        .command(true)
        .args(["--expected-branch", "\u{205f}"])
        .output()
        .expect("run whitespace branch lineage CLI");
    assert_eq!(branch.status.code(), Some(1));
    let branch: serde_json::Value =
        serde_json::from_slice(&branch.stdout).expect("whitespace branch JSON");
    assert_eq!(branch["expected_branch"], "\u{205f}");
    assert_eq!(branch["readback_base"], branch_sandbox.parent);
    assert_eq!(branch["source_commit"], branch_sandbox.source_commit);
    assert!(branch["artifact_root_sha256"].as_str().unwrap().len() == 64);

    let base_sandbox = Sandbox::new();
    let base = base_sandbox
        .command(true)
        .args(["--readback-base", " "])
        .output()
        .expect("run whitespace readback-base lineage CLI");
    assert_eq!(base.status.code(), Some(1));
    let base: serde_json::Value =
        serde_json::from_slice(&base.stdout).expect("whitespace readback-base JSON");
    assert_eq!(base["readback_base"], "");
    assert_eq!(base["source_commit"], base_sandbox.source_commit);
    assert_eq!(
        git(&base_sandbox.connected, &["rev-parse", "HEAD"]),
        base_sandbox.parent
    );
}

#[test]
fn lineage_git_child_positive_exit_is_preserved_without_persisting_diagnostics() {
    let sandbox = Sandbox::new();
    let tools = sandbox._temp.path().join("lineage-tools");
    fs::create_dir(&tools).expect("create lineage fake tools");
    let fake = tools.join("git");
    fs::write(
        &fake,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"-C\" ] && [ \"$2\" = \"{}\" ] && [ \"$3\" = \"rev-parse\" ] && [ \"$4\" = \"--is-inside-work-tree\" ]; then\n  printf '%s\\n' 'synthetic-child-diagnostic' >&2\n  exit 23\nfi\nexec /usr/bin/git \"$@\"\n",
            sandbox.connected.display()
        ),
    )
    .expect("write fake lineage Git");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755))
        .expect("make fake lineage Git executable");
    let mut path = tools.as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let output = sandbox
        .command(true)
        .env("PATH", path)
        .output()
        .expect("run child failure lineage CLI");
    assert_eq!(output.status.code(), Some(23));
    let stdout = String::from_utf8(output.stdout).expect("child failure stdout");
    let stderr = String::from_utf8(output.stderr).expect("child failure stderr");
    assert!(!stdout.contains("synthetic-child-diagnostic"));
    assert!(!stderr.contains("synthetic-child-diagnostic"));
    let manifest = fs::read_to_string(sandbox.runtime_root().join("run-manifest.json"))
        .expect("child failure manifest");
    assert!(!manifest.contains("synthetic-child-diagnostic"));
}

fn configure_identity(root: &Path, name: &str, email: &str) {
    git(root, &["config", "user.name", name]);
    git(root, &["config", "user.email", email]);
}

fn artifact_hash(root: &Path) -> String {
    freeze_tree(root, TreeKind::Source)
        .expect("freeze theme artifact")
        .root_sha256
        .expect("theme root hash")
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

fn git(root: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .expect("run fixture Git");
    assert!(output.status.success(), "fixture Git failed: {arguments:?}");
    String::from_utf8(output.stdout)
        .expect("fixture Git UTF-8")
        .trim()
        .to_owned()
}

fn git_with_input(root: &Path, arguments: &[&str], stdin: &[u8]) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start fixture Git");
    child
        .stdin
        .take()
        .expect("fixture stdin")
        .write_all(stdin)
        .expect("write fixture stdin");
    let output = child.wait_with_output().expect("wait fixture Git");
    assert!(output.status.success(), "fixture Git failed: {arguments:?}");
    String::from_utf8(output.stdout)
        .expect("fixture Git UTF-8")
        .trim()
        .to_owned()
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create fixture destination");
    for entry in fs::read_dir(source).expect("read fixture source") {
        let entry = entry.expect("read fixture entry");
        let target = destination.join(entry.file_name());
        if entry.file_type().expect("fixture type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy fixture file");
        }
    }
}
