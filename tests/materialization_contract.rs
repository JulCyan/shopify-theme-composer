#![cfg(all(
    unix,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]

use shopify_theme_composer::composition::materialize::{MaterializationStage, materialize};
use shopify_theme_composer::composition::plan::{CompositionPlan, inspect_composition};
use shopify_theme_composer::composition::tree::{FrozenTree, TreeKind, freeze_tree};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

static CURRENT_DIRECTORY: Mutex<()> = Mutex::new(());

#[test]
fn frozen_tree_keeps_its_original_public_literal_shape() {
    let tree = FrozenTree {
        files: Vec::new(),
        root_sha256: None,
    };

    assert!(tree.files.is_empty());
    assert_eq!(tree.root_sha256, None);
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    plan: CompositionPlan,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create neutral project");
        let root = temp.path().canonicalize().expect("canonical project root");

        write(
            &root,
            "src/config/settings_schema.json",
            br#"[{"name":"theme_info","theme_name":"Neutral Theme","theme_author":"Example Author","theme_version":"1.0.0"}]"#,
        );
        write(&root, "src/layout/theme.liquid", b"source-theme\n");
        write(&root, "src/assets/tool.js", b"source-tool\n");
        fs::set_permissions(
            root.join("src/assets/tool.js"),
            fs::Permissions::from_mode(0o755),
        )
        .expect("make source executable");
        write(
            &root,
            "stores/alpha-store/templates/product.json",
            br#"{"sections":{"main":{"type":"product"}},"order":["main"]}"#,
        );
        fs::create_dir_all(root.join("stores/beta-store")).expect("create sibling store layer");
        write(
            &root,
            "overlays/manifest.json",
            br#"{"version":2,"id":"neutral-overlay","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
        );
        write(
            &root,
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        write(
            &root,
            "overlays/snippets/additive.liquid",
            b"overlay-additive\n",
        );
        fs::write(
            root.join("stores-config.yaml"),
            r#"meta:
  version: 1
defaults:
  sourcePath: src
  runtimePath: .runtime/theme
  distPath: dist
stores:
  - id: alpha-store
    label: Alpha Store
    shopifyStore: example.myshopify.com
    enabled: true
    golden: true
    overlayPath: stores/alpha-store
    rolloutStatus: baseline-imported
  - id: beta-store
    label: Beta Store
    shopifyStore: beta.example.myshopify.com
    enabled: true
    golden: false
    overlayPath: stores/beta-store
    rolloutStatus: planned
"#,
        )
        .expect("write registry");

        let initialized = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&root)
            .status()
            .expect("launch local git init");
        assert!(initialized.success(), "local git init must succeed");

        let plan = inspect_composition(&root, "alpha-store").expect("construct immutable plan");
        Self {
            _temp: temp,
            root,
            plan,
        }
    }

    fn transaction_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for container in [self.root.join("dist"), self.root.join(".runtime/theme")] {
            let Ok(entries) = fs::read_dir(container) else {
                continue;
            };
            for entry in entries {
                let entry = entry.expect("read transaction entry");
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(".alpha-store.") {
                    names.push(name);
                }
            }
        }
        names.sort();
        names
    }
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("fixture path has parent"))
        .expect("create fixture directory");
    fs::write(path, bytes).expect("write fixture file");
}

fn frozen_bytes(plan: &CompositionPlan) -> BTreeMap<String, Vec<u8>> {
    plan.files()
        .iter()
        .map(|file| (file.path.clone(), file.bytes.clone()))
        .collect()
}

fn assert_artifact_matches_plan(output: &Path, plan: &CompositionPlan) {
    let scanned = freeze_tree(output, TreeKind::Source).expect("rescan published artifact");
    assert_eq!(scanned.files, plan.files());
    assert_eq!(scanned.root_sha256.as_deref(), Some(plan.root_sha256()));
    let mut directories = BTreeSet::new();
    for file in plan.files() {
        let mut parent = Path::new(&file.path).parent();
        while let Some(path) = parent {
            if path.as_os_str().is_empty() {
                break;
            }
            directories.insert(path.to_path_buf());
            parent = path.parent();
        }
        let mode = fs::metadata(output.join(&file.path))
            .expect("inspect published file")
            .permissions()
            .mode()
            & 0o777;
        let expected = match file.mode {
            0o100644 => 0o644,
            0o100755 => 0o755,
            mode => panic!("unexpected plan mode {mode:o}"),
        };
        assert_eq!(mode, expected, "mode for {}", file.path);
    }
    for directory in directories {
        assert_eq!(
            fs::metadata(output.join(&directory))
                .expect("inspect published directory")
                .permissions()
                .mode()
                & 0o777,
            0o755,
            "mode for {}",
            directory.display()
        );
    }
}

