#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

use shopify_theme_composer::backfill::dev_snapshot::{
    ParsedDevSnapshotArguments, classify_dev_snapshot_path, execute_prepared_dev_snapshot_backfill,
    parse_dev_snapshot_arguments, prepare_dev_snapshot_backfill, validate_dev_snapshot_arguments,
};

struct Sandbox {
    _directory: tempfile::TempDir,
    root: PathBuf,
    snapshot: PathBuf,
    owner: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("create dev snapshot contract directory");
        let root = directory.path().join("project");
        copy_tree(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
            &root,
        );
        let snapshot = root.join(".runtime/pull/alpha-store/snapshot/theme");
        let owner = root.join("stores/alpha-store/templates/index.json");
        fs::create_dir_all(owner.parent().expect("owner parent")).expect("create owner parent");
        fs::write(&owner, b"{\"z\":2,\"a\":1}\n").expect("write owner");
        Self {
            _directory: directory,
            root,
            snapshot,
            owner,
        }
    }

    fn write_snapshot(&self, relative: &str, body: &[u8]) -> PathBuf {
        let target = self.snapshot.join(relative);
        fs::create_dir_all(target.parent().expect("snapshot parent"))
            .expect("create snapshot parent");
        fs::write(&target, body).expect("write snapshot");
        target
    }

    fn arguments(&self, apply: bool) -> ParsedDevSnapshotArguments {
        ParsedDevSnapshotArguments {
            root: self.root.clone(),
            store: "alpha-store".to_owned(),
            snapshot: self.snapshot.clone(),
            run_id: "contract".to_owned(),
            apply,
            json: true,
        }
    }
}

#[test]
fn parser_surface_stop_and_required_precedence_match_the_frozen_cli() {
    let parsed = parse_dev_snapshot_arguments(
        [
            "--store",
            "alpha-store",
            "--",
            "--snapshot",
            ".runtime/pull/alpha-store/run/theme",
            "--apply=false",
            "--json",
        ]
        .map(OsString::from)
        .into(),
    )
    .expect("parse dev snapshot options");
    assert_eq!(parsed.store, "alpha-store");
    assert_eq!(
        parsed.snapshot,
        PathBuf::from(".runtime/pull/alpha-store/run/theme")
    );
    assert!(!parsed.apply);
    assert!(parsed.json);

    let stopped = parse_dev_snapshot_arguments(
        ["operand", "--store", "alpha-store"]
            .map(OsString::from)
            .into(),
    )
    .expect("positional stops parsing");
    assert_eq!(
        validate_dev_snapshot_arguments(&stopped)
            .expect_err("stopped parser loses store")
            .to_string(),
        "--store is required"
    );

    let removed =
        parse_dev_snapshot_arguments(["--evidence-out", "retired"].map(OsString::from).into())
            .expect_err("retired surface stays removed");
    assert!(
        removed
            .to_string()
            .contains("flag provided but not defined")
    );
}

#[test]
fn dev_snapshot_classifier_keeps_its_distinct_owner_precedence() {
    let overlay = "stores/alpha-store";
    let cases = [
        ("config/settings_data.json", "accepted", "store_json"),
        ("sections/header-group.json", "accepted", "store_json"),
        ("templates/nested/product.json", "accepted", "store_json"),
        ("config/settings_schema.json", "accepted", "source_theme"),
        ("locales/en.default.json", "rejected", "no_backfill"),
        ("locales/nested/en.json", "rejected", "no_backfill"),
        ("assets/tooling.json", "rejected", "no_backfill"),
        (
            "templates/product.pagefly-demo.json",
            "rejected",
            "no_backfill",
        ),
        ("templates/index.JSON", "rejected", "no_backfill"),
        ("../templates/index.json", "rejected", "no_backfill"),
    ];
    for (path, status, bucket) in cases {
        let decision = classify_dev_snapshot_path(path, overlay);
        assert_eq!(decision.status, status, "{path}");
        assert_eq!(decision.target_bucket, bucket, "{path}");
    }
}

