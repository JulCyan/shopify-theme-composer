use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use shopify_theme_composer::backfill::{
    BackfillProcessContext, CommitChange, CursorCommit, CursorWindow, analyze_cursor_window,
    analyze_cursor_window_with_context,
};
use shopify_theme_composer::composition::tree::{TreeKind, freeze_tree};
use shopify_theme_composer::deploy::lineage::{LineageOptions, run_lineage};

const SHOPIFY_BOT_NAME: &str = "shopify[bot]";
const SHOPIFY_BOT_EMAIL: &str = "79544226+shopify[bot]@users.noreply.github.com";

struct GitFixture {
    _temporary: tempfile::TempDir,
    root: PathBuf,
}

struct GovernedSeed {
    dist: PathBuf,
    base: String,
    artifact: String,
    deploy: String,
}

impl GitFixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().expect("create Git fixture");
        let root = temporary.path().join("repository");
        fs::create_dir(&root).expect("create repository root");
        run_git_at(&root, ["init", "-q", "-b", "source"]);
        run_git_at(&root, ["config", "user.name", "Neutral Operator"]);
        run_git_at(&root, ["config", "user.email", "operator@example.invalid"]);
        run_git_at(&root, ["config", "commit.gpgsign", "false"]);
        Self {
            _temporary: temporary,
            root,
        }
    }

    fn write(&self, relative: &str, body: &str) {
        let target = self.root.join(relative);
        fs::create_dir_all(target.parent().expect("fixture file parent"))
            .expect("create fixture parent");
        fs::write(target, body).expect("write fixture file");
    }

    fn commit(&self, message: &str) -> String {
        self.commit_as(message, "Neutral Operator", "operator@example.invalid")
    }

    fn commit_as_shopify_bot(&self, message: &str) -> String {
        self.commit_as(message, SHOPIFY_BOT_NAME, SHOPIFY_BOT_EMAIL)
    }

    fn commit_as(&self, message: &str, name: &str, email: &str) -> String {
        run_git_at(&self.root, ["add", "-A"]);
        run_git_at_with_identity(&self.root, ["commit", "-q", "-m", message], name, email);
        self.rev_parse("HEAD")
    }

    fn rev_parse(&self, reference: &str) -> String {
        String::from_utf8(run_git_at(&self.root, ["rev-parse", reference]).stdout)
            .expect("Git identity is UTF-8")
            .trim()
            .to_owned()
    }

    fn checkout(&self, arguments: impl IntoIterator<Item = &'static str>) {
        let mut values = vec!["checkout", "-q"];
        values.extend(arguments);
        run_git_at(&self.root, values);
    }

    fn merge(&self, branch: &str) -> String {
        run_git_at(&self.root, ["merge", "--no-ff", "--no-edit", "-q", branch]);
        self.rev_parse("HEAD")
    }

    fn seed_governed_lineage(&self, store: &str) -> GovernedSeed {
        let base = self.rev_parse("HEAD");
        let tree = self.rev_parse("HEAD^{tree}");
        let dist = self
            .root
            .parent()
            .expect("repository parent")
            .join(format!("dist-{store}"));
        copy_theme_file(&self.root, &dist, "layout/theme.liquid");
        copy_theme_file(&self.root, &dist, "templates/index.json");
        let root_hash = artifact_hash(&dist);
        let artifact = git_with_input(
            &self.root,
            ["commit-tree", tree.as_str()],
            artifact_message(store, &base, &root_hash).as_bytes(),
        );
        let deploy = git_with_input(
            &self.root,
            [
                "commit-tree",
                tree.as_str(),
                "-p",
                base.as_str(),
                "-p",
                artifact.as_str(),
            ],
            deploy_message(store, "source", &artifact, &root_hash, &base).as_bytes(),
        );
        run_git_at(
            &self.root,
            ["update-ref", "refs/heads/source", deploy.as_str()],
        );
        assert_eq!(self.rev_parse("HEAD"), deploy);
        GovernedSeed {
            dist,
            base,
            artifact,
            deploy,
        }
    }
}

fn run_git_at<'a>(root: &Path, arguments: impl IntoIterator<Item = &'a str>) -> Output {
    run_git_command(root, arguments, None)
}

fn run_git_at_with_identity<'a>(
    root: &Path,
    arguments: impl IntoIterator<Item = &'a str>,
    name: &str,
    email: &str,
) -> Output {
    run_git_command(root, arguments, Some((name, email)))
}

