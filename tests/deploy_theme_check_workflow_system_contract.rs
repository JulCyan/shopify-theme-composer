#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use shopify_theme_composer::composition::tree::{TreeKind, freeze_tree};
use shopify_theme_composer::deploy::plan::{Plan, Step, StepId, ThemeCheckMode};
use shopify_theme_composer::deploy::push::PushProcessContext;
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, TargetProcessContext,
};
use shopify_theme_composer::deploy::theme_check::{
    THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM, THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
    THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM, THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
    ThemeCheckCandidateAuthority, run_theme_check_workflow,
};

const CHILD_MARKER: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_WORKFLOW_CHILD";
const ROOT_ENV: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_WORKFLOW_ROOT";
const LOG_ENV: &str = "SHOPIFY_THEME_COMPOSER_THEME_CHECK_WORKFLOW_LOG";

fn plan(root: &Path) -> Plan {
    let dist = root.join("dist/alpha-store");
    let config = root.join("theme-check.yml");
    let command = vec![
        "shopify".to_owned(),
        "theme".to_owned(),
        "check".to_owned(),
        "--path".to_owned(),
        dist.to_string_lossy().into_owned(),
        "--config".to_owned(),
        config.to_string_lossy().into_owned(),
        "--fail-level".to_owned(),
        "error".to_owned(),
        "--no-color".to_owned(),
        "--output".to_owned(),
        "text".to_owned(),
    ];
    let requested = RequestedTarget {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: "dev".to_owned(),
        expected_name: String::new(),
        target_theme_id: String::new(),
        target_theme_name: String::new(),
        expected_role: String::new(),
        expected_connected_branch: "deploy/dev/store/default".to_owned(),
    };
    Plan {
        project_root: root.to_path_buf(),
        store: "alpha-store".to_owned(),
        source_class: "dev".to_owned(),
        feature_slug: "default".to_owned(),
        feature_slug_source: "default-feature-slug".to_owned(),
        source_branch_gate: None,
        deploy_branch: requested.expected_connected_branch.clone(),
        dist_root: dist.to_string_lossy().into_owned(),
        connected_root: root.join("connected").to_string_lossy().into_owned(),
        connected_origin: Vec::new(),
        connected_push_urls: Vec::new(),
        theme_check_mode: ThemeCheckMode::Pre,
        theme_check_config_path: config.to_string_lossy().into_owned(),
        requested_target: requested,
        target_resolution: Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: false,
            summary: "not needed by isolated workflow".to_owned(),
            error: None,
        },
        target: None,
        binding_matched: false,
        readback_paths: Vec::new(),
        steps: vec![Step {
            id: StepId::ThemeCheck,
            command,
            remote_write: false,
            required: true,
            summary: "planned Theme Check".to_owned(),
            status: None,
            evidence: None,
        }],
        remote_write: false,
        requires_confirm: false,
        live_write: false,
        publish_invoked: false,
        cannot_claim: Vec::new(),
        deploy_ref: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
        remote_deploy_ref: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
        connected_head_before: String::new(),
        run_id: "theme-check-system-workflow".to_owned(),
    }
}

#[test]
fn system_workflow_child_entry() {
    if std::env::var(CHILD_MARKER).as_deref() != Ok("1") {
        return;
    }
    let root = PathBuf::from(std::env::var_os(ROOT_ENV).expect("child root"));
    let log = PathBuf::from(std::env::var_os(LOG_ENV).expect("child log"));
    let plan = plan(&root);
    let frozen = freeze_tree(&root.join("dist/alpha-store"), TreeKind::Source)
        .expect("candidate inspection");
    let authority = ThemeCheckCandidateAuthority::DeployArtifact {
        artifact_root_sha256: frozen.root_sha256.expect("candidate root"),
    };

    let outcome = run_theme_check_workflow(
        &plan,
        &plan.steps[0].command,
        &authority,
        &TargetProcessContext::background(),
        &PushProcessContext::background(),
    );

    assert!(outcome.error.is_none(), "{:#?}", outcome.error);
    assert_eq!(
        outcome.evidence.as_ref().expect("evidence")["policy"],
        "absolute-zero-errors"
    );
    assert_eq!(
        outcome.cannot_claim,
        [
            THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM,
            THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
            THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
            THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM,
        ]
    );

    let calls = fs::read_to_string(log).expect("fake Shopify log");
    let rows = calls.lines().collect::<Vec<_>>();
    assert_eq!(rows.len(), 4, "calls={calls:?}");
    assert_eq!(rows[0], "version");
    assert!(rows[1].ends_with("--output text"));
    assert!(rows[2].ends_with("--output json"));
    assert_eq!(rows[3], "version");
    assert!(!calls.contains(&plan.dist_root));
    assert!(!calls.contains(&plan.theme_check_config_path));

    let text_arguments = rows[1].split_whitespace().collect::<Vec<_>>();
    let path_index = text_arguments
        .iter()
        .position(|argument| *argument == "--path")
        .expect("snapshot --path");
    let snapshot_theme = Path::new(text_arguments[path_index + 1]);
    assert!(
        !snapshot_theme.exists(),
        "candidate snapshot must be cleaned on return"
    );
}

#[test]
fn system_workflow_runs_identity_pty_json_and_cleanup_with_a_fake_shopify() {
    let fixture = tempfile::tempdir().expect("workflow fixture");
    let root = fixture.path();
    let bin = root.join("bin");
    fs::create_dir(&bin).expect("fake bin");
    fs::create_dir_all(root.join("dist/alpha-store/sections")).expect("candidate dirs");
    fs::write(
        root.join("dist/alpha-store/sections/main.liquid"),
        b"<main>synthetic</main>\n",
    )
    .expect("candidate file");
    fs::write(root.join("theme-check.yml"), b"root: .\n").expect("config");
    let log = root.join("shopify.log");
    let executable = bin.join("shopify-real");
    fs::write(
        &executable,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$SHOPIFY_THEME_COMPOSER_THEME_CHECK_WORKFLOW_LOG"
if [ "$1" = "version" ]; then
  printf '3.99.0-synthetic\n'
  exit 0
fi
last=""
for argument in "$@"; do last="$argument"; done
if [ "$last" = "text" ]; then
  printf 'Theme Check Summary.\n1 file inspected\nwith no offenses found.\n'
  exit 0
fi
if [ "$last" = "json" ]; then
  printf '[]'
  exit 0
fi
exit 31
"#,
    )
    .expect("fake Shopify");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).expect("fake mode");
    symlink("shopify-real", bin.join("shopify")).expect("fake symlink");

    let mut path_entries = vec![bin];
    path_entries.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("parent PATH"),
    ));
    let child = Command::new(std::env::current_exe().expect("test executable"))
        .arg("--exact")
        .arg("system_workflow_child_entry")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env(CHILD_MARKER, "1")
        .env(ROOT_ENV, root)
        .env(LOG_ENV, &log)
        .env(
            "PATH",
            std::env::join_paths(path_entries).expect("isolated PATH"),
        )
        .status()
        .expect("isolated workflow child");

    assert!(child.success());
}