#[test]
fn first_publish_accepts_dist_and_nested_runtime_store_targets() {
    let fixture = Fixture::new();

    for relative in ["dist/alpha-store", ".runtime/theme/alpha-store"] {
        let requested = fixture.root.join(relative);
        let outcome = materialize(&fixture.plan, &requested).expect("publish first artifact");

        assert_eq!(outcome.requested_output(), requested);
        assert_eq!(outcome.resolved_output(), requested);
        assert_eq!(outcome.store(), "alpha-store");
        assert_eq!(outcome.hash_algorithm(), "theme-tree-sha256-v2");
        assert_eq!(outcome.root_sha256(), fixture.plan.root_sha256());
        assert!(outcome.deliverable());
        assert!(outcome.committed());
        assert_artifact_matches_plan(&requested, &fixture.plan);
        assert!(!requested.join("manifest.json").exists());
        assert!(!requested.join("patches.json").exists());
        assert!(!requested.join("overlays").exists());
    }

    assert!(fixture.transaction_names().is_empty());
}

#[test]
fn relative_output_is_resolved_from_cwd_but_preserved_for_display() {
    let _serial = CURRENT_DIRECTORY.lock().expect("serialize cwd test");
    let fixture = Fixture::new();
    let original = std::env::current_dir().expect("read cwd");
    std::env::set_current_dir(&fixture.root).expect("enter fixture root");
    let requested = PathBuf::from("dist/alpha-store");
    let result = materialize(&fixture.plan, &requested);
    std::env::set_current_dir(&original).expect("restore cwd");

    let outcome = result.expect("publish relative output");
    assert_eq!(outcome.requested_output(), requested);
    assert_eq!(
        outcome.resolved_output(),
        fixture.root.join("dist/alpha-store")
    );
    assert_artifact_matches_plan(outcome.resolved_output(), &fixture.plan);
}

#[test]
fn unsafe_targets_are_rejected_before_transaction_side_effects() {
    let fixture = Fixture::new();
    let source_before = fs::read(fixture.root.join("src/layout/theme.liquid"))
        .expect("read source before rejection");
    let external = tempfile::tempdir().expect("create external root");
    let nul_target = fixture
        .root
        .join(PathBuf::from(std::ffi::OsString::from_vec(
            b"dist/alpha\0-store".to_vec(),
        )));
    let cases = vec![
        external.path().join("alpha-store"),
        fixture.root.clone(),
        fixture.root.join("src"),
        fixture.root.join("dist"),
        fixture.root.join("dist/beta-store"),
        fixture.root.join("dist/alpha-store/../../escape"),
        nul_target,
    ];

    for target in cases {
        let error = materialize(&fixture.plan, &target).expect_err("unsafe target must fail");
        assert_eq!(error.stage(), Some(MaterializationStage::Validate));
        assert!(!error.committed());
        assert!(error.committed_outcome().is_none());
        assert!(
            error.to_string().contains(&target.display().to_string()),
            "unsafe path context missing: {error}"
        );
        assert!(fixture.transaction_names().is_empty());
    }

    assert_eq!(
        fs::read(fixture.root.join("src/layout/theme.liquid"))
            .expect("read source after rejection"),
        source_before
    );
    assert!(!external.path().join("alpha-store").exists());
}

#[test]
fn symlink_and_non_directory_outputs_fail_without_following_targets() {
    let fixture = Fixture::new();
    let outside = tempfile::tempdir().expect("create outside target");
    write(outside.path(), "sentinel", b"outside-safe\n");

    fs::create_dir_all(fixture.root.join("dist")).expect("create dist");
    symlink(outside.path(), fixture.root.join("dist/link")).expect("create ancestor symlink");
    let ancestor_error = materialize(&fixture.plan, fixture.root.join("dist/link/alpha-store"))
        .expect_err("ancestor symlink must fail");
    assert_eq!(ancestor_error.stage(), Some(MaterializationStage::Validate));
    assert!(!outside.path().join("alpha-store").exists());

    symlink(outside.path(), fixture.root.join("dist/alpha-store")).expect("create output symlink");
    let root_error = materialize(&fixture.plan, fixture.root.join("dist/alpha-store"))
        .expect_err("output symlink must fail");
    assert_eq!(root_error.stage(), Some(MaterializationStage::Validate));
    fs::remove_file(fixture.root.join("dist/alpha-store")).expect("remove fixture symlink");

    fs::write(fixture.root.join("dist/alpha-store"), b"not-a-directory")
        .expect("create non-directory output");
    let file_error = materialize(&fixture.plan, fixture.root.join("dist/alpha-store"))
        .expect_err("non-directory output must fail");
    assert_eq!(file_error.stage(), Some(MaterializationStage::Validate));

    assert_eq!(
        fs::read(outside.path().join("sentinel")).expect("read outside sentinel"),
        b"outside-safe\n"
    );
    assert!(fixture.transaction_names().is_empty());
}

