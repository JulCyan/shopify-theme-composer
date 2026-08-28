#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use shopify_theme_composer::backfill::{
    ParsedBackfillArguments, execute_prepared_backfill, prepare_backfill,
};
use shopify_theme_composer::deploy::source::{BeginRunOptions, begin_runtime};

const CURRENT: &[u8] = b"{\"remote\":{\"heading\":\"Current\"}}\n";
const CANDIDATE: &[u8] = b"{\"remote\":{\"heading\":\"Candidate\"}}\n";

struct Sandbox {
    _directory: tempfile::TempDir,
    root: PathBuf,
    owner: PathBuf,
    cursor: String,
    deploy: String,
}

impl Sandbox {
    fn new(target_exists: bool) -> Self {
        let directory = tempfile::tempdir().expect("create apply contract directory");
        let root = directory.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        let owner = root.join("stores/alpha-store/templates/index.json");
        if target_exists {
            fs::create_dir_all(owner.parent().expect("owner parent")).expect("create owner parent");
            fs::write(&owner, CURRENT).expect("write current owner");
        }
        fs::write(root.join(".gitignore"), b"/.runtime/\n").expect("write ignore");
        git(&root, ["init", "-q", "-b", "config/alpha-store"]);
        git(&root, ["config", "user.name", "Neutral Author"]);
        git(&root, ["config", "user.email", "author@example.test"]);
        git(&root, ["config", "commit.gpgsign", "false"]);
        git(&root, ["config", "tag.gpgsign", "false"]);
        git(&root, ["config", "core.hooksPath", "/dev/null"]);
        git(&root, ["add", "."]);
        git(&root, ["commit", "-qm", "synthetic apply base"]);
        let cursor = git(&root, ["rev-parse", "HEAD"]);

        let candidate = root.join("templates/index.json");
        fs::create_dir_all(candidate.parent().expect("candidate parent"))
            .expect("create candidate parent");
        fs::write(&candidate, CANDIDATE).expect("write candidate");
        git(&root, ["add", "templates/index.json"]);
        git(
            &root,
            [
                "-c",
                "user.name=shopify[bot]",
                "-c",
                "user.email=79544226+shopify[bot]@users.noreply.github.com",
                "commit",
                "-qm",
                "synthetic operational JSON",
            ],
        );
        let deploy = git(&root, ["rev-parse", "HEAD"]);
        Self {
            _directory: directory,
            root,
            owner,
            cursor,
            deploy,
        }
    }

    fn prepare(&self, run_id: &str) -> shopify_theme_composer::backfill::PreparedBackfill {
        let begun = begin_runtime(BeginRunOptions {
            root: self.root.clone(),
            capability: "backfill-plan".to_owned(),
            store_id: "alpha-store".to_owned(),
            run_id: run_id.to_owned(),
            remote_write: false,
        })
        .expect("begin local backfill runtime");
        let arguments = ParsedBackfillArguments {
            root: self.root.clone(),
            store: "alpha-store".to_owned(),
            deploy_ref: self.deploy.clone(),
            cursor: self.cursor.clone(),
            run_id: run_id.to_owned(),
            apply: true,
            json: true,
        };
        prepare_backfill(&arguments, &begun.run).expect("prepare local backfill")
    }

    fn new_locale() -> Self {
        let directory = tempfile::tempdir().expect("create locale apply contract directory");
        let root = directory.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        let owner = root.join("overlays/locales/en.default.json");
        fs::create_dir_all(owner.parent().expect("locale owner parent"))
            .expect("create locale owner parent");
        fs::write(&owner, b"{\"heading\":\"Current\"}\n").expect("write locale owner");
        fs::write(root.join(".gitignore"), b"/.runtime/\n").expect("write ignore");
        git(&root, ["init", "-q", "-b", "config/alpha-store"]);
        git(&root, ["config", "user.name", "Neutral Author"]);
        git(&root, ["config", "user.email", "author@example.test"]);
        git(&root, ["config", "commit.gpgsign", "false"]);
        git(&root, ["config", "tag.gpgsign", "false"]);
        git(&root, ["config", "core.hooksPath", "/dev/null"]);
        git(&root, ["add", "."]);
        git(&root, ["commit", "-qm", "synthetic locale apply base"]);
        let cursor = git(&root, ["rev-parse", "HEAD"]);

        let candidate = root.join("locales/en.default.json");
        fs::create_dir_all(candidate.parent().expect("locale candidate parent"))
            .expect("create locale candidate parent");
        fs::write(&candidate, b"{\"heading\":\"Candidate\"}\n").expect("write locale candidate");
        git(&root, ["add", "locales/en.default.json"]);
        git(
            &root,
            [
                "-c",
                "user.name=shopify[bot]",
                "-c",
                "user.email=79544226+shopify[bot]@users.noreply.github.com",
                "commit",
                "-qm",
                "synthetic operational locale",
            ],
        );
        let deploy = git(&root, ["rev-parse", "HEAD"]);
        Self {
            _directory: directory,
            root,
            owner,
            cursor,
            deploy,
        }
    }

