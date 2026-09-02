#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use shopify_theme_composer::composition::tree::{FrozenFile, FrozenTree, root_hash};
use shopify_theme_composer::deploy::theme_check::{
    SnapshotMetadata, SnapshotWalkEntry, SystemThemeCheckSnapshotFilesystem, ThemeCheckError,
    ThemeCheckSnapshotFilesystem, freeze_theme_check_snapshot,
    freeze_theme_check_snapshot_with_filesystem,
};

fn file(path: &str, body: &[u8], mode: u32) -> FrozenFile {
    FrozenFile {
        path: path.to_owned(),
        bytes: body.to_vec(),
        mode,
    }
}

#[derive(Default)]
struct RecordingState {
    calls: Vec<String>,
    parent: Option<PathBuf>,
    fail_once: Option<String>,
}

#[derive(Clone, Default)]
struct RecordingFilesystem {
    state: Arc<Mutex<RecordingState>>,
    system: SystemThemeCheckSnapshotFilesystem,
}

impl RecordingFilesystem {
    fn calls(&self) -> Vec<String> {
        self.state.lock().expect("recording lock").calls.clone()
    }

    fn parent(&self) -> Option<PathBuf> {
        self.state.lock().expect("recording lock").parent.clone()
    }

    fn fail_once(&self, action: &str) {
        self.state.lock().expect("recording lock").fail_once = Some(action.to_owned());
    }

    fn action(&self, verb: &str, path: &Path, mode: Option<u32>) -> String {
        let state = self.state.lock().expect("recording lock");
        let relative = state
            .parent
            .as_deref()
            .and_then(|parent| path.strip_prefix(parent).ok())
            .map(|relative| {
                if relative.as_os_str().is_empty() {
                    "parent".to_owned()
                } else {
                    relative.to_string_lossy().into_owned()
                }
            })
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        match mode {
            Some(mode) => format!("{verb}:{relative}:{mode:o}"),
            None => format!("{verb}:{relative}"),
        }
    }

    fn record(&self, action: String) -> io::Result<()> {
        let mut state = self.state.lock().expect("recording lock");
        state.calls.push(action.clone());
        if state.fail_once.as_deref() == Some(action.as_str()) {
            state.fail_once = None;
            return Err(io::Error::other("synthetic snapshot filesystem failure"));
        }
        Ok(())
    }
}

impl ThemeCheckSnapshotFilesystem for RecordingFilesystem {
    fn create_temp_parent(&mut self, label: &str) -> io::Result<PathBuf> {
        self.record(format!("temp:{label}"))?;
        let path = self.system.create_temp_parent(label)?;
        self.state.lock().expect("recording lock").parent = Some(path.clone());
        Ok(path)
    }

    fn create_directory(&mut self, path: &Path, mode: u32) -> io::Result<()> {
        self.record(self.action("mkdir", path, Some(mode)))?;
        self.system.create_directory(path, mode)
    }

    fn create_directories(&mut self, path: &Path, mode: u32) -> io::Result<()> {
        self.record(self.action("mkdir-all", path, Some(mode)))?;
        self.system.create_directories(path, mode)
    }

    fn write_file(&mut self, path: &Path, body: &[u8], mode: u32) -> io::Result<()> {
        self.record(self.action("write", path, Some(mode)))?;
        self.system.write_file(path, body, mode)
    }

    fn chmod(&mut self, path: &Path, mode: u32) -> io::Result<()> {
        self.record(self.action("chmod", path, Some(mode)))?;
        self.system.chmod(path, mode)
    }

    fn inspect_theme(&mut self, root: &Path) -> Result<FrozenTree, ThemeCheckError> {
        self.record(self.action("inspect", root, None))
            .map_err(|_| ThemeCheckError::new("snapshot-inspect", "synthetic inspect failure"))?;
        self.system.inspect_theme(root)
    }