fn git_with_input<'a>(
    root: &Path,
    arguments: impl IntoIterator<Item = &'a str>,
    input: &[u8],
) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let mut child = command.spawn().expect("start Git fixture input command");
    child
        .stdin
        .take()
        .expect("Git fixture stdin")
        .write_all(input)
        .expect("write Git fixture stdin");
    let output = child
        .wait_with_output()
        .expect("wait for Git fixture input");
    assert!(
        output.status.success(),
        "Git fixture input command failed with status {:?}",
        output.status.code()
    );
    String::from_utf8(output.stdout)
        .expect("Git fixture input output is UTF-8")
        .trim()
        .to_owned()
}

fn run_git_command<'a>(
    root: &Path,
    arguments: impl IntoIterator<Item = &'a str>,
    identity: Option<(&str, &str)>,
) -> Output {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if let Some((name, email)) = identity {
        command
            .env("GIT_AUTHOR_NAME", name)
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_COMMITTER_NAME", name)
            .env("GIT_COMMITTER_EMAIL", email);
    }
    let output = command.output().expect("start Git fixture command");
    assert!(
        output.status.success(),
        "Git fixture command failed with status {:?}",
        output.status.code()
    );
    output
}

fn base_fixture(repository: &GitFixture) -> String {
    repository.write("templates/index.json", "{\"sections\":{},\"order\":[]}\n");
    repository.write("layout/theme.liquid", "neutral base\n");
    repository.commit("neutral base")
}

fn governed_base_fixture(repository: &GitFixture) -> String {
    repository.write(
        "templates/index.json",
        concat!(
            "{\n",
            "  \"name\": \"Base\",\n",
            "  \"sections\": {\n",
            "    \"main\": {\n",
            "      \"settings\": {\n",
            "        \"heading\": \"Base\"\n",
            "      }\n",
            "    }\n",
            "  },\n",
            "  \"order\": [\"main\"]\n",
            "}\n",
        ),
    );
    repository.write("layout/theme.liquid", "neutral base\n");
    repository.commit("neutral governed base")
}

fn copy_theme_file(source: &Path, target: &Path, relative: &str) {
    let destination = target.join(relative);
    fs::create_dir_all(destination.parent().expect("dist file parent"))
        .expect("create dist file parent");
    fs::copy(source.join(relative), destination).expect("copy governed theme file");
}

fn artifact_hash(root: &Path) -> String {
    freeze_tree(root, TreeKind::Source)
        .expect("freeze governed artifact")
        .root_sha256
        .expect("governed artifact root hash")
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

fn run_governed_lineage(
    repository: &GitFixture,
    seed: &GovernedSeed,
    expected_parent: &str,
) -> (String, String) {
    let output = run_lineage(LineageOptions {
        store: "alpha-store".to_owned(),
        source_root: repository.root.clone(),
        dist_root: seed.dist.clone(),
        connected_root: repository.root.clone(),
        expected_branch: "source".to_owned(),
        expected_parent: expected_parent.to_owned(),
        readback_base: String::new(),
        source_commit: expected_parent.to_owned(),
        artifact_root_sha256: artifact_hash(&seed.dist),
    });
    assert!(output.error.is_none(), "{:?}", output.error);
    (
        output.report.artifact_commit.expect("artifact commit"),
        output.report.deploy_commit.expect("deploy commit"),
    )
}

fn provenance<'a>(
    window: &'a CursorWindow,
    path: &str,
) -> &'a shopify_theme_composer::backfill::PathProvenance {
    window
        .provenance
        .iter()
        .find(|item| item.path == path)
        .unwrap_or_else(|| panic!("missing provenance for {path}"))
}

fn cursor_base<'a>(window: &'a CursorWindow, path: &str) -> &'a CursorCommit {
    window
        .base_by_path
        .get(path.as_bytes())
        .unwrap_or_else(|| panic!("missing cursor base for {path}"))
}

#[cfg(unix)]
fn real_git_executable() -> PathBuf {
    let path = std::env::var_os("PATH").expect("test PATH");
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join("git");
        if candidate.is_file() {
            return candidate.canonicalize().expect("canonical real Git");
        }
    }
    panic!("real Git executable is unavailable")
}

