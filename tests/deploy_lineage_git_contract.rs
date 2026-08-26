use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use shopify_theme_composer::composition::tree::{TreeKind, freeze_tree};
use shopify_theme_composer::deploy::lineage::{
    LineageOptions, LineageOutcome, find_latest_lineage_deploy_merge, inspect_lineage_artifact,
    inspect_lineage_deploy_merge, run_lineage,
};

const BRANCH: &str = "deploy/dev/alpha-store";

struct Fixture {
    _temp: tempfile::TempDir,
    connected: PathBuf,
    dist: PathBuf,
    base: String,
    initial_artifact: String,
    initial_deploy: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create lineage fixture");
        let connected = temp.path().join("connected");
        let dist = temp.path().join("dist");
        fs::create_dir_all(connected.join("layout")).expect("create connected layout");
        fs::create_dir_all(dist.join("layout")).expect("create dist layout");
        fs::write(connected.join("layout/theme.liquid"), b"synthetic theme\n")
            .expect("write connected theme");
        fs::write(dist.join("layout/theme.liquid"), b"synthetic theme\n")
            .expect("write dist theme");
        git(&connected, &["init", "-b", BRANCH]);
        git(&connected, &["config", "user.name", "Neutral Integrator"]);
        git(
            &connected,
            &["config", "user.email", "integrator@example.invalid"],
        );
        git(&connected, &["add", "layout/theme.liquid"]);
        git_with_input(
            &connected,
            &["commit", "--no-gpg-sign", "-F", "-"],
            b"chore: synthetic connected base\n",
        );
        let base = git(&connected, &["rev-parse", "HEAD"]);
        let tree = git(&connected, &["rev-parse", "HEAD^{tree}"]);
        let source = base.clone();
        let root_hash = artifact_hash(&dist);
        let artifact_message = artifact_message("alpha-store", &source, &root_hash);
        let initial_artifact = git_with_input(
            &connected,
            &["commit-tree", &tree],
            artifact_message.as_bytes(),
        );
        let deploy_message = deploy_message(
            "alpha-store",
            BRANCH,
            &initial_artifact,
            &root_hash,
            &source,
        );
        let initial_deploy = git_with_input(
            &connected,
            &["commit-tree", &tree, "-p", &base, "-p", &initial_artifact],
            deploy_message.as_bytes(),
        );
        git(
            &connected,
            &[
                "update-ref",
                &format!("refs/heads/{BRANCH}"),
                &initial_deploy,
            ],
        );
        assert_eq!(git(&connected, &["status", "--porcelain"]), "");
        Self {
            _temp: temp,
            connected,
            dist,
            base,
            initial_artifact,
            initial_deploy,
        }
    }

    fn options(&self) -> LineageOptions {
        LineageOptions {
            store: "alpha-store".to_owned(),
            source_root: self.connected.clone(),
            dist_root: self.dist.clone(),
            connected_root: self.connected.clone(),
            expected_branch: BRANCH.to_owned(),
            expected_parent: self.initial_deploy.clone(),
            readback_base: String::new(),
            source_commit: self.initial_deploy.clone(),
            artifact_root_sha256: artifact_hash(&self.dist),
        }
    }
}

#[test]
fn unchanged_artifact_reuses_existing_governed_lineage_without_moving_branch() {
    let fixture = Fixture::new();
    let output = run_lineage(fixture.options());
    assert!(output.error.is_none(), "{:?}", output.error);
    assert_eq!(output.report.outcome, Some(LineageOutcome::Reused));
    assert_eq!(
        output.report.artifact_commit.as_deref(),
        Some(fixture.initial_artifact.as_str())
    );
    assert_eq!(
        output.report.lineage_commit.as_deref(),
        Some(fixture.initial_deploy.as_str())
    );
    assert_eq!(
        output.report.deploy_commit.as_deref(),
        Some(fixture.initial_deploy.as_str())
    );
    assert_eq!(
        output.report.readback_paths,
        Some(vec!["layout/theme.liquid".to_owned()])
    );
    assert_eq!(
        git(&fixture.connected, &["rev-parse", "HEAD"]),
        fixture.initial_deploy
    );
}