    fn read_file(&mut self, path: &Path) -> io::Result<Vec<u8>> {
        self.record(self.action("read", path, None))?;
        self.system.read_file(path)
    }

    fn metadata(&mut self, path: &Path) -> io::Result<SnapshotMetadata> {
        self.record(self.action("metadata", path, None))?;
        self.system.metadata(path)
    }

    fn walk(&mut self, root: &Path) -> io::Result<Vec<SnapshotWalkEntry>> {
        self.record(self.action("walk", root, None))?;
        self.system.walk(root)
    }

    fn remove_all(&mut self, path: &Path) -> io::Result<()> {
        self.record(self.action("remove", path, None))?;
        self.system.remove_all(path)
    }
}

#[test]
fn empty_config_rejects_before_hash_temp_or_cleanup() {
    let filesystem = RecordingFilesystem::default();
    let observer = filesystem.clone();
    let invalid_theme = [file("not-a-theme-root.txt", b"invalid", 0o100600)];
    let error =
        freeze_theme_check_snapshot_with_filesystem("candidate", &invalid_theme, b"", filesystem)
            .expect_err("empty config must win before invalid theme hash");
    assert_eq!(error.category(), "snapshot-config");
    assert!(observer.calls().is_empty());

    let filesystem = RecordingFilesystem::default();
    let observer = filesystem.clone();
    let error = freeze_theme_check_snapshot_with_filesystem(
        "other",
        &[file("assets/app.js", b"app", 0o100644)],
        b"root: .\n",
        filesystem,
    )
    .expect_err("label must be exact");
    assert_eq!(error.category(), "snapshot-label");
    assert!(observer.calls().is_empty());
}

#[test]
fn snapshot_materializes_exact_modes_and_verifies_read_only_inputs() {
    let files = [
        file("assets/regular.js", b"regular", 0o100644),
        file("sections/nested/executable.liquid", b"executable", 0o100755),
    ];
    let expected_hash = root_hash(&files).expect("expected root");
    let mut snapshot =
        freeze_theme_check_snapshot("candidate", &files, b"root: .\n").expect("snapshot");
    let parent = snapshot
        .theme_root
        .parent()
        .expect("snapshot parent")
        .to_path_buf();

    assert_eq!(
        snapshot.inspection.root_sha256.as_deref(),
        Some(expected_hash.as_str())
    );
    assert_eq!(
        fs::symlink_metadata(snapshot.theme_root.join("assets/regular.js"))
            .expect("regular metadata")
            .permissions()
            .mode()
            & 0o777,
        0o444
    );
    assert_eq!(
        fs::symlink_metadata(
            snapshot
                .theme_root
                .join("sections/nested/executable.liquid")
        )
        .expect("executable metadata")
        .permissions()
        .mode()
            & 0o777,
        0o555
    );
    assert_eq!(
        fs::symlink_metadata(&snapshot.config_path)
            .expect("config metadata")
            .permissions()
            .mode()
            & 0o777,
        0o400
    );
    for directory in [
        snapshot.theme_root.join("sections/nested"),
        snapshot.theme_root.join("sections"),
        snapshot.theme_root.join("assets"),
        snapshot.theme_root.clone(),
    ] {
        assert_eq!(
            fs::symlink_metadata(directory)
                .expect("directory metadata")
                .permissions()
                .mode()
                & 0o777,
            0o555
        );
    }
    assert_eq!(
        fs::symlink_metadata(&parent)
            .expect("parent metadata")
            .permissions()
            .mode()
            & 0o777,
        0o500
    );
    snapshot.verify().expect("repeat verification");
    drop(snapshot);
    assert!(!parent.exists(), "Drop must attempt successful cleanup");
}