#[cfg(unix)]
fn run_fake_analyzer_child(
    mode: &str,
    root: &Path,
    cursor: &str,
    deploy: &str,
    commit: &str,
    parent: &str,
) -> (Output, Vec<serde_json::Value>) {
    use std::os::unix::fs::PermissionsExt;

    let temporary = tempfile::tempdir().expect("create fake Git fixture");
    let fake_git = temporary.path().join("git");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_backfill_git.py"),
        &fake_git,
    )
    .expect("copy fake Git fixture");
    fs::set_permissions(&fake_git, fs::Permissions::from_mode(0o755))
        .expect("make fake Git executable");
    let log = temporary.path().join("events.ndjson");
    fs::write(&log, []).expect("create fake Git event log");
    let original_path = std::env::var_os("PATH").expect("test PATH");
    let mut path_entries = vec![temporary.path().to_path_buf()];
    path_entries.extend(std::env::split_paths(&original_path));
    let child_path = std::env::join_paths(path_entries).expect("join fake Git PATH");
    let output = Command::new(std::env::current_exe().expect("current test executable"))
        .args(["--exact", "fake_git_analyzer_child_entry", "--nocapture"])
        .env("PATH", child_path)
        .env("SHOPIFY_THEME_COMPOSER_FAKE_GIT_MODE", mode)
        .env("SHOPIFY_THEME_COMPOSER_FAKE_GIT_LOG", &log)
        .env("SHOPIFY_THEME_COMPOSER_FAKE_GIT_ROOT", root)
        .env("SHOPIFY_THEME_COMPOSER_FAKE_GIT_CURSOR", cursor)
        .env("SHOPIFY_THEME_COMPOSER_FAKE_GIT_DEPLOY", deploy)
        .env("SHOPIFY_THEME_COMPOSER_FAKE_GIT_COMMIT", commit)
        .env("SHOPIFY_THEME_COMPOSER_FAKE_GIT_PARENT", parent)
        .env(
            "SHOPIFY_THEME_COMPOSER_FAKE_GIT_REAL",
            real_git_executable(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run fake Git analyzer child");
    let events = fs::read_to_string(log)
        .expect("read fake Git events")
        .lines()
        .map(|line| serde_json::from_str(line).expect("decode fake Git event"))
        .collect();
    (output, events)
}

#[test]
fn unknown_first_parent_commit_defers_every_changed_path_in_sorted_order() {
    let repository = GitFixture::new();
    let cursor = base_fixture(&repository);
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"main\":{}},\"order\":[\"main\"]}\n",
    );
    repository.write("assets/theme.js", "console.log('neutral');\n");
    let deploy = repository.commit("neutral untrusted deploy edit");

    let window = analyze_cursor_window(&repository.root, "alpha-store", &cursor, &deploy)
        .expect("analyze unknown cursor window");

    assert_eq!(
        window.deferred_paths,
        ["assets/theme.js", "templates/index.json"]
    );
    assert!(window.operational_paths.is_empty());
    assert!(window.artifact_excluded_paths.is_empty());
    assert!(window.base_by_path.is_empty());
    for path in ["assets/theme.js", "templates/index.json"] {
        assert_eq!(
            window
                .deferred_reason_by_path
                .get(path.as_bytes())
                .map(String::as_str),
            Some("unknown_provenance_deferred")
        );
        let item = provenance(&window, path);
        assert_eq!(item.latest_kind, "unknown");
        assert_eq!(
            item.changes,
            [CommitChange {
                commit: deploy.clone().into(),
                parent: cursor.clone().into(),
                kind: "unknown".to_owned(),
            }]
        );
    }
}

#[test]
fn consecutive_shopify_bot_commits_accumulate_exact_operational_provenance() {
    let repository = GitFixture::new();
    let cursor = base_fixture(&repository);
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"main\":{\"settings\":{\"heading\":\"One\"}}},\"order\":[\"main\"]}\n",
    );
    let first = repository.commit_as_shopify_bot("neutral operational template change");
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"main\":{\"settings\":{\"heading\":\"Two\"}}},\"order\":[\"main\"]}\n",
    );
    repository.write("config/settings_data.json", "{\"current\":{}}\n");
    let second = repository.commit_as_shopify_bot("neutral operational settings change");

    let window = analyze_cursor_window(&repository.root, "alpha-store", &cursor, &second)
        .expect("analyze operational cursor window");

    assert_eq!(
        window.operational_paths,
        ["config/settings_data.json", "templates/index.json"]
    );
    assert!(window.deferred_paths.is_empty());
    assert_eq!(
        cursor_base(&window, "templates/index.json").to_wire_string(),
        cursor
    );
    assert_eq!(
        cursor_base(&window, "config/settings_data.json").to_wire_string(),
        first
    );
    let template = provenance(&window, "templates/index.json");
    assert_eq!(template.first_operational_base, cursor);
    assert_eq!(template.semantic_base, template.first_operational_base);
    assert_eq!(template.latest_kind, "operational");
    assert!(!template.retained_operational);
    assert_eq!(
        template.changes,
        [
            CommitChange {
                commit: first.clone().into(),
                parent: template.first_operational_base.clone(),
                kind: "operational".to_owned(),
            },
            CommitChange {
                commit: second.into(),
                parent: first.into(),
                kind: "operational".to_owned(),
            },
        ]
    );
}

