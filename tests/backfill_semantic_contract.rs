use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt as _, symlink};

use shopify_theme_composer::backfill::{
    CursorPath, CursorWindow, SemanticFileSnapshot, SemanticPathRequest, SemanticPrepareOptions,
    classify_path, materialized_locale_snapshot, plan_semantic_batch, plan_semantic_path,
    prepare_semantic_plan, read_candidate_snapshot, read_semantic_base_snapshot,
    read_target_snapshot,
};
use shopify_theme_composer::composition::tree::FrozenFile;

const REGULAR: &str = "100644";
const EXECUTABLE: &str = "100755";

fn snapshot(bytes: impl Into<Vec<u8>>) -> SemanticFileSnapshot {
    SemanticFileSnapshot {
        bytes: bytes.into(),
        exists: true,
        mode: REGULAR.to_owned(),
    }
}

fn executable(bytes: impl Into<Vec<u8>>) -> SemanticFileSnapshot {
    SemanticFileSnapshot {
        bytes: bytes.into(),
        exists: true,
        mode: EXECUTABLE.to_owned(),
    }
}

fn absent() -> SemanticFileSnapshot {
    SemanticFileSnapshot {
        bytes: Vec::new(),
        exists: false,
        mode: String::new(),
    }
}

fn request(
    path: &str,
    candidate: SemanticFileSnapshot,
    base: SemanticFileSnapshot,
    target: SemanticFileSnapshot,
) -> SemanticPathRequest {
    SemanticPathRequest {
        decision: classify_path(path, "stores/alpha-store"),
        candidate,
        base,
        target,
        materialized_current: None,
    }
}

#[test]
fn store_json_three_way_preserves_current_only_delta_order_and_preimage() {
    let base = snapshot(br#"{"settings":{"heading":"Base","local":"Base"},"order":["main"]}"#);
    let current = snapshot(
        br#"{
  "settings": {
    "local": "Local",
    "heading": "Base"
  },
  "order": ["main"]
}
"#,
    );
    let candidate =
        snapshot(br#"{"settings":{"heading":"Remote","local":"Base"},"order":["main"]}"#);
    let plan = plan_semantic_path(request(
        "templates/index.json",
        candidate,
        base,
        current.clone(),
    ));

    assert_eq!(plan.decision.status, "accepted");
    let summary = plan.decision.semantic.as_ref().expect("semantic summary");
    assert_eq!(summary.comparison, "semantic_changed");
    assert_eq!(summary.write_action, "written");
    assert_eq!(summary.json_pointers, ["/settings/heading"]);
    assert!(summary.changed);
    assert!(!summary.semantic_equal);

    let write = plan.prepared_write.expect("planned store JSON write");
    assert_eq!(write.target_path, "stores/alpha-store/templates/index.json");
    assert_eq!(write.relative_path, "templates/index.json");
    assert_eq!(write.desired_mode, REGULAR);
    assert!(write.target_exists);
    assert_eq!(write.target_content, current.bytes);
    assert_eq!(write.target_mode, REGULAR);
    assert_eq!(
        write.materialized_content,
        br#"{
  "settings": {
    "local": "Local",
    "heading": "Remote"
  },
  "order": [
    "main"
  ]
}
"#
    );
}