#[test]
fn materialization_order_is_build_then_readonly_then_verify() {
    let filesystem = RecordingFilesystem::default();
    let observer = filesystem.clone();
    let files = [
        file("assets/regular.js", b"regular", 0o100644),
        file("sections/nested/executable.liquid", b"executable", 0o100755),
    ];
    let snapshot =
        freeze_theme_check_snapshot_with_filesystem("candidate", &files, b"root: .\n", filesystem)
            .expect("recorded snapshot");

    assert_eq!(
        &observer.calls()[..18],
        [
            "temp:candidate",
            "mkdir:theme:700",
            "mkdir-all:theme/assets:700",
            "write:theme/assets/regular.js:644",
            "chmod:theme/assets/regular.js:644",
            "mkdir-all:theme/sections/nested:700",
            "write:theme/sections/nested/executable.liquid:755",
            "chmod:theme/sections/nested/executable.liquid:755",
            "write:theme-check.deploy.yml:400",
            "inspect:theme",
            "chmod:theme/assets/regular.js:444",
            "chmod:theme/sections/nested/executable.liquid:555",
            "walk:theme",
            "chmod:theme/sections/nested:555",
            "chmod:theme/sections:555",
            "chmod:theme/assets:555",
            "chmod:theme:555",
            "chmod:parent:500",
        ]
    );
    let calls = observer.calls();
    assert_eq!(calls[18], "inspect:theme");
    assert_eq!(calls[19], "read:theme-check.deploy.yml");
    assert!(calls[20].starts_with("metadata:theme/"));
    drop(snapshot);
    let calls = observer.calls();
    let cleanup_walk = calls
        .iter()
        .rposition(|call| call == "walk:parent")
        .expect("cleanup walk");
    assert_eq!(calls.last().map(String::as_str), Some("remove:parent"));
    assert!(cleanup_walk < calls.len() - 1);
}

#[test]
fn every_failure_after_temp_attempts_cleanup_without_replacing_error() {
    let files = [file("assets/app.js", b"app", 0o100644)];
    for (failure, category) in [
        ("mkdir:theme:700", "snapshot-materialize"),
        ("mkdir-all:theme/assets:700", "snapshot-materialize"),
        ("write:theme/assets/app.js:644", "snapshot-materialize"),
        ("chmod:theme/assets/app.js:644", "snapshot-materialize"),
        ("write:theme-check.deploy.yml:400", "snapshot-materialize"),
        ("inspect:theme", "snapshot-inspect"),
        ("chmod:theme/assets/app.js:444", "snapshot-materialize"),
        ("walk:theme", "snapshot-materialize"),
        ("chmod:theme/assets:555", "snapshot-materialize"),
        ("chmod:parent:500", "snapshot-materialize"),
        ("read:theme-check.deploy.yml", "snapshot-verify"),
        ("metadata:theme/assets/app.js", "snapshot-verify"),
        ("metadata:theme-check.deploy.yml", "snapshot-verify"),
        ("metadata:parent", "snapshot-verify"),
    ] {
        let filesystem = RecordingFilesystem::default();
        let observer = filesystem.clone();
        observer.fail_once(failure);
        let error = freeze_theme_check_snapshot_with_filesystem(
            "candidate",
            &files,
            b"root: .\n",
            filesystem,
        )
        .expect_err("injected failure");
        assert_eq!(error.category(), category, "failure={failure}");
        let calls = observer.calls();
        assert!(calls.iter().any(|call| call == "walk:parent"));
        assert_eq!(calls.last().map(String::as_str), Some("remove:parent"));
        assert!(
            !observer.parent().expect("allocated parent").exists(),
            "cleanup should remove parent after {failure}"
        );
    }
}

#[test]
fn repeat_verify_failures_still_defer_cleanup_to_snapshot_drop() {
    let filesystem = RecordingFilesystem::default();
    let observer = filesystem.clone();
    let files = [file("assets/app.js", b"app", 0o100644)];
    let mut snapshot =
        freeze_theme_check_snapshot_with_filesystem("candidate", &files, b"root: .\n", filesystem)
            .expect("snapshot");
    let parent = observer.parent().expect("snapshot parent");
    observer.fail_once("walk:theme");
    let error = snapshot.verify().expect_err("repeat verify walk failure");
    assert_eq!(error.category(), "snapshot-verify");
    assert!(
        parent.exists(),
        "verification itself must not cleanup early"
    );
    drop(snapshot);
    assert!(
        !parent.exists(),
        "Drop must still cleanup after verify failure"
    );
}