#[test]
fn replacement_uses_only_frozen_bytes_and_removes_every_stale_entry() {
    let fixture = Fixture::new();
    let output = fixture.root.join("dist/alpha-store");
    write(
        &fixture.root,
        "dist/alpha-store/assets/stale.js",
        b"stale\n",
    );
    write(
        &fixture.root,
        "dist/alpha-store/layout/theme.liquid",
        b"old-theme\n",
    );
    write(
        &fixture.root,
        "dist/alpha-store/docs/nested/notes.md",
        b"unknown\n",
    );
    write(
        &fixture.root,
        "dist/beta-store/assets/sibling.js",
        b"sibling\n",
    );
    let expected = frozen_bytes(&fixture.plan);

    fs::write(
        fixture.root.join("src/layout/theme.liquid"),
        b"mutated-after-plan\n",
    )
    .expect("mutate source after plan");
    fs::remove_file(fixture.root.join("overlays/snippets/additive.liquid"))
        .expect("remove overlay after plan");
    fs::write(
        fixture
            .root
            .join("stores/alpha-store/templates/product.json"),
        br#"{"mutated":true}"#,
    )
    .expect("mutate store after plan");

    let outcome = materialize(&fixture.plan, &output).expect("replace old artifact");
    assert!(outcome.committed());
    assert_artifact_matches_plan(&output, &fixture.plan);
    for (path, bytes) in expected {
        assert_eq!(
            fs::read(output.join(path)).expect("read artifact file"),
            bytes
        );
    }
    assert!(!output.join("assets/stale.js").exists());
    assert!(!output.join("docs").exists());
    assert_eq!(
        fs::read(fixture.root.join("dist/beta-store/assets/sibling.js"))
            .expect("read sibling store"),
        b"sibling\n"
    );
    assert!(fixture.transaction_names().is_empty());
}

#[test]
fn concurrent_lock_rejects_without_changing_last_good_artifact() {
    let fixture = Fixture::new();
    let output = fixture.root.join("dist/alpha-store");
    write(
        &fixture.root,
        "dist/alpha-store/layout/theme.liquid",
        b"last-good\n",
    );
    fs::write(
        fixture.root.join("dist/.alpha-store.materialize.lock"),
        b"other-process\n",
    )
    .expect("create competing lock");

    let error = materialize(&fixture.plan, &output).expect_err("lock must be exclusive");
    assert_eq!(error.stage(), Some(MaterializationStage::Lock));
    assert!(!error.committed());
    assert_eq!(
        fs::read(output.join("layout/theme.liquid")).expect("read last good artifact"),
        b"last-good\n"
    );
    assert_eq!(
        fs::read(fixture.root.join("dist/.alpha-store.materialize.lock"))
            .expect("read competing lock"),
        b"other-process\n"
    );
}

#[test]
fn replacement_does_not_follow_symlinks_inside_the_old_artifact() {
    let fixture = Fixture::new();
    let output = fixture.root.join("dist/alpha-store");
    let external = tempfile::tempdir().expect("create external target");
    write(external.path(), "sentinel", b"external-safe\n");
    fs::create_dir_all(output.join("assets")).expect("create old artifact");
    symlink(
        external.path().join("sentinel"),
        output.join("assets/old-link"),
    )
    .expect("create nested old symlink");

    materialize(&fixture.plan, &output).expect("replace symlink-containing artifact");

    assert_eq!(
        fs::read(external.path().join("sentinel")).expect("read external sentinel"),
        b"external-safe\n"
    );
    assert!(!output.join("assets/old-link").exists());
    assert_artifact_matches_plan(&output, &fixture.plan);
}

#[test]
fn benign_dot_alias_is_cleaned_for_safety_but_preserved_for_display() {
    let fixture = Fixture::new();
    let target = PathBuf::from(format!("{}/dist/alpha-store/.", fixture.root.display()));
    let outcome = materialize(&fixture.plan, &target).expect("clean benign output alias");

    assert_eq!(outcome.requested_output().as_os_str(), target.as_os_str());
    assert_eq!(
        outcome.resolved_output(),
        fixture.root.join("dist/alpha-store")
    );
    assert_artifact_matches_plan(outcome.resolved_output(), &fixture.plan);
    assert!(fixture.transaction_names().is_empty());
}

#[test]
fn existing_real_output_ancestor_does_not_require_a_rewritten_mode() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.root.join("dist")).expect("create private dist ancestor");
    fs::set_permissions(fixture.root.join("dist"), fs::Permissions::from_mode(0o700))
        .expect("set existing ancestor mode");

    materialize(&fixture.plan, fixture.root.join("dist/alpha-store"))
        .expect("accept an existing real non-symlink ancestor");

    assert_artifact_matches_plan(&fixture.root.join("dist/alpha-store"), &fixture.plan);
    assert_eq!(
        fs::metadata(fixture.root.join("dist"))
            .expect("inspect existing ancestor")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}