#[test]
fn native_pull_merge_keeps_inner_bot_commits_and_defers_first_parent_code() {
    let repository = GitFixture::new();
    let cursor = base_fixture(&repository);
    repository.checkout(["-b", "remote-shopify"]);
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"main\":{\"settings\":{\"heading\":\"Remote\"}}},\"order\":[\"main\"]}\n",
    );
    let first_bot = repository.commit_as_shopify_bot("neutral remote template change");
    repository.write(
        "config/settings_data.json",
        "{\"current\":{\"tone\":\"blue\"}}\n",
    );
    let second_bot = repository.commit_as_shopify_bot("neutral remote settings change");
    repository.checkout(["source"]);
    repository.write("layout/local-only.liquid", "neutral local change\n");
    let local = repository.commit("neutral local first-parent change");
    let deploy = repository.merge("remote-shopify");

    let window = analyze_cursor_window(&repository.root, "alpha-store", &cursor, &deploy)
        .expect("analyze trusted native merge");

    assert_eq!(
        window.operational_paths,
        ["config/settings_data.json", "templates/index.json"]
    );
    assert_eq!(window.deferred_paths, ["layout/local-only.liquid"]);
    for path in ["config/settings_data.json", "templates/index.json"] {
        assert_eq!(cursor_base(&window, path).to_wire_string(), local);
    }
    assert_eq!(
        provenance(&window, "templates/index.json").changes,
        [CommitChange {
            commit: first_bot.clone().into(),
            parent: cursor.clone().into(),
            kind: "operational".to_owned(),
        }]
    );
    assert_eq!(
        provenance(&window, "config/settings_data.json").changes,
        [CommitChange {
            commit: second_bot.into(),
            parent: first_bot.into(),
            kind: "operational".to_owned(),
        }]
    );
    assert_eq!(
        provenance(&window, "layout/local-only.liquid").latest_kind,
        "unknown"
    );
}

#[test]
fn cursor_on_native_merge_second_parent_is_rejected_before_window_analysis() {
    let repository = GitFixture::new();
    let cursor = base_fixture(&repository);
    repository.checkout(["-b", "remote-shopify"]);
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"remote\":{}},\"order\":[\"remote\"]}\n",
    );
    let second_parent = repository.commit_as_shopify_bot("neutral remote cursor candidate");
    repository.checkout(["source"]);
    repository.write("layout/local-only.liquid", "neutral first-parent change\n");
    repository.commit("neutral local change");
    let deploy = repository.merge("remote-shopify");

    let error = analyze_cursor_window(&repository.root, "alpha-store", &second_parent, &deploy)
        .expect_err("second-parent cursor must fail");

    assert!(error.to_string().contains("first-parent chain"));
    assert_ne!(second_parent, cursor);
}

#[test]
fn artifact_boundary_excludes_an_operational_json_absorbed_by_the_artifact_tree() {
    let repository = GitFixture::new();
    governed_base_fixture(&repository);
    let seed = repository.seed_governed_lineage("alpha-store");
    repository.write(
        "templates/index.json",
        concat!(
            "{\n",
            "  \"name\": \"Base\",\n",
            "  \"sections\": {\n",
            "    \"main\": {\n",
            "      \"settings\": {\n",
            "        \"heading\": \"Editor\"\n",
            "      }\n",
            "    }\n",
            "  },\n",
            "  \"order\": [\"main\"]\n",
            "}\n",
        ),
    );
    let bot = repository.commit_as_shopify_bot("neutral change absorbed by source");
    copy_theme_file(&repository.root, &seed.dist, "templates/index.json");
    let (_artifact, deploy) = run_governed_lineage(&repository, &seed, &bot);

    let window = analyze_cursor_window(&repository.root, "alpha-store", &seed.deploy, &deploy)
        .expect("analyze absorbed artifact boundary");

    assert!(window.operational_paths.is_empty());
    assert_eq!(window.artifact_excluded_paths, ["templates/index.json"]);
    let template = provenance(&window, "templates/index.json");
    assert_eq!(template.latest_kind, "artifact");
    assert!(!template.retained_operational);
    assert_eq!(template.changes.len(), 2);
    assert_eq!(template.changes[0].kind, "operational");
    assert_eq!(template.changes[1].kind, "artifact");
}

