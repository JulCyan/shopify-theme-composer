#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use shopify_theme_composer::deploy::connected::SystemConnectedGitRunner;
use shopify_theme_composer::deploy::sync::{
    NETWORK_GIT_WAIT_DELAY, SyncGitCall, SyncGitEnvironment, SyncGitFamily, SyncGitRunner,
    SyncProcessContext, SyncProcessError, synchronize_connected_branch,
    synchronize_deploy_branch_with_runner,
};

const BRANCH: &str = "deploy/main/alpha-store/default";
const THEME_PATH: &str = "sections/fixture.liquid";

struct LocalGitFixture {
    _root: tempfile::TempDir,
    remote: PathBuf,
    connected: PathBuf,
    bot: PathBuf,
    source: PathBuf,
}

impl LocalGitFixture {
    fn new(initial_theme: &str) -> Self {
        let root = tempfile::tempdir().expect("create local Git fixture");
        let remote = root.path().join("origin.git");
        let seed = root.path().join("seed");
        let connected = root.path().join("connected");
        let bot = root.path().join("bot");
        let source = root.path().join("source");

        git(None, &["init", "--bare", "-q", path(&remote)]);
        git(None, &["init", "-q", "-b", BRANCH, path(&seed)]);
        configure_repository(&seed);
        write_file(&seed, THEME_PATH, initial_theme);
        git(Some(&seed), &["add", THEME_PATH]);
        git(Some(&seed), &["commit", "-qm", "synthetic base"]);
        git(Some(&seed), &["remote", "add", "origin", path(&remote)]);
        git(Some(&seed), &["push", "-q", "-u", "origin", BRANCH]);
        git(
            Some(&remote),
            &["symbolic-ref", "HEAD", &format!("refs/heads/{BRANCH}")],
        );

        for clone in [&connected, &bot, &source] {
            git(None, &["clone", "-q", path(&remote), path(clone)]);
            configure_repository(clone);
        }

        Self {
            _root: root,
            remote,
            connected,
            bot,
            source,
        }
    }
}

#[test]
fn local_bare_origin_native_sync_merges_local_and_remote_advances_then_binds_source_cas() {
    let fixture = LocalGitFixture::new("{% comment %}base{% endcomment %}\n");
    write_file(
        &fixture.connected,
        "snippets/local-fixture.liquid",
        "local\n",
    );
    git(
        Some(&fixture.connected),
        &["add", "snippets/local-fixture.liquid"],
    );
    git(
        Some(&fixture.connected),
        &["commit", "-qm", "synthetic local advance"],
    );
    let local_head = git_text(Some(&fixture.connected), &["rev-parse", "HEAD"]);

    write_file(&fixture.bot, "snippets/remote-fixture.liquid", "remote\n");
    git(
        Some(&fixture.bot),
        &["add", "snippets/remote-fixture.liquid"],
    );
    git(
        Some(&fixture.bot),
        &["commit", "-qm", "synthetic remote advance"],
    );
    let remote_head = git_text(Some(&fixture.bot), &["rev-parse", "HEAD"]);
    git(Some(&fixture.bot), &["push", "-q", "origin", BRANCH]);

    let (result, error) = synchronize_deploy_branch_with_runner(
        &fixture.source,
        &fixture.connected,
        BRANCH,
        &mut SystemConnectedGitRunner,
    );

    assert!(error.is_none(), "{error:?}");
    assert_eq!(result.connected_head_before, local_head);
    assert_eq!(result.remote_deploy_ref, remote_head);
    assert!(result.commit_availability_fetch_attempted);
    assert_eq!(result.evidence["sync_mode"], "merge");
    assert_eq!(result.evidence["remote_cas_head"], remote_head);
    for ancestor in [&local_head, &remote_head] {
        git(
            Some(&fixture.connected),
            &["merge-base", "--is-ancestor", ancestor, &result.deploy_ref],
        );
    }
    assert_eq!(
        git_text(
            Some(&fixture.source),
            &["rev-parse", &format!("origin/{BRANCH}")]
        ),
        remote_head
    );
    assert_eq!(
        git_text(Some(&fixture.connected), &["status", "--porcelain"]),
        ""
    );
}