#[test]
fn prepared_apply_overwrites_post_prepare_drift_and_normalizes_noop_to_0644() {
    let sandbox = Sandbox::new();
    sandbox.write_snapshot("templates/index.json", b"{\"a\":1,\"z\":2}\n");
    let prepared = prepare_dev_snapshot_backfill(&sandbox.arguments(true))
        .expect("prepare dev snapshot apply");
    assert!(prepared.report().accepted_paths.is_some());

    fs::write(&sandbox.owner, b"{\"concurrent\":true}\n").expect("drift owner after prepare");
    let mut permissions = fs::metadata(&sandbox.owner)
        .expect("owner metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&sandbox.owner, permissions).expect("set drifted owner mode");

    let report = execute_prepared_dev_snapshot_backfill(&prepared)
        .expect("source behavior overwrites unguarded drift");
    assert!(report.apply);
    assert_eq!(
        fs::read(&sandbox.owner).expect("read normalized owner"),
        b"{\n  \"a\": 1,\n  \"z\": 2\n}\n"
    );
    assert_eq!(
        fs::metadata(&sandbox.owner)
            .expect("normalized owner metadata")
            .permissions()
            .mode()
            & 0o777,
        0o644
    );
}

#[test]
fn snapshot_and_target_symlinks_fail_at_their_frozen_boundaries() {
    let sandbox = Sandbox::new();
    let outside = sandbox.root.join("outside.json");
    fs::write(&outside, b"{}\n").expect("write outside sentinel");
    let link = sandbox.snapshot.join("templates/link.json");
    fs::create_dir_all(link.parent().expect("link parent")).expect("create link parent");
    symlink(&outside, &link).expect("create snapshot symlink");
    let error = prepare_dev_snapshot_backfill(&sandbox.arguments(false))
        .expect_err("snapshot symlink must fail the whole plan");
    assert!(error.to_string().contains("snapshot contains symlink"));

    fs::remove_file(&link).expect("remove snapshot symlink");
    sandbox.write_snapshot("templates/index.json", b"{\"snapshot\":true}\n");
    fs::remove_file(&sandbox.owner).expect("remove owner");
    symlink(&outside, &sandbox.owner).expect("create target symlink");
    let prepared = prepare_dev_snapshot_backfill(&sandbox.arguments(true))
        .expect("target symlink is a path decision");
    let error = execute_prepared_dev_snapshot_backfill(&prepared)
        .expect_err("apply preflight must block target symlink");
    assert!(error.to_string().contains("cannot apply"));
    assert_eq!(fs::read(&outside).expect("outside unchanged"), b"{}\n");
}

#[test]
fn temporary_prepare_failure_keeps_every_owner_unrenamed_and_cleans_temps() {
    let sandbox = Sandbox::new();
    sandbox.write_snapshot("config/settings_data.json", b"{\"snapshot\":true}\n");
    sandbox.write_snapshot("templates/index.json", b"{\"snapshot\":true}\n");
    let prepared = prepare_dev_snapshot_backfill(&sandbox.arguments(true))
        .expect("prepare two dev snapshot writes");

    let blocked_parent = sandbox.root.join("stores/alpha-store/config");
    fs::create_dir_all(blocked_parent.parent().expect("blocked parent owner"))
        .expect("create store root");
    fs::write(&blocked_parent, b"not a directory\n").expect("block first temp parent");
    let before = fs::read(&sandbox.owner).expect("read owner before failed apply");

    execute_prepared_dev_snapshot_backfill(&prepared)
        .expect_err("first temp prepare failure must stop before rename phase");
    assert_eq!(
        fs::read(&sandbox.owner).expect("read preserved owner"),
        before
    );
    assert_eq!(
        fs::read(&blocked_parent).expect("read retained blocker"),
        b"not a directory\n"
    );
    assert_eq!(
        temporary_files(sandbox.owner.parent().expect("owner parent")),
        0
    );
}

#[test]
fn later_rename_failure_retains_completed_prefix_and_cleans_remaining_temps() {
    let sandbox = Sandbox::new();
    sandbox.write_snapshot("config/settings_data.json", b"{\"snapshot\":true}\n");
    sandbox.write_snapshot("templates/index.json", b"{\"snapshot\":true}\n");
    let prepared = prepare_dev_snapshot_backfill(&sandbox.arguments(true))
        .expect("prepare ordered dev snapshot writes");

    fs::remove_file(&sandbox.owner).expect("remove later target");
    fs::create_dir(&sandbox.owner).expect("replace later target with directory");
    execute_prepared_dev_snapshot_backfill(&prepared)
        .expect_err("later rename must expose source partial-residue behavior");

    let completed = sandbox
        .root
        .join("stores/alpha-store/config/settings_data.json");
    assert_eq!(
        fs::read(&completed).expect("read completed prefix write"),
        b"{\n  \"snapshot\": true\n}\n"
    );
    assert!(
        sandbox.owner.is_dir(),
        "failed later target remains a directory"
    );
    assert_eq!(
        temporary_files(completed.parent().expect("config parent")),
        0
    );
    assert_eq!(
        temporary_files(sandbox.owner.parent().expect("template parent")),
        0
    );
}

fn temporary_files(directory: &Path) -> usize {
    fs::read_dir(directory)
        .expect("read temporary file parent")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
        .count()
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