#[test]
fn artifact_boundary_rebases_an_operational_json_retained_by_the_deploy_tree() {
    let repository = GitFixture::new();
    governed_base_fixture(&repository);
    let seed = repository.seed_governed_lineage("alpha-store");
    repository.write(
        "templates/index.json",
        concat!(
            "{\n",
            "  \"name\": \"Base\",\n",
            "  \"sections\": {\n",
            "    \"main\": {\n",
            "      \"settings\": {\n",
            "        \"heading\": \"Editor\"\n",
            "      }\n",
            "    }\n",
            "  },\n",
            "  \"order\": [\"main\"]\n",
            "}\n",
        ),
    );
    let bot = repository.commit_as_shopify_bot("neutral retained operational change");
    fs::write(
        seed.dist.join("templates/index.json"),
        concat!(
            "{\n",
            "  \"name\": \"Source v2\",\n",
            "  \"sections\": {\n",
            "    \"main\": {\n",
            "      \"settings\": {\n",
            "        \"heading\": \"Base\"\n",
            "      }\n",
            "    }\n",
            "  },\n",
            "  \"order\": [\"main\"]\n",
            "}\n",
        ),
    )
    .expect("write nonoverlapping source artifact change");
    let (artifact, deploy) = run_governed_lineage(&repository, &seed, &bot);

    let window = analyze_cursor_window(&repository.root, "alpha-store", &seed.deploy, &deploy)
        .expect("analyze retained artifact boundary");

    assert_eq!(window.operational_paths, ["templates/index.json"]);
    assert!(window.artifact_excluded_paths.is_empty());
    assert_eq!(
        cursor_base(&window, "templates/index.json").to_wire_string(),
        artifact
    );
    let template = provenance(&window, "templates/index.json");
    assert_eq!(template.latest_kind, "artifact");
    assert_eq!(template.semantic_base, artifact);
    assert!(template.retained_operational);
    assert_eq!(template.changes.len(), 2);
}

#[test]
fn governed_lineage_for_another_store_fails_before_path_classification() {
    let repository = GitFixture::new();
    governed_base_fixture(&repository);
    let seed = repository.seed_governed_lineage("beta-store");

    let error = analyze_cursor_window(&repository.root, "alpha-store", &seed.base, &seed.deploy)
        .expect_err("cross-store lineage must fail");

    assert!(error.to_string().contains("belongs to another store"));
    assert_ne!(seed.artifact, seed.deploy);
}

#[test]
fn manually_changed_native_merge_is_unknown_instead_of_operational() {
    let repository = GitFixture::new();
    let cursor = base_fixture(&repository);
    repository.checkout(["-b", "remote-shopify"]);
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"remote\":{}},\"order\":[\"remote\"]}\n",
    );
    repository.commit_as_shopify_bot("neutral remote change for manual merge");
    repository.checkout(["source"]);
    repository.write("layout/local-only.liquid", "neutral local change\n");
    repository.commit("neutral local change before manual merge");
    run_git_at(
        &repository.root,
        ["merge", "--no-ff", "--no-commit", "remote-shopify"],
    );
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"manual\":{}},\"order\":[\"manual\"]}\n",
    );
    let deploy = repository.commit("neutral manually changed merge tree");

    let window = analyze_cursor_window(&repository.root, "alpha-store", &cursor, &deploy)
        .expect("analyze manual native merge");

    assert!(window.operational_paths.is_empty());
    assert_eq!(
        window.deferred_paths,
        ["layout/local-only.liquid", "templates/index.json"]
    );
    assert_eq!(
        provenance(&window, "templates/index.json").latest_kind,
        "unknown"
    );
}