#[test]
fn local_bare_origin_conflict_stops_without_auto_abort_and_preserves_manual_merge_state() {
    let fixture = LocalGitFixture::new("base\n");
    write_file(&fixture.connected, THEME_PATH, "local\n");
    git(Some(&fixture.connected), &["add", THEME_PATH]);
    git(
        Some(&fixture.connected),
        &["commit", "-qm", "synthetic local conflict"],
    );
    write_file(&fixture.bot, THEME_PATH, "remote\n");
    git(Some(&fixture.bot), &["add", THEME_PATH]);
    git(
        Some(&fixture.bot),
        &["commit", "-qm", "synthetic remote conflict"],
    );
    git(Some(&fixture.bot), &["push", "-q", "origin", BRANCH]);

    let (result, error) = synchronize_connected_branch(&fixture.connected, BRANCH);

    let error = error.expect("native pull conflict");
    assert_eq!(error.phase(), "pull");
    assert_eq!(
        result.evidence["conflict_paths"],
        serde_json::json!([THEME_PATH])
    );
    assert_eq!(result.evidence["conflict_paths_withheld"], false);
    assert_eq!(
        result.evidence["recovery_abort_command"],
        serde_json::json!(["git", "-C", path(&fixture.connected), "merge", "--abort"])
    );
    assert_eq!(
        git_text(
            Some(&fixture.connected),
            &["diff", "--name-only", "--diff-filter=U"]
        ),
        THEME_PATH
    );
    assert!(!git_text(Some(&fixture.connected), &["rev-parse", "MERGE_HEAD"]).is_empty());
}

#[test]
fn local_bare_origin_upload_pack_timeout_reaps_the_bounded_git_child() {
    let fixture = LocalGitFixture::new("base\n");
    let upload_pack = fixture._root.path().join("synthetic-upload-pack");
    std::fs::write(
        &upload_pack,
        "#!/bin/sh\nprintf 'started\\n' > \"$0.record\"\nexec /bin/sleep 5\n",
    )
    .expect("write blocking upload-pack");
    let mut permissions = std::fs::metadata(&upload_pack)
        .expect("blocking upload-pack metadata")
        .permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(&upload_pack, permissions).expect("make upload-pack executable");
    git(
        Some(&fixture.connected),
        &["config", "remote.origin.uploadpack", path(&upload_pack)],
    );
    assert_eq!(
        git_text(
            Some(&fixture.connected),
            &["config", "--get", "remote.origin.url"]
        ),
        path(&fixture.remote)
    );

    let call = SyncGitCall {
        root: fixture.connected.clone(),
        arguments: ["fetch", "origin", &format!("refs/heads/{BRANCH}")]
            .into_iter()
            .map(OsString::from)
            .collect(),
        family: SyncGitFamily::CombinedOutput,
        environment: SyncGitEnvironment::NonInteractive,
        timeout: Some(Duration::from_millis(500)),
        wait_delay: Some(NETWORK_GIT_WAIT_DELAY),
        context: SyncProcessContext::background(),
    };
    let started = Instant::now();
    let output = SyncGitRunner::run(&mut SystemConnectedGitRunner, call);

    assert_eq!(output.error, Some(SyncProcessError::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(PathBuf::from(format!("{}.record", upload_pack.display())).is_file());
}

fn configure_repository(root: &Path) {
    for (key, value) in [
        ("user.name", "Shopify Theme Composer Test"),
        ("user.email", "composer@example.com"),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("core.hooksPath", "/dev/null"),
        ("protocol.file.allow", "always"),
    ] {
        git(Some(root), &["config", key, value]);
    }
}

fn write_file(root: &Path, relative: &str, contents: &str) {
    let target = root.join(relative);
    std::fs::create_dir_all(target.parent().expect("fixture file parent"))
        .expect("create fixture directory");
    std::fs::write(target, contents).expect("write local Git fixture");
}

fn git_text(root: Option<&Path>, arguments: &[&str]) -> String {
    let output = git(root, arguments);
    String::from_utf8(output.stdout)
        .expect("Git fixture output is UTF-8")
        .trim()
        .to_owned()
}

fn git(root: Option<&Path>, arguments: &[&str]) -> Output {
    let mut command = Command::new("git");
    if let Some(root) = root {
        command.arg("-C").arg(root);
    }
    let output = command
        .args(arguments)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .output()
        .expect("run local Git fixture command");
    assert!(
        output.status.success(),
        "local Git fixture command failed: status={:?} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn path(value: &Path) -> &str {
    value.to_str().expect("synthetic fixture path is UTF-8")
}