#[test]
fn changed_artifact_creates_deterministic_object_then_native_two_parent_merge() {
    let fixture = Fixture::new();
    fs::write(
        fixture.dist.join("layout/theme.liquid"),
        b"synthetic changed theme\n",
    )
    .expect("change dist artifact");
    let options = fixture.options();
    let source_epoch = git(
        &fixture.connected,
        &["show", "-s", "--format=%ct", &options.source_commit],
    );

    let output = run_lineage(options.clone());
    assert!(output.error.is_none(), "{:?}", output.error);
    assert_eq!(output.report.outcome, Some(LineageOutcome::Merged));
    let artifact = output
        .report
        .artifact_commit
        .as_deref()
        .expect("artifact commit");
    let deploy = output
        .report
        .deploy_commit
        .as_deref()
        .expect("deploy commit");
    assert_eq!(output.report.lineage_commit.as_deref(), Some(deploy));
    assert_ne!(deploy, fixture.initial_deploy);

    let artifact_identity = git(
        &fixture.connected,
        &[
            "show",
            "-s",
            "--format=%an%x00%ae%x00%cn%x00%ce%x00%at%x00%ct",
            artifact,
        ],
    );
    assert_eq!(
        artifact_identity.split('\0').collect::<Vec<_>>(),
        [
            "shopify-theme-composer[bot]",
            "shopify-theme-composer.invalid",
            "shopify-theme-composer[bot]",
            "shopify-theme-composer.invalid",
            source_epoch.as_str(),
            source_epoch.as_str(),
        ]
    );
    assert_eq!(
        git(&fixture.connected, &["show", "-s", "--format=%P", artifact]),
        fixture.initial_artifact
    );
    assert_eq!(
        git(&fixture.connected, &["show", "-s", "--format=%P", deploy]),
        format!("{} {artifact}", fixture.initial_deploy)
    );
    assert_eq!(
        git(&fixture.connected, &["show", "-s", "--format=%B", artifact]),
        artifact_message(
            "alpha-store",
            &options.source_commit,
            &options.artifact_root_sha256
        )
        .trim_end()
    );
    assert_eq!(
        git(&fixture.connected, &["show", "-s", "--format=%B", deploy]),
        deploy_message(
            "alpha-store",
            BRANCH,
            artifact,
            &options.artifact_root_sha256,
            &options.source_commit,
        )
        .trim_end()
    );

    let inspected_artifact = inspect_lineage_artifact(&fixture.connected, artifact)
        .expect("inspect artifact")
        .expect("declared artifact");
    assert_eq!(
        inspected_artifact.parent.as_deref(),
        Some(fixture.initial_artifact.as_str())
    );
    let inspected_deploy = inspect_lineage_deploy_merge(&fixture.connected, deploy)
        .expect("inspect deploy")
        .expect("declared deploy");
    assert_eq!(inspected_deploy.artifact, inspected_artifact);
    assert!(!inspected_deploy.bootstrap);
    assert_eq!(
        find_latest_lineage_deploy_merge(&fixture.connected, "alpha-store", deploy)
            .expect("find latest")
            .expect("latest governed lineage")
            .commit,
        deploy
    );
    assert_eq!(
        output.report.readback_paths,
        Some(vec!["layout/theme.liquid".to_owned()])
    );
    assert_eq!(git(&fixture.connected, &["rev-parse", "HEAD"]), deploy);

    let normal_merge_identity = git(
        &fixture.connected,
        &["show", "-s", "--format=%an%x00%ae", deploy],
    );
    assert_eq!(
        normal_merge_identity.split('\0').collect::<Vec<_>>(),
        ["Neutral Integrator", "integrator@example.invalid"]
    );
    assert_ne!(fixture.base, deploy);
}

#[test]
fn native_conflict_preserves_index_and_reports_manual_recovery_without_stopping_other_work() {
    let fixture = Fixture::new();
    fs::write(
        fixture.connected.join("layout/theme.liquid"),
        b"synthetic connected edit\n",
    )
    .expect("change connected theme");
    git(&fixture.connected, &["add", "layout/theme.liquid"]);
    git_with_input(
        &fixture.connected,
        &["commit", "--no-gpg-sign", "-F", "-"],
        b"chore: synthetic connected edit\n",
    );
    let connected_parent = git(&fixture.connected, &["rev-parse", "HEAD"]);
    fs::write(
        fixture.dist.join("layout/theme.liquid"),
        b"synthetic artifact edit\n",
    )
    .expect("change dist artifact");
    let mut options = fixture.options();
    options.expected_parent = connected_parent.clone();
    options.readback_base = connected_parent.clone();
    options.artifact_root_sha256 = artifact_hash(&fixture.dist);

    let output = run_lineage(options);
    assert!(
        output.error.is_some(),
        "conflicting merge must fail this deploy"
    );
    assert_eq!(
        output.report.conflict_paths,
        Some(vec!["layout/theme.liquid".to_owned()])
    );
    assert_eq!(
        output.report.continue_command,
        Some(vec![
            "git".to_owned(),
            "-C".to_owned(),
            fixture.connected.to_string_lossy().into_owned(),
            "merge".to_owned(),
            "--continue".to_owned(),
        ])
    );
    assert_eq!(
        output.report.abort_command,
        Some(vec![
            "git".to_owned(),
            "-C".to_owned(),
            fixture.connected.to_string_lossy().into_owned(),
            "merge".to_owned(),
            "--abort".to_owned(),
        ])
    );
    let claims = output.report.cannot_claim.expect("lineage limitations");
    assert!(
        claims.contains(&"lineage temporary-index cleanup outcome is not observable".to_owned())
    );
    assert!(
        claims
            .contains(&"lineage failure does not prove local Git state was rolled back".to_owned())
    );
    assert_eq!(
        git(&fixture.connected, &["rev-parse", "HEAD"]),
        connected_parent
    );
    assert!(
        !git(
            &fixture.connected,
            &["rev-parse", "-q", "--verify", "MERGE_HEAD"]
        )
        .is_empty()
    );
    assert!(git(&fixture.connected, &["status", "--porcelain"]).contains("UU layout/theme.liquid"));
}

fn artifact_hash(root: &Path) -> String {
    freeze_tree(root, TreeKind::Source)
        .expect("freeze synthetic artifact")
        .root_sha256
        .expect("artifact root hash")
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
    assert!(
        output.status.success(),
        "fixture Git failed: {:?}",
        arguments
    );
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
        .expect("fixture Git stdin")
        .write_all(stdin)
        .expect("write fixture Git stdin");
    let output = child.wait_with_output().expect("wait fixture Git");
    assert!(
        output.status.success(),
        "fixture Git failed: {:?}",
        arguments
    );
    String::from_utf8(output.stdout)
        .expect("fixture Git UTF-8")
        .trim()
        .to_owned()
}