#[test]
fn nonancestor_cursor_preserves_the_git_exit_category() {
    let repository = GitFixture::new();
    let deploy = base_fixture(&repository);
    let tree = repository.rev_parse("HEAD^{tree}");
    let unrelated = git_with_input(
        &repository.root,
        ["commit-tree", tree.as_str()],
        b"neutral unrelated cursor\n",
    );

    let error = analyze_cursor_window(&repository.root, "alpha-store", &unrelated, &deploy)
        .expect_err("nonancestor cursor must fail");

    assert!(error.to_string().contains("not an ancestor"));
    assert_eq!(error.exit_code(), Some(1));
}

#[test]
fn empty_first_parent_window_has_no_invented_provenance() {
    let repository = GitFixture::new();
    let commit = base_fixture(&repository);

    let window = analyze_cursor_window(&repository.root, "alpha-store", &commit, &commit)
        .expect("analyze empty cursor window");

    assert!(window.operational_paths.is_empty());
    assert!(window.artifact_excluded_paths.is_empty());
    assert!(window.deferred_paths.is_empty());
    assert!(window.base_by_path.is_empty());
    assert!(window.deferred_reason_by_path.is_empty());
    assert!(window.provenance.is_empty());
}

#[test]
fn shopify_bot_identity_predicate_is_exact_for_name_and_email() {
    for (name, email) in [
        (SHOPIFY_BOT_NAME, "shopify-bot@example.invalid"),
        ("Neutral Shopify Bot", SHOPIFY_BOT_EMAIL),
    ] {
        let repository = GitFixture::new();
        let cursor = base_fixture(&repository);
        repository.write(
            "templates/index.json",
            "{\"sections\":{\"near\":{}},\"order\":[\"near\"]}\n",
        );
        let deploy = repository.commit_as("neutral near-bot identity", name, email);

        let window = analyze_cursor_window(&repository.root, "alpha-store", &cursor, &deploy)
            .expect("analyze near-bot identity");

        assert!(window.operational_paths.is_empty());
        assert_eq!(window.deferred_paths, ["templates/index.json"]);
        assert_eq!(
            provenance(&window, "templates/index.json").latest_kind,
            "unknown"
        );
    }
}

#[test]
fn native_merge_with_any_nonbot_second_parent_commit_is_unknown() {
    let repository = GitFixture::new();
    let cursor = base_fixture(&repository);
    repository.checkout(["-b", "remote-shopify"]);
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"remote\":{}},\"order\":[\"remote\"]}\n",
    );
    repository.commit_as_shopify_bot("neutral bot commit before untrusted commit");
    repository.write("config/settings_data.json", "{\"current\":{}}\n");
    repository.commit("neutral nonbot second-parent commit");
    repository.checkout(["source"]);
    let deploy = repository.merge("remote-shopify");

    let window = analyze_cursor_window(&repository.root, "alpha-store", &cursor, &deploy)
        .expect("analyze mixed-identity native merge");

    assert!(window.operational_paths.is_empty());
    assert_eq!(
        window.deferred_paths,
        ["config/settings_data.json", "templates/index.json"]
    );
    assert!(
        window
            .provenance
            .iter()
            .all(|item| item.latest_kind == "unknown")
    );
}

#[test]
fn cursor_differential_child_entry() {
    let Some(root) = std::env::var_os("SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_ROOT") else {
        return;
    };
    let cursor = std::env::var("SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_CURSOR")
        .expect("backfill differential cursor");
    let deploy = std::env::var("SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_DEPLOY")
        .expect("backfill differential deploy");
    let window = analyze_cursor_window(Path::new(&root), "alpha-store", &cursor, &deploy)
        .expect("analyze Rust backfill differential window");
    let output = serde_json::json!({
        "operational_paths": window.operational_paths,
        "artifact_excluded_paths": window.artifact_excluded_paths,
        "deferred_paths": window.deferred_paths,
        "base_by_path": window.base_by_path,
        "deferred_reason_by_path": window.deferred_reason_by_path,
        "provenance": window.provenance,
    });
    println!(
        "RUST_BACKFILL_CURSOR={}",
        serde_json::to_string(&output).expect("encode Rust backfill differential window")
    );
}