    fn assert_no_transaction_residue(&self) {
        let prefix = ".project-backfill-transaction-";
        let retained = fs::read_dir(self.root.parent().expect("project parent"))
            .expect("read project parent")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().starts_with(prefix));
        assert!(!retained, "preimage failure created a private worktree");
    }
}

#[test]
fn prepared_bytes_drift_blocks_before_binary_patch_or_owner_rewrite() {
    let sandbox = Sandbox::new(true);
    let prepared = sandbox.prepare("bytes-drift");
    assert!(prepared.report().apply);
    assert_eq!(prepared.prepared_writes().len(), 1);
    fs::write(&sandbox.owner, b"{\"drift\":true}\n").expect("drift owner bytes");

    let error = execute_prepared_backfill(&prepared).expect_err("bytes drift must block apply");
    assert!(error.to_string().contains("changed after backfill prepare"));
    assert_eq!(
        fs::read(&sandbox.owner).expect("read drifted owner"),
        b"{\"drift\":true}\n"
    );
    sandbox.assert_no_transaction_residue();
}

#[test]
fn prepared_existence_and_symlink_drift_block_before_binary_patch() {
    for (run_id, symlink_drift) in [("existence-drift", false), ("symlink-drift", true)] {
        let sandbox = Sandbox::new(false);
        let prepared = sandbox.prepare(run_id);
        if symlink_drift {
            let external = sandbox
                .root
                .parent()
                .expect("project parent")
                .join("external.json");
            fs::write(&external, b"external\n").expect("write external sentinel");
            symlink(&external, &sandbox.owner).expect("replace absent owner with symlink");
        } else {
            fs::write(&sandbox.owner, b"{\"created\":true}\n")
                .expect("replace absent owner with file");
        }

        let error = execute_prepared_backfill(&prepared)
            .expect_err("existence or symlink drift must block apply");
        assert!(error.to_string().contains("changed after backfill prepare"));
        sandbox.assert_no_transaction_residue();
    }
}

#[test]
fn prepared_mode_drift_blocks_before_binary_patch_and_preserves_mode() {
    let sandbox = Sandbox::new(true);
    let prepared = sandbox.prepare("mode-drift");
    let mut permissions = fs::metadata(&sandbox.owner)
        .expect("read owner metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&sandbox.owner, permissions).expect("drift owner mode");

    let error = execute_prepared_backfill(&prepared).expect_err("mode drift must block apply");
    assert!(
        error
            .to_string()
            .contains("mode changed after backfill prepare")
    );
    assert_eq!(
        fs::metadata(&sandbox.owner)
            .expect("read drifted mode")
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    sandbox.assert_no_transaction_residue();
}

#[test]
fn locale_governance_dirty_detached_and_commit_drift_stop_before_private_worktree() {
    for drift in ["dirty", "detached", "commit"] {
        let sandbox = Sandbox::new_locale();
        let prepared = sandbox.prepare(&format!("governance-{drift}"));
        match drift {
            "dirty" => fs::write(
                sandbox.root.join("src/layout/theme.liquid"),
                b"synthetic dirty source\n",
            )
            .expect("make source dirty"),
            "detached" => {
                git(&sandbox.root, ["checkout", "--detach", "-q"]);
            }
            "commit" => {
                fs::write(
                    sandbox.root.join("src/layout/theme.liquid"),
                    b"synthetic committed source drift\n",
                )
                .expect("write source commit drift");
                git(&sandbox.root, ["add", "src/layout/theme.liquid"]);
                git(
                    &sandbox.root,
                    ["commit", "-qm", "synthetic governance drift"],
                );
            }
            _ => unreachable!("closed governance drift fixture"),
        }

        let error = execute_prepared_backfill(&prepared)
            .expect_err("locale governance drift must block apply");
        assert!(
            error
                .to_string()
                .contains("locale governance source is not stable"),
            "unexpected governance error: {error}"
        );
        assert_eq!(
            fs::read(&sandbox.owner).expect("read unchanged locale owner"),
            b"{\"heading\":\"Current\"}\n"
        );
        sandbox.assert_no_transaction_residue();
    }
}

fn git<const N: usize>(root: &Path, arguments: [&str; N]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .env("GIT_AUTHOR_DATE", "2024-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2024-01-01T00:00:00Z")
        .output()
        .expect("run neutral Git fixture");
    assert!(
        output.status.success(),
        "neutral Git fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("UTF-8 Git output")
        .trim()
        .to_owned()
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir(destination).expect("create fixture directory");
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