#[test]
fn cleanup_chmod_errors_are_ignored_and_lifo_is_caller_observable() {
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let candidate_fs = RecordingFilesystem::default();
    let candidate_observer = candidate_fs.clone();
    let baseline_fs = RecordingFilesystem::default();
    let baseline_observer = baseline_fs.clone();
    let files = [file("assets/app.js", b"app", 0o100644)];

    let candidate = freeze_theme_check_snapshot_with_filesystem(
        "candidate",
        &files,
        b"root: .\n",
        candidate_fs,
    )
    .expect("candidate snapshot");
    let baseline =
        freeze_theme_check_snapshot_with_filesystem("baseline", &files, b"root: .\n", baseline_fs)
            .expect("baseline snapshot");
    assert_ne!(candidate_observer.parent(), baseline_observer.parent());
    let candidate_parent = candidate_observer.parent().expect("candidate parent");
    let baseline_parent = baseline_observer.parent().expect("baseline parent");
    baseline_observer.fail_once("chmod:parent:700");
    drop(baseline);
    if baseline_parent.exists() {
        recover_snapshot(&baseline_parent);
    }
    events
        .lock()
        .expect("events lock")
        .push("baseline".to_owned());
    drop(candidate);
    let candidate_left_residue = candidate_parent.exists();
    if candidate_left_residue {
        recover_snapshot(&candidate_parent);
    }
    events
        .lock()
        .expect("events lock")
        .push("candidate".to_owned());

    assert_eq!(
        *events.lock().expect("events lock"),
        ["baseline", "candidate"]
    );
    assert_eq!(
        baseline_observer.calls().last().map(String::as_str),
        Some("remove:parent")
    );
    assert_eq!(
        candidate_observer.calls().last().map(String::as_str),
        Some("remove:parent")
    );
    assert!(
        !candidate_left_residue,
        "ordinary cleanup must not leave snapshot residue"
    );
}

#[test]
fn cleanup_walk_and_remove_errors_are_ignored_and_may_leave_residue() {
    let files = [file("assets/app.js", b"app", 0o100644)];
    for failure in ["walk:parent", "remove:parent"] {
        let filesystem = RecordingFilesystem::default();
        let observer = filesystem.clone();
        let snapshot = freeze_theme_check_snapshot_with_filesystem(
            "candidate",
            &files,
            b"root: .\n",
            filesystem,
        )
        .expect("snapshot");
        let parent = observer.parent().expect("snapshot parent");
        observer.fail_once(failure);
        drop(snapshot);
        let calls = observer.calls();
        assert!(calls.iter().any(|call| call == failure));
        assert!(calls.iter().any(|call| call == "remove:parent"));
        if failure == "remove:parent" {
            assert!(
                parent.exists(),
                "injected remove failure must leave observable snapshot residue"
            );
        }
        if parent.exists() {
            recover_snapshot(&parent);
        }
        assert!(!parent.exists(), "test recovery must remove residue");
    }
}

fn recover_snapshot(parent: &Path) {
    use shopify_theme_composer::deploy::theme_check::SnapshotEntryKind;

    let mut filesystem = SystemThemeCheckSnapshotFilesystem;
    if let Ok(entries) = filesystem.walk(parent) {
        for entry in entries {
            let mode = if entry.metadata.kind == SnapshotEntryKind::Directory {
                0o700
            } else {
                0o600
            };
            let _ = filesystem.chmod(&entry.path, mode);
        }
    }
    filesystem
        .remove_all(parent)
        .expect("remove injected cleanup residue");
}