#[test]
fn fake_git_analyzer_child_entry() {
    let Ok(mode) = std::env::var("SHOPIFY_THEME_COMPOSER_FAKE_GIT_MODE") else {
        return;
    };
    let root = PathBuf::from(
        std::env::var_os("SHOPIFY_THEME_COMPOSER_FAKE_GIT_ROOT").expect("fake Git analyzer root"),
    );
    let cursor =
        std::env::var("SHOPIFY_THEME_COMPOSER_FAKE_GIT_CURSOR").expect("fake Git analyzer cursor");
    let deploy =
        std::env::var("SHOPIFY_THEME_COMPOSER_FAKE_GIT_DEPLOY").expect("fake Git analyzer deploy");
    match mode.as_str() {
        "delegate" => {
            let window = analyze_cursor_window(&root, "alpha-store", &cursor, &deploy)
                .expect("delegate analyzer succeeds");
            assert!(!window.deferred_paths.is_empty());
        }
        "parent_failure" => {
            let error = analyze_cursor_window(&root, "alpha-store", &cursor, &deploy)
                .expect_err("parent resolution child failure");
            assert_eq!(error.exit_code(), Some(23));
            assert!(!error.to_string().contains("RAW_STDOUT_SENTINEL"));
            assert!(!error.to_string().contains("RAW_STDERR_SENTINEL"));
        }
        "malformed_commit" => {
            let window = analyze_cursor_window(&root, "alpha-store", &cursor, &deploy)
                .expect("noncanonical resolved parent remains a structured Git argument");
            assert_eq!(window.deferred_paths, ["templates/index.json"]);
        }
        "invalid_utf8_parent" => {
            let window = analyze_cursor_window(&root, "alpha-store", &cursor, &deploy)
                .expect("non-UTF-8 resolved parent remains one raw Git argument");
            assert_eq!(window.deferred_paths, ["templates/index.json"]);
            assert_eq!(
                window.provenance[0].changes[0].parent.to_wire_string(),
                "���"
            );
        }
        "malformed_identity" => {
            let error = analyze_cursor_window(&root, "alpha-store", &cursor, &deploy)
                .expect_err("malformed commit identity");
            assert!(
                error
                    .to_string()
                    .contains("unexpected commit identity payload")
            );
        }
        "unsafe_path" => {
            let window = analyze_cursor_window(&root, "alpha-store", &cursor, &deploy)
                .expect("unsafe unknown path remains deferred");
            assert_eq!(window.deferred_paths, ["../outside.json"]);
            assert_eq!(
                window
                    .deferred_reason_by_path
                    .get(b"../outside.json".as_slice())
                    .map(String::as_str),
                Some("unknown_provenance_deferred")
            );
        }
        "invalid_utf8_path" => {
            let window = analyze_cursor_window(&root, "alpha-store", &cursor, &deploy)
                .expect("invalid UTF-8 path remains a safely projected deferred path");
            assert_eq!(
                window.deferred_paths[0].to_wire_string(),
                "templates/index-���"
            );
            assert_eq!(
                window.provenance[0].path.to_wire_string(),
                "templates/index-���"
            );
        }
        "cancel_ancestor" => {
            let context = BackfillProcessContext::background();
            let cancellation = context.clone();
            let event_log = PathBuf::from(
                std::env::var_os("SHOPIFY_THEME_COMPOSER_FAKE_GIT_LOG")
                    .expect("fake Git cancellation event log"),
            );
            let canceller = std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while fs::metadata(&event_log).map_or(0, |item| item.len()) == 0
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                cancellation.cancel();
            });
            let error = analyze_cursor_window_with_context(
                &root,
                "alpha-store",
                &cursor,
                &deploy,
                &context,
            )
            .expect_err("ancestor child must honor caller cancellation");
            canceller.join().expect("join backfill canceller");
            assert_eq!(error.exit_code(), None);
            assert!(error.to_string().contains("cancelled"));
            assert!(!error.to_string().contains("RAW_STDOUT_SENTINEL"));
            assert!(!error.to_string().contains("RAW_STDERR_SENTINEL"));
        }
        _ => panic!("unknown fake Git analyzer mode"),
    }
}