#[test]
fn semantic_number_equality_keeps_exact_current_bytes_and_has_no_write() {
    let current =
        snapshot(b"{\n  \"whole\": 1,\n  \"precise\": 90071992547409931234567890.000\n}\n");
    let plan = plan_semantic_path(request(
        "config/settings_data.json",
        snapshot(br#"{"precise":9007199254740993123456789e1,"whole":1e0}"#),
        snapshot(br#"{"whole":1,"precise":90071992547409931234567890}"#),
        current.clone(),
    ));

    let summary = plan.decision.semantic.as_ref().expect("semantic summary");
    assert_eq!(summary.comparison, "semantic_equal");
    assert_eq!(summary.write_action, "no-op");
    assert!(summary.semantic_equal);
    assert!(!summary.changed);
    assert!(summary.json_pointers.is_empty());
    assert!(plan.prepared_write.is_none());
    assert_eq!(
        current.bytes,
        b"{\n  \"whole\": 1,\n  \"precise\": 90071992547409931234567890.000\n}\n"
    );
}

#[test]
fn same_pointer_conflict_is_accepted_for_store_but_rejected_for_locale() {
    let base = snapshot(br#"{"general":{"title":"Base"}}"#);
    let current = snapshot(br#"{"general":{"title":"Local"}}"#);
    let candidate = snapshot(br#"{"general":{"title":"Remote"}}"#);

    let store = plan_semantic_path(request(
        "templates/index.json",
        candidate.clone(),
        base.clone(),
        current.clone(),
    ));
    assert_eq!(store.decision.status, "accepted");
    assert_eq!(store.decision.reason, "store json path");
    let store_summary = store.decision.semantic.as_ref().expect("store summary");
    assert_eq!(store_summary.comparison, "conflict");
    assert_eq!(store_summary.write_action, "blocked");
    assert_eq!(store_summary.json_pointers, ["/general/title"]);
    assert!(store_summary.error.contains("/general/title"));
    assert!(store.prepared_write.is_none());

    let mut locale_request = request("locales/custom.json", candidate, base, current.clone());
    locale_request.materialized_current = Some(current);
    let locale = plan_semantic_path(locale_request);
    assert_eq!(locale.decision.status, "rejected");
    assert_eq!(locale.decision.target_bucket, "no_backfill");
    assert!(locale.decision.target_path.is_empty());
    assert_eq!(locale.decision.reason, "locale_semantic_blocked");
    let locale_summary = locale.decision.semantic.as_ref().expect("locale summary");
    assert_eq!(locale_summary.comparison, "conflict");
    assert_eq!(locale_summary.json_pointers, ["/general/title"]);
    assert!(locale.prepared_write.is_none());
}

#[test]
fn deletion_invalid_json_and_locale_executable_mode_are_closed_decisions() {
    let deletion = plan_semantic_path(request(
        "templates/index.json",
        absent(),
        snapshot(br#"{"value":"base"}"#),
        snapshot(br#"{"value":"current"}"#),
    ));
    assert_eq!(deletion.decision.status, "rejected");
    assert_eq!(deletion.decision.reason, "candidate_deletion_deferred");
    let deletion_summary = deletion
        .decision
        .semantic
        .as_ref()
        .expect("deletion summary");
    assert_eq!(deletion_summary.comparison, "invalid");
    assert_eq!(deletion_summary.write_action, "blocked");

    let invalid = plan_semantic_path(request(
        "templates/index.json",
        snapshot(br#"{"value":"#),
        snapshot(br#"{"value":"base"}"#),
        snapshot(br#"{"value":"current"}"#),
    ));
    assert_eq!(invalid.decision.status, "accepted");
    let invalid_summary = invalid.decision.semantic.as_ref().expect("invalid summary");
    assert_eq!(invalid_summary.comparison, "invalid");
    assert_eq!(invalid_summary.write_action, "blocked");
    assert!(invalid.prepared_write.is_none());

    let mut locale_request = request(
        "locales/custom.json",
        executable(br#"{"value":"candidate"}"#),
        snapshot(br#"{"value":"base"}"#),
        snapshot(br#"{"value":"base"}"#),
    );
    locale_request.materialized_current = Some(snapshot(br#"{"value":"base"}"#));
    let locale = plan_semantic_path(locale_request);
    assert_eq!(locale.decision.status, "rejected");
    assert_eq!(locale.decision.reason, "candidate_path_invalid");
    assert_eq!(
        locale
            .decision
            .semantic
            .as_ref()
            .expect("locale mode summary")
            .write_action,
        "blocked"
    );
}

#[test]
fn locale_uses_complete_materialized_current_and_strips_transport_header() {
    let header = b"/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n";
    let mut target_bytes = header.to_vec();
    target_bytes.extend_from_slice(br#"{"general":{"title":"Base"},"local":{"kept":true}}"#);
    let target = snapshot(target_bytes);
    let mut locale_request = request(
        "locales/custom.json",
        snapshot(br#"{"general":{"title":"Remote"}}"#),
        snapshot(br#"{"general":{"title":"Base"}}"#),
        target.clone(),
    );
    locale_request.materialized_current = Some(target.clone());

    let plan = plan_semantic_path(locale_request);
    let summary = plan.decision.semantic.as_ref().expect("locale summary");
    assert_eq!(summary.write_action, "written");
    assert_eq!(summary.json_pointers, ["/general/title"]);
    let write = plan.prepared_write.expect("locale write");
    assert!(!write.materialized_content.starts_with(b"/*"));
    assert_eq!(
        write.materialized_content,
        br#"{
  "general": {
    "title": "Remote"
  },
  "local": {
    "kept": true
  }
}
"#
    );
    assert_eq!(write.target_content, target.bytes);
}

#[test]
fn locale_missing_frozen_owner_drift_and_new_owner_have_distinct_results() {
    let existing = snapshot(br#"{"general":{"title":"Owner"}}"#);
    let missing_frozen = plan_semantic_path(request(
        "locales/custom.json",
        snapshot(br#"{"general":{"title":"Remote"}}"#),
        snapshot(br#"{"general":{"title":"Base"}}"#),
        existing.clone(),
    ));
    assert_eq!(missing_frozen.decision.status, "rejected");
    assert_eq!(missing_frozen.decision.reason, "locale_semantic_blocked");
    assert!(
        missing_frozen
            .decision
            .semantic
            .as_ref()
            .expect("missing frozen summary")
            .error
            .contains("missing")
    );

    let mut drift_request = request(
        "locales/custom.json",
        snapshot(br#"{"general":{"title":"Remote"}}"#),
        snapshot(br#"{"general":{"title":"Base"}}"#),
        existing,
    );
    drift_request.materialized_current = Some(snapshot(br#"{"general":{"title":"Other"}}"#));
    let drift = plan_semantic_path(drift_request);
    assert_eq!(drift.decision.reason, "locale_semantic_blocked");
    assert!(
        drift
            .decision
            .semantic
            .as_ref()
            .expect("drift summary")
            .error
            .contains("drifted")
    );

    let new_owner = plan_semantic_path(request(
        "locales/new.json",
        snapshot(b"{\n  \"general\": {\"title\": \"New\"}\n}\n"),
        absent(),
        absent(),
    ));
    assert_eq!(new_owner.decision.status, "accepted");
    assert_eq!(
        new_owner
            .decision
            .semantic
            .as_ref()
            .expect("new owner summary")
            .write_action,
        "written"
    );
    let write = new_owner.prepared_write.expect("new locale owner write");
    assert!(!write.target_exists);
    assert!(write.target_content.is_empty());
    assert!(write.target_mode.is_empty());
}

#[test]
fn mode_only_store_change_is_planned_without_claiming_semantic_change() {
    let bytes = br#"{"value":"same"}"#;
    let plan = plan_semantic_path(request(
        "templates/index.json",
        executable(bytes),
        snapshot(bytes),
        snapshot(bytes),
    ));
    let summary = plan.decision.semantic.as_ref().expect("mode summary");
    assert_eq!(summary.comparison, "semantic_equal");
    assert_eq!(summary.write_action, "written");
    assert!(!summary.changed);
    assert!(summary.semantic_equal);
    assert_eq!(
        plan.prepared_write.expect("mode write").desired_mode,
        EXECUTABLE
    );
}

#[test]
fn batch_collects_blocked_locale_and_valid_store_without_touching_owner_files() {
    let temporary = tempfile::tempdir().expect("create dry semantic fixture");
    let locale_owner = temporary.path().join("locale.json");
    let store_owner = temporary.path().join("template.json");
    fs::write(&locale_owner, b"locale-before").expect("write locale sentinel");
    fs::write(&store_owner, b"store-before").expect("write store sentinel");

    let mut locale = request(
        "locales/custom.json",
        snapshot(br#"{"value":"remote"}"#),
        snapshot(br#"{"value":"base"}"#),
        snapshot(br#"{"value":"local"}"#),
    );
    locale.materialized_current = Some(snapshot(br#"{"value":"local"}"#));
    let store = request(
        "templates/index.json",
        snapshot(br#"{"value":"remote"}"#),
        snapshot(br#"{"value":"base"}"#),
        snapshot(br#"{"value":"base"}"#),
    );
    let plan = plan_semantic_batch(vec![locale, store]);

    assert_eq!(plan.accepted_paths.len(), 1);
    assert_eq!(plan.accepted_paths[0].path, "templates/index.json");
    assert_eq!(plan.rejected_paths.len(), 1);
    assert_eq!(plan.rejected_paths[0].path, "locales/custom.json");
    assert_eq!(plan.semantic_diff_summary.len(), 2);
    assert_eq!(plan.prepared_writes.len(), 1);
    assert_eq!(fs::read(&locale_owner).unwrap(), b"locale-before");
    assert_eq!(fs::read(&store_owner).unwrap(), b"store-before");
}

#[test]
fn target_snapshot_freezes_absence_bytes_mode_and_rejects_symlinks() {
    let temporary = tempfile::tempdir().expect("create target snapshot fixture");
    let root = temporary.path();
    fs::create_dir(root.join("stores")).expect("create owner directory");
    fs::write(root.join("stores/regular.json"), b"regular\n").expect("write regular owner");
    fs::write(root.join("stores/executable.json"), b"executable\n")
        .expect("write executable owner");
    #[cfg(unix)]
    fs::set_permissions(
        root.join("stores/executable.json"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("set executable owner mode");

    let regular = read_target_snapshot(root, "stores/regular.json").expect("regular snapshot");
    assert_eq!(regular, snapshot(b"regular\n"));
    let executable_snapshot =
        read_target_snapshot(root, "stores/executable.json").expect("executable snapshot");
    #[cfg(unix)]
    assert_eq!(executable_snapshot, executable(b"executable\n"));
    #[cfg(not(unix))]
    assert_eq!(executable_snapshot, snapshot(b"executable\n"));
    assert_eq!(
        read_target_snapshot(root, "stores/missing.json").expect("missing snapshot"),
        absent()
    );

    #[cfg(unix)]
    {
        symlink(
            root.join("stores/regular.json"),
            root.join("stores/link.json"),
        )
        .expect("create target symlink");
        assert!(
            read_target_snapshot(root, "stores/link.json")
                .expect_err("target symlink must fail")
                .to_string()
                .contains("symlink")
        );
    }
    assert!(read_target_snapshot(root, "../outside.json").is_err());
}

#[test]
fn locale_current_is_projected_only_from_the_frozen_composition_file() {
    let files = vec![
        FrozenFile {
            path: "locales/custom.json".to_owned(),
            bytes: br#"{"owner":"composition"}"#.to_vec(),
            mode: 0o100644,
        },
        FrozenFile {
            path: "templates/index.json".to_owned(),
            bytes: br#"{"owner":"store"}"#.to_vec(),
            mode: 0o100644,
        },
    ];
    assert_eq!(
        materialized_locale_snapshot(&files, "locales/custom.json")
            .expect("materialized locale authority"),
        Some(snapshot(br#"{"owner":"composition"}"#))
    );
    assert_eq!(
        materialized_locale_snapshot(&files, "locales/missing.json")
            .expect("missing materialized locale"),
        None
    );
    assert!(materialized_locale_snapshot(&files, "templates/index.json").is_err());
}

#[test]
fn candidate_and_base_snapshot_use_structured_git_tree_blob_and_owner_fallback() {
    let fixture = GitFixture::new();
    fixture.write(
        "stores/alpha-store/templates/index.json",
        br#"{"value":"base-owner"}"#,
    );
    fixture.write("templates/product.json", br#"{"value":"runtime"}"#);
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-q", "-m", "neutral snapshot"]);
    let commit = fixture.git(&["rev-parse", "HEAD"]);

    let direct = read_candidate_snapshot(&fixture.root, commit.trim(), "templates/product.json")
        .expect("candidate snapshot");
    assert_eq!(direct, snapshot(br#"{"value":"runtime"}"#));
    let missing = read_candidate_snapshot(&fixture.root, commit.trim(), "templates/missing.json")
        .expect("missing candidate snapshot");
    assert_eq!(missing, absent());
    let fallback = read_semantic_base_snapshot(
        &fixture.root,
        commit.trim(),
        "templates/index.json",
        "stores/alpha-store/templates/index.json",
    )
    .expect("owner fallback snapshot");
    assert_eq!(fallback, snapshot(br#"{"value":"base-owner"}"#));
    assert!(read_candidate_snapshot(&fixture.root, commit.trim(), "../outside.json").is_err());
}

#[test]
fn dry_semantic_prepare_reads_frozen_git_and_owner_snapshots_without_writing() {
    let fixture = GitFixture::new();
    fixture.write(
        "templates/index.json",
        br#"{"value":"Base","local":"Base"}"#,
    );
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-q", "-m", "neutral base"]);
    let base = fixture.git(&["rev-parse", "HEAD"]);
    fixture.write(
        "templates/index.json",
        br#"{"value":"Remote","local":"Base"}"#,
    );
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-q", "-m", "neutral candidate"]);
    let candidate = fixture.git(&["rev-parse", "HEAD"]);
    fixture.write(
        "stores/alpha-store/templates/index.json",
        br#"{"value":"Base","local":"Local"}"#,
    );
    let owner = fixture.root.join("stores/alpha-store/templates/index.json");
    let owner_before = fs::read(&owner).expect("read owner before dry plan");

    let path = CursorPath::from("templates/index.json");
    let mut base_by_path = BTreeMap::new();
    base_by_path.insert(path.clone(), base.trim().into());
    let window = CursorWindow {
        operational_paths: vec![path],
        artifact_excluded_paths: Vec::new(),
        deferred_paths: Vec::new(),
        base_by_path,
        deferred_reason_by_path: BTreeMap::new(),
        provenance: Vec::new(),
    };
    let plan = prepare_semantic_plan(SemanticPrepareOptions {
        root: &fixture.root,
        store_overlay_path: "stores/alpha-store",
        default_base_commit: base.trim(),
        candidate_commit: candidate.trim(),
        window: &window,
        materialized_files: &[],
    })
    .expect("prepare dry semantic plan");

    assert_eq!(plan.accepted_paths.len(), 1);
    assert!(plan.rejected_paths.is_empty());
    assert_eq!(plan.prepared_writes.len(), 1);
    assert_eq!(
        plan.prepared_writes[0].materialized_content,
        br#"{
  "value": "Remote",
  "local": "Local"
}
"#
    );
    assert_eq!(fs::read(owner).unwrap(), owner_before);
}

#[cfg(unix)]
#[test]
fn semantic_prepare_turns_target_symlink_into_a_closed_path_decision() {
    let fixture = GitFixture::new();
    fixture.write("templates/index.json", br#"{"value":"candidate"}"#);
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-q", "-m", "neutral candidate"]);
    let commit = fixture.git(&["rev-parse", "HEAD"]);
    let owner = fixture.root.join("stores/alpha-store/templates/index.json");
    fs::create_dir_all(owner.parent().expect("symlink owner parent"))
        .expect("create symlink owner parent");
    symlink(fixture.root.join("templates/index.json"), &owner)
        .expect("create semantic owner symlink");

    let path = CursorPath::from("templates/index.json");
    let mut base_by_path = BTreeMap::new();
    base_by_path.insert(path.clone(), commit.trim().into());
    let window = CursorWindow {
        operational_paths: vec![path],
        artifact_excluded_paths: Vec::new(),
        deferred_paths: Vec::new(),
        base_by_path,
        deferred_reason_by_path: BTreeMap::new(),
        provenance: Vec::new(),
    };
    let plan = prepare_semantic_plan(SemanticPrepareOptions {
        root: &fixture.root,
        store_overlay_path: "stores/alpha-store",
        default_base_commit: commit.trim(),
        candidate_commit: commit.trim(),
        window: &window,
        materialized_files: &[],
    })
    .expect("symlink is a path-local decision");

    assert!(plan.accepted_paths.is_empty());
    assert_eq!(plan.rejected_paths.len(), 1);
    assert_eq!(plan.rejected_paths[0].reason, "target_path_rejected");
    assert_eq!(
        plan.rejected_paths[0]
            .semantic
            .as_ref()
            .expect("target rejection summary")
            .summary,
        "target path rejected"
    );
    assert!(plan.prepared_writes.is_empty());
}

#[test]
fn array_changes_and_escaped_pointers_are_sorted_and_header_is_preserved_for_store_json() {
    let header = "/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n";
    let current = format!("{header}{{\"a/b\":1,\"a~b\":1,\"order\":[\"old\"]}}");
    let plan = plan_semantic_path(request(
        "sections/header.json",
        snapshot(br#"{"a/b":2,"a~b":2,"order":["new"]}"#),
        snapshot(br#"{"a/b":1,"a~b":1,"order":["old"]}"#),
        snapshot(current.as_bytes()),
    ));
    let summary = plan.decision.semantic.as_ref().expect("pointer summary");
    assert_eq!(summary.json_pointers, ["/a~0b", "/a~1b", "/order"]);
    let write = plan.prepared_write.expect("header-preserving write");
    assert!(write.materialized_content.starts_with(header.as_bytes()));
    assert!(write.materialized_content.ends_with(b"\n"));
}

#[test]
fn json_mutation_boundaries_are_stable() {
    let duplicate = plan_semantic_path(request(
        "templates/index.json",
        snapshot(br#"{"a":1,"\u0061":2}"#),
        snapshot(br#"{"a":1}"#),
        snapshot(br#"{"a":1}"#),
    ));
    let duplicate_summary = duplicate
        .decision
        .semantic
        .as_ref()
        .expect("duplicate-key summary");
    assert_eq!(duplicate_summary.comparison, "invalid");
    assert_eq!(duplicate_summary.write_action, "blocked");
    assert!(duplicate.prepared_write.is_none());

    let huge_exponent = format!("1{}", "0".repeat(256));
    let huge_prior_exponent = "9".repeat(256);
    let current = format!(r#"{{"value":1e{huge_exponent}}}"#);
    let candidate = format!(r#"{{"value":10e{huge_prior_exponent}}}"#);
    let huge = plan_semantic_path(request(
        "templates/index.json",
        snapshot(candidate.into_bytes()),
        snapshot(current.as_bytes()),
        snapshot(current.as_bytes()),
    ));
    let huge_summary = huge
        .decision
        .semantic
        .as_ref()
        .expect("huge-number summary");
    assert_eq!(huge_summary.comparison, "semantic_equal");
    assert_eq!(huge.materialized_content, current.as_bytes());

    for candidate in [
        br#"{"value":"\ud800"}"#.to_vec(),
        b"{\"value\":\"\xff\"}".to_vec(),
    ] {
        let replacement = plan_semantic_path(request(
            "templates/index.json",
            snapshot(candidate),
            snapshot(br#"{"value":"Base"}"#),
            snapshot(br#"{"value":"Base"}"#),
        ));
        assert_eq!(
            replacement
                .decision
                .semantic
                .as_ref()
                .expect("replacement summary")
                .comparison,
            "semantic_changed"
        );
        assert_eq!(
            replacement.materialized_content,
            b"{\n  \"value\": \"\xef\xbf\xbd\"\n}\n"
        );
    }

    let line_separator = plan_semantic_path(request(
        "templates/index.json",
        snapshot("{\"value\":\"\u{2028}\"}".as_bytes()),
        snapshot(br#"{"value":"Base"}"#),
        snapshot(br#"{"value":"Base"}"#),
    ));
    assert_eq!(
        line_separator.materialized_content,
        b"{\n  \"value\": \"\\u2028\"\n}\n"
    );
}

#[test]
fn deep_semantic_json_never_aborts_the_caller() {
    for depth in [10_000usize, 10_001, 10_002] {
        let output = Command::new(std::env::current_exe().expect("semantic test executable"))
            .arg("--exact")
            .arg("semantic_json_depth_child_entry")
            .arg("--nocapture")
            .env(
                "SHOPIFY_THEME_COMPOSER_SEMANTIC_JSON_DEPTH",
                depth.to_string(),
            )
            .output()
            .expect("run semantic JSON depth child");
        assert!(output.status.success(), "semantic JSON depth child failed");
    }
}

#[test]
fn semantic_json_depth_child_entry() {
    let Some(depth) = std::env::var_os("SHOPIFY_THEME_COMPOSER_SEMANTIC_JSON_DEPTH") else {
        return;
    };
    let depth = depth
        .to_str()
        .expect("UTF-8 semantic JSON depth")
        .parse::<usize>()
        .expect("numeric semantic JSON depth");
    let nested = nested_json(depth);
    let plan = plan_semantic_path(request(
        "templates/index.json",
        snapshot(nested.clone()),
        snapshot(nested.clone()),
        snapshot(nested),
    ));
    let summary = plan.decision.semantic.as_ref().expect("depth summary");
    assert_eq!(summary.comparison, "semantic_equal");
    assert_eq!(summary.write_action, "no-op");
}

#[test]
fn semantic_json_depth_differential_child_entry() {
    if std::env::var_os("SHOPIFY_THEME_COMPOSER_SEMANTIC_JSON_DEPTH_DIFFERENTIAL").is_none() {
        return;
    }
    let projected = [10_000usize, 10_001, 10_002]
        .into_iter()
        .map(|depth| {
            let nested = nested_json(depth);
            let plan = plan_semantic_path(request(
                "templates/index.json",
                snapshot(nested.clone()),
                snapshot(nested.clone()),
                snapshot(nested),
            ));
            let summary = plan.decision.semantic.as_ref().expect("depth summary");
            serde_json::json!({
                "depth": depth,
                "comparison": summary.comparison,
                "write_action": summary.write_action,
            })
        })
        .collect::<Vec<_>>();
    println!(
        "RUST_BACKFILL_SEMANTIC_DEPTH={}",
        serde_json::to_string(&projected).expect("encode Rust semantic depth differential")
    );
}

fn nested_json(depth: usize) -> Vec<u8> {
    let mut nested = Vec::with_capacity(depth * 2 + 1);
    nested.extend(std::iter::repeat_n(b'[', depth));
    nested.push(b'0');
    nested.extend(std::iter::repeat_n(b']', depth));
    nested
}

#[test]
fn semantic_differential_child_entry() {
    if std::env::var_os("SHOPIFY_THEME_COMPOSER_BACKFILL_SEMANTIC_CHILD").is_none() {
        return;
    }
    let header = b"/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n";
    let mut locale_current = header.to_vec();
    locale_current.extend_from_slice(br#"{"general":{"title":"Base"},"local":{"kept":true}}"#);
    let huge_exponent = format!("1{}", "0".repeat(256));
    let huge_prior_exponent = "9".repeat(256);
    let huge_current = format!(r#"{{"value":1e{huge_exponent}}}"#);
    let huge_candidate = format!(r#"{{"value":10e{huge_prior_exponent}}}"#);
    let cases = vec![
        (
            "non_overlap",
            request(
                "templates/index.json",
                snapshot(br#"{"settings":{"heading":"Remote","local":"Base"}}"#),
                snapshot(br#"{"settings":{"heading":"Base","local":"Base"}}"#),
                snapshot(br#"{"settings":{"local":"Local","heading":"Base"}}"#),
            ),
        ),
        (
            "number_noop",
            request(
                "config/settings_data.json",
                snapshot(br#"{"precise":9007199254740993123456789e1,"whole":1e0}"#),
                snapshot(br#"{"whole":1,"precise":90071992547409931234567890}"#),
                snapshot(b"{\n  \"whole\": 1,\n  \"precise\": 90071992547409931234567890.000\n}\n"),
            ),
        ),
        (
            "conflict",
            request(
                "templates/index.json",
                snapshot(br#"{"general":{"title":"Remote"}}"#),
                snapshot(br#"{"general":{"title":"Base"}}"#),
                snapshot(br#"{"general":{"title":"Local"}}"#),
            ),
        ),
        (
            "missing_base",
            request(
                "templates/index.json",
                snapshot(b"{\n  \"owner\": \"deploy\"\n}\n"),
                absent(),
                absent(),
            ),
        ),
        ("locale_header", {
            let current = snapshot(locale_current);
            let mut value = request(
                "locales/custom.json",
                snapshot(br#"{"general":{"title":"Remote"}}"#),
                snapshot(br#"{"general":{"title":"Base"}}"#),
                current.clone(),
            );
            value.materialized_current = Some(current);
            value
        }),
        (
            "duplicate_decoded_key",
            request(
                "templates/index.json",
                snapshot(br#"{"a":1,"\u0061":2}"#),
                snapshot(br#"{"a":1}"#),
                snapshot(br#"{"a":1}"#),
            ),
        ),
        (
            "huge_exponent_noop",
            request(
                "templates/index.json",
                snapshot(huge_candidate.into_bytes()),
                snapshot(huge_current.as_bytes()),
                snapshot(huge_current.as_bytes()),
            ),
        ),
        (
            "lone_surrogate",
            request(
                "templates/index.json",
                snapshot(br#"{"value":"\ud800"}"#),
                snapshot(br#"{"value":"Base"}"#),
                snapshot(br#"{"value":"Base"}"#),
            ),
        ),
        (
            "invalid_utf8_string",
            request(
                "templates/index.json",
                snapshot(b"{\"value\":\"\xff\"}".to_vec()),
                snapshot(br#"{"value":"Base"}"#),
                snapshot(br#"{"value":"Base"}"#),
            ),
        ),
        (
            "line_separator",
            request(
                "templates/index.json",
                snapshot("{\"value\":\"\u{2028}\"}".as_bytes()),
                snapshot(br#"{"value":"Base"}"#),
                snapshot(br#"{"value":"Base"}"#),
            ),
        ),
    ];
    let projected = cases
        .into_iter()
        .map(|(name, request)| {
            let plan = plan_semantic_path(request);
            let summary = plan.decision.semantic.as_ref().expect("semantic summary");
            serde_json::json!({
                "name": name,
                "comparison": summary.comparison,
                "write_action": summary.write_action,
                "json_pointers": summary.json_pointers,
                "semantic_equal": summary.semantic_equal,
                "changed": summary.changed,
                "summary": summary.summary,
                "error_class": if summary.error.is_empty() { "" } else { summary.comparison.as_str() },
                "materialized": String::from_utf8(plan.materialized_content)
                    .expect("neutral semantic bytes are UTF-8"),
            })
        })
        .collect::<Vec<_>>();
    println!(
        "RUST_BACKFILL_SEMANTIC={}",
        serde_json::to_string(&projected).expect("encode Rust semantic differential")
    );
}

#[cfg(unix)]
#[test]
fn semantic_prepare_uses_exact_candidate_then_base_git_order() {
    let temporary = tempfile::tempdir().expect("create fake semantic Git fixture");
    let root = temporary.path().join("project");
    fs::create_dir_all(root.join("stores/alpha-store/templates"))
        .expect("create semantic owner root");
    fs::write(
        root.join("stores/alpha-store/templates/index.json"),
        br#"{"value":"Base","local":"Local"}"#,
    )
    .expect("write semantic owner");
    let bin = temporary.path().join("bin");
    fs::create_dir(&bin).expect("create fake semantic Git bin");
    let fake = bin.join("git");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_backfill_semantic_git.py"),
        &fake,
    )
    .expect("copy fake semantic Git");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755))
        .expect("make fake semantic Git executable");
    let log = temporary.path().join("events.jsonl");
    fs::write(&log, []).expect("create fake semantic Git log");
    let mut path_entries = vec![bin];
    path_entries.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("semantic test PATH"),
    ));
    let child_path = std::env::join_paths(path_entries).expect("join semantic fake PATH");
    let output = Command::new(std::env::current_exe().expect("semantic test executable"))
        .arg("--exact")
        .arg("semantic_fake_git_child_entry")
        .arg("--nocapture")
        .env("PATH", child_path)
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_ROOT", &root)
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_LOG", &log)
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_CANDIDATE", "candidate")
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_BASE", "base")
        .output()
        .expect("run semantic fake Git child");
    assert!(output.status.success(), "semantic fake Git child failed");
    let events = fs::read_to_string(&log)
        .expect("read semantic fake Git log")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("decode semantic event"))
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 4);
    let expected = [
        vec![
            "-C",
            root.to_str().expect("UTF-8 semantic root"),
            "ls-tree",
            "-z",
            "candidate",
            "--",
            "templates/index.json",
        ],
        vec![
            "-C",
            root.to_str().expect("UTF-8 semantic root"),
            "cat-file",
            "blob",
            "candidate-blob",
        ],
        vec![
            "-C",
            root.to_str().expect("UTF-8 semantic root"),
            "ls-tree",
            "-z",
            "base",
            "--",
            "templates/index.json",
        ],
        vec![
            "-C",
            root.to_str().expect("UTF-8 semantic root"),
            "cat-file",
            "blob",
            "base-blob",
        ],
    ];
    for (event, expected_argv) in events.iter().zip(expected) {
        assert_eq!(
            event["argv"],
            serde_json::to_value(expected_argv).expect("encode expected semantic argv")
        );
        assert_eq!(event["status"], 0);
        assert_eq!(event["stdin_bytes"], serde_json::Value::Null);
    }
    let combined = String::from_utf8([output.stdout, output.stderr].concat())
        .expect("semantic child output UTF-8");
    assert!(!combined.contains("RAW_"));
}

#[cfg(unix)]
#[test]
fn semantic_prepare_keeps_base_fallback_failure_path_local() {
    let temporary = tempfile::tempdir().expect("create fallback failure fixture");
    let root = temporary.path().join("project");
    fs::create_dir_all(root.join("stores/alpha-store/templates"))
        .expect("create fallback owner root");
    let owner = root.join("stores/alpha-store/templates/index.json");
    fs::write(&owner, br#"{"value":"Base","local":"Local"}"#).expect("write fallback owner");
    let owner_before = fs::read(&owner).expect("freeze fallback owner");
    let bin = temporary.path().join("bin");
    fs::create_dir(&bin).expect("create fallback fake Git bin");
    let fake = bin.join("git");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_backfill_semantic_git.py"),
        &fake,
    )
    .expect("copy fallback fake Git");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755))
        .expect("make fallback fake Git executable");
    let log = temporary.path().join("events.jsonl");
    fs::write(&log, []).expect("create fallback fake Git log");
    let mut path_entries = vec![bin];
    path_entries.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("fallback test PATH"),
    ));
    let child_path = std::env::join_paths(path_entries).expect("join fallback fake PATH");
    let output = Command::new(std::env::current_exe().expect("semantic test executable"))
        .arg("--exact")
        .arg("semantic_fake_git_child_entry")
        .arg("--nocapture")
        .env("PATH", child_path)
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_ROOT", &root)
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_LOG", &log)
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_CANDIDATE", "candidate")
        .env("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_BASE", "base")
        .env(
            "SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_FAIL_BASE_FALLBACK",
            "1",
        )
        .output()
        .expect("run fallback failure child");

    assert!(
        output.status.success(),
        "fallback failure escaped path scope"
    );
    let events = fs::read_to_string(&log)
        .expect("read fallback fake Git log")
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("decode fallback event"))
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 4);
    assert_eq!(events[2]["status"], 0);
    assert_eq!(
        events[3]["argv"],
        serde_json::json!([
            "-C",
            root.to_str().expect("UTF-8 fallback root"),
            "ls-tree",
            "-z",
            "base",
            "--",
            "stores/alpha-store/templates/index.json"
        ])
    );
    assert_eq!(events[3]["status"], 17);
    assert_eq!(
        fs::read(owner).expect("read fallback owner after"),
        owner_before
    );
}

#[cfg(unix)]
#[test]
fn semantic_fake_git_child_entry() {
    let Some(root) = std::env::var_os("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_ROOT") else {
        return;
    };
    let path = CursorPath::from("templates/index.json");
    let mut base_by_path = BTreeMap::new();
    base_by_path.insert(path.clone(), "base".into());
    let window = CursorWindow {
        operational_paths: vec![path],
        artifact_excluded_paths: Vec::new(),
        deferred_paths: Vec::new(),
        base_by_path,
        deferred_reason_by_path: BTreeMap::new(),
        provenance: Vec::new(),
    };
    let root = PathBuf::from(root);
    let plan = prepare_semantic_plan(SemanticPrepareOptions {
        root: &root,
        store_overlay_path: "stores/alpha-store",
        default_base_commit: "base",
        candidate_commit: "candidate",
        window: &window,
        materialized_files: &[],
    })
    .expect("fake semantic prepare");
    assert_eq!(plan.accepted_paths.len(), 1);
    if std::env::var_os("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_FAIL_BASE_FALLBACK").is_some() {
        assert!(plan.prepared_writes.is_empty());
        let summary = plan.accepted_paths[0]
            .semantic
            .as_ref()
            .expect("fallback failure summary");
        assert_eq!(summary.comparison, "invalid");
        assert_eq!(summary.write_action, "blocked");
        assert_eq!(summary.summary, "base JSON read failed");
    } else {
        assert_eq!(plan.prepared_writes.len(), 1);
    }
}

struct GitFixture {
    _temporary: tempfile::TempDir,
    root: PathBuf,
}

impl GitFixture {
    fn new() -> Self {
        let temporary = tempfile::tempdir().expect("create Git semantic fixture");
        let root = temporary.path().join("repository");
        fs::create_dir(&root).expect("create Git semantic repository");
        let fixture = Self {
            _temporary: temporary,
            root,
        };
        fixture.git(&["init", "-q", "-b", "source"]);
        fixture.git(&["config", "user.name", "Neutral Operator"]);
        fixture.git(&["config", "user.email", "operator@example.invalid"]);
        fixture.git(&["config", "commit.gpgsign", "false"]);
        fixture
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let target = self.root.join(relative);
        fs::create_dir_all(target.parent().expect("semantic fixture parent"))
            .expect("create semantic fixture parent");
        fs::write(target, bytes).expect("write semantic fixture file");
    }

    fn git(&self, arguments: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(arguments)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("run semantic fixture Git");
        assert!(
            output.status.success(),
            "semantic fixture Git failed for {arguments:?}"
        );
        String::from_utf8(output.stdout).expect("semantic fixture Git output is UTF-8")
    }
}