#[cfg(unix)]
#[test]
fn system_analyzer_uses_the_exact_structured_git_call_order() {
    let repository = GitFixture::new();
    let cursor = base_fixture(&repository);
    repository.write(
        "templates/index.json",
        "{\"sections\":{\"unknown\":{}},\"order\":[\"unknown\"]}\n",
    );
    let deploy = repository.commit("neutral unknown call-order commit");
    let parent = cursor.clone();

    let (output, events) = run_fake_analyzer_child(
        "delegate",
        &repository.root,
        &cursor,
        &deploy,
        &deploy,
        &parent,
    );
    assert!(
        output.status.success(),
        "fake Git child failed with status {:?}",
        output.status.code()
    );
    let root = repository.root.to_string_lossy().into_owned();
    let expected = vec![
        vec![
            "-C".to_owned(),
            root.clone(),
            "merge-base".to_owned(),
            "--is-ancestor".to_owned(),
            cursor.clone(),
            deploy.clone(),
        ],
        vec![
            "-C".to_owned(),
            root.clone(),
            "rev-list".to_owned(),
            "--first-parent".to_owned(),
            deploy.clone(),
        ],
        vec![
            "-C".to_owned(),
            root.clone(),
            "rev-list".to_owned(),
            "--first-parent".to_owned(),
            "--reverse".to_owned(),
            format!("{cursor}..{deploy}"),
        ],
        vec![
            "-C".to_owned(),
            root.clone(),
            "rev-parse".to_owned(),
            "--verify".to_owned(),
            format!("{deploy}^1^{{commit}}"),
        ],
        vec![
            "-C".to_owned(),
            root.clone(),
            "show".to_owned(),
            "-s".to_owned(),
            "--format=%B".to_owned(),
            deploy.clone(),
        ],
        vec![
            "-C".to_owned(),
            root.clone(),
            "interpret-trailers".to_owned(),
            "--parse".to_owned(),
        ],
        vec![
            "-C".to_owned(),
            root.clone(),
            "show".to_owned(),
            "-s".to_owned(),
            "--format=%P%x00%an%x00%ae".to_owned(),
            deploy.clone(),
        ],
        vec![
            "-C".to_owned(),
            root.clone(),
            "show".to_owned(),
            "-s".to_owned(),
            "--format=%P".to_owned(),
            deploy.clone(),
        ],
        vec![
            "-C".to_owned(),
            root,
            "diff".to_owned(),
            "--no-renames".to_owned(),
            "--name-only".to_owned(),
            "-z".to_owned(),
            parent,
            deploy,
            "--".to_owned(),
        ],
    ];
    let actual = events
        .iter()
        .map(|event| {
            serde_json::from_value::<Vec<String>>(event["argv"].clone()).expect("fake Git argv")
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
    assert!(events.iter().all(|event| event["status"] == "delegate"));
}

#[cfg(unix)]
#[test]
fn fake_git_failures_and_malformed_outputs_stop_at_the_exact_prefix() {
    let temporary = tempfile::tempdir().expect("create synthetic fake Git root");
    let root = temporary.path().join("project");
    fs::create_dir(&root).expect("create synthetic fake Git project");
    let cursor = "a".repeat(40);
    let deploy = "b".repeat(40);
    let commit = "c".repeat(40);
    let parent = "d".repeat(40);
    for (mode, expected_calls, expected_last_status) in [
        ("parent_failure", 4, 23),
        ("malformed_commit", 9, 0),
        ("invalid_utf8_parent", 9, 0),
        ("malformed_identity", 7, 0),
        ("unsafe_path", 9, 0),
        ("invalid_utf8_path", 9, 0),
        ("cancel_ancestor", 1, 0),
    ] {
        let (output, events) =
            run_fake_analyzer_child(mode, &root, &cursor, &deploy, &commit, &parent);
        assert!(
            output.status.success(),
            "fake Git mode {mode} failed with child status {:?}: stdout={} stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(events.len(), expected_calls, "{mode}");
        if mode != "cancel_ancestor" {
            assert_eq!(
                events.last().expect("last event")["status"],
                expected_last_status
            );
        }
        assert!(
            events.iter().all(|event| {
                event["argv"]
                    .as_array()
                    .is_some_and(|argv| argv.first().and_then(|item| item.as_str()) == Some("-C"))
            }),
            "{mode} must use structured -C argv"
        );
        if mode == "malformed_commit" {
            let final_argv = events.last().expect("malformed parent final event")["argv"]
                .as_array()
                .expect("malformed parent argv");
            assert!(
                final_argv
                    .iter()
                    .any(|argument| argument.as_str() == Some("not-a-commit")),
                "noncanonical successful Git stdout remains one literal argument"
            );
        }
        if mode == "invalid_utf8_parent" {
            let final_argv = events.last().expect("invalid parent final event")["argv"]
                .as_array()
                .expect("invalid parent argv");
            assert!(
                final_argv
                    .iter()
                    .any(|argument| argument.as_str() == Some("<non-utf8:3>")),
                "fake Git must observe one exact raw non-UTF-8 argument"
            );
        }
        if mode == "cancel_ancestor" {
            assert_eq!(events[0]["status"], "started");
        }
    }
}
