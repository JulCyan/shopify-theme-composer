#![cfg(unix)]

use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use shopify_theme_composer::composition::plan::{
    CompositionPurpose, inspect_composition_for_purpose,
};
use shopify_theme_composer::composition::tree::{TreeKind, freeze_tree};
use shopify_theme_composer::dev::{
    DevOptions, ThemeEnvironment, WORKTREE_STATE_RELATIVE_PATH, parse_worktree_state,
    plan_runtime_hydration, prepare, render_dev_plan_json, render_worktree_state,
    upsert_theme_environment, write_worktree_state,
};

struct ProjectFixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl ProjectFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create dev project fixture");
        let root = temp.path().canonicalize().expect("canonical fixture root");
        write(
            &root,
            "src/config/settings_schema.json",
            br#"[{"name":"theme_info","theme_name":"Synthetic Theme","theme_author":"Synthetic Author","theme_version":"1.0.0"}]"#,
        );
        write(&root, "src/layout/theme.liquid", b"managed-theme\n");
        write(
            &root,
            "stores/alpha-store/templates/product.json",
            br#"{"store":"alpha"}"#,
        );
        write(
            &root,
            "overlays/manifest.json",
            br#"{"version":2,"id":"synthetic-runtime","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
        );
        write(
            &root,
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        write(
            &root,
            "stores-config.yaml",
            br#"meta:
  version: 1
defaults:
  sourcePath: src
  runtimePath: .runtime/shopify
  distPath: dist
stores:
  - id: alpha-store
    label: Alpha Store
    shopifyStore: example.myshopify.com
    enabled: true
    golden: true
    overlayPath: stores/alpha-store
    rolloutStatus: baseline-imported
"#,
        );
        let initialized = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&root)
            .status()
            .expect("launch local git init");
        assert!(initialized.success(), "local git init must succeed");
        Self { _temp: temp, root }
    }

    fn options(&self, dry_run: bool) -> DevOptions {
        let mut options = DevOptions::try_parse_from([
            "dev",
            "--root",
            self.root.to_str().expect("UTF-8 fixture root"),
            "--store",
            "alpha-store",
        ])
        .expect("parse dev fixture options");
        options.dry_run = dry_run;
        options
    }

    fn runtime(&self) -> PathBuf {
        self.root.join(".runtime/shopify/alpha-store")
    }

    fn toml(&self) -> PathBuf {
        self.root.join("shopify.theme.toml")
    }
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("fixture path parent")).expect("create fixture parent");
    fs::write(path, bytes).expect("write fixture file");
}

fn normal_environment(name: &str) -> ThemeEnvironment {
    ThemeEnvironment {
        name: name.to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        theme: String::new(),
        port: 9292,
        host: "127.0.0.1".to_owned(),
        live_reload: "hot-reload".to_owned(),
    }
}

fn plan_json(plan: &shopify_theme_composer::dev::DevPlan) -> Value {
    serde_json::from_str(&render_dev_plan_json(plan).expect("render dev plan"))
        .expect("parse rendered dev plan")
}

fn seed_worktree_state(root: &Path, port: Option<u16>) -> Vec<u8> {
    let ports = port
        .map(|port| format!(r#","ports":{{"alpha-store":{port}}}"#))
        .unwrap_or_default();
    let state = parse_worktree_state(
        format!(
            r#"{{"version":2,"id":"0123456789abcdef0123456789abcdef","development_context":"Development (012345-alpha-host)"{ports}}}"#
        )
        .as_bytes(),
    )
    .expect("parse deterministic worktree state");
    write_worktree_state(root, &state).expect("seed deterministic worktree state");
    render_worktree_state(&state).expect("render seeded worktree state")
}

fn dynamic_tcp4_port() -> u16 {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("bind dynamic TCP4 port");
    listener.local_addr().expect("dynamic address").port()
}

#[test]
fn new_theme_environment_is_exact_fixture_and_mode_0644() {
    let fixture = tempfile::tempdir().expect("create TOML fixture");
    let path = fixture.path().join("shopify.theme.toml");

    upsert_theme_environment(&path, &normal_environment("dev-alpha-store"))
        .expect("write new theme environment");

    let expected = fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/dev_contract/shopify_theme_new.toml"),
    )
    .expect("read tracked TOML fixture");
    assert_eq!(fs::read(&path).expect("read generated TOML"), expected);
    assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o7777, 0o644);
}

#[test]
fn theme_environment_orders_optional_theme_and_escapes_basic_strings() {
    let fixture = tempfile::tempdir().expect("create TOML fixture");
    let path = fixture.path().join("shopify.theme.toml");
    let environment = ThemeEnvironment {
        name: "  DEV / Alpha  ".to_owned(),
        shopify_store: "example.\"quoted\"\\store\nline".to_owned(),
        theme: "theme\t\"one\"".to_owned(),
        port: 9393,
        host: "127.0.0.1".to_owned(),
        live_reload: "full-page".to_owned(),
    };

    upsert_theme_environment(&path, &environment).expect("write escaped theme environment");

    let actual = fs::read_to_string(path).expect("read escaped TOML");
    assert!(actual.contains("[environments.dev-alpha]"));
    assert!(actual.contains("store = \"example.\\\"quoted\\\"\\\\store\\nline\"\n"));
    let store = actual.find("store = ").unwrap();
    let theme = actual.find("theme = \"theme\\t\\\"one\\\"\"").unwrap();
    let port = actual.find("port = 9393").unwrap();
    assert!(
        store < theme && theme < port,
        "optional theme key order changed"
    );
}

#[test]
fn environment_name_sanitizes_runs_and_falls_back_without_second_product_name() {
    let fixture = tempfile::tempdir().expect("create TOML fixture");
    let sanitized = fixture.path().join("sanitized.toml");
    upsert_theme_environment(&sanitized, &normal_environment(" --Alpha...Store-- "))
        .expect("write sanitized environment");
    let sanitized_body = fs::read_to_string(sanitized).unwrap();
    assert!(sanitized_body.contains("[environments.alpha-store]"));
    assert_eq!(sanitized_body.matches("shopify-theme-composer").count(), 1);

    let fallback = fixture.path().join("fallback.toml");
    upsert_theme_environment(&fallback, &normal_environment(" !!! "))
        .expect("write fallback environment");
    assert!(
        fs::read_to_string(fallback)
            .unwrap()
            .contains("[environments.dev]")
    );
}

#[test]
fn existing_target_stops_at_any_real_table_and_preserves_exact_mode() {
    for (name, suffix, mode) in [
        ("single", "[other]\nvalue = 1\n", 0o600),
        ("array", "[[products]]\nname = \"neutral\"\n", 0o4600),
        (
            "quoted-bracket",
            "[[\"products]set\"]]\nname = \"neutral\"\n",
            0o640,
        ),
        (
            "quoted-single-bracket",
            "[\"other]table\"]\nvalue = 2\n",
            0o660,
        ),
    ] {
        let fixture = tempfile::tempdir().expect("create TOML fixture");
        let path = fixture.path().join(format!("{name}.toml"));
        fs::write(
            &path,
            format!(
                "prefix = true\n\n[environments.dev-alpha-store]\nstore = \"old.example\"\nstale = true\n{suffix}"
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();

        upsert_theme_environment(&path, &normal_environment("dev-alpha-store"))
            .expect("replace exact environment block");

        let actual = fs::read_to_string(&path).unwrap();
        assert!(actual.starts_with("prefix = true\n\n[environments.dev-alpha-store]\n"));
        assert!(actual.ends_with(suffix));
        assert!(!actual.contains("stale = true"));
        assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o7777, mode);
    }
}

#[test]
fn multiline_values_and_aggregates_do_not_create_table_boundaries() {
    let cases = [
        (
            "multiline-basic-escaped",
            r####"payload = """
before
escaped delimiter-looking run: \"""
[not-a-table]
after
"""
"####,
            "[other]\nkeep = \"basic\"\n",
        ),
        (
            "multiline-literal",
            "payload = '''\nbefore\n[[not-a-table]]\nafter\n'''\n",
            "[[products]]\nname = \"literal\"\n",
        ),
        (
            "multiline-aggregate-comment",
            r####"payload = [
  # unmatched lexical markers are ignored: [ {
  ["before"],
  [1, 2]
]
"####,
            "[other]\nkeep = \"aggregate\"\n",
        ),
        (
            "multiline-inline-table",
            r####"payload = {
  nested = [
    # nested comment markers are ignored: [ {
    [1, 2]
  ]
}
"####,
            "[[products]]\nname = \"inline-table\"\n",
        ),
    ];

    for (label, old_value, suffix) in cases {
        let fixture = tempfile::tempdir().expect("create multiline TOML fixture");
        let path = fixture.path().join(format!("{label}.toml"));
        fs::write(
            &path,
            format!("[environments.dev-alpha-store]\nstore = \"old.example\"\n{old_value}{suffix}"),
        )
        .expect("write multiline TOML fixture");
        let expected = format!(
            "[environments.dev-alpha-store]\nstore = \"example.myshopify.com\"\nport = 9292\nhost = \"127.0.0.1\"\nlive-reload = \"hot-reload\"\nnodelete = true\n{suffix}"
        );

        upsert_theme_environment(&path, &normal_environment("dev-alpha-store"))
            .expect("replace complete target containing multiline value");

        assert_eq!(fs::read_to_string(&path).unwrap(), expected, "{label}");
        upsert_theme_environment(&path, &normal_environment("dev-alpha-store"))
            .expect("consume the rewritten TOML structure again");
        assert_eq!(fs::read_to_string(&path).unwrap(), expected, "{label}");
    }
}

#[test]
fn bracket_comments_do_not_end_target_block() {
    let fixture = tempfile::tempdir().expect("create TOML fixture");
    let path = fixture.path().join("shopify.theme.toml");
    fs::write(
        &path,
        "[environments.dev-alpha-store]\nstore = \"old.example\"\n# [other] is a comment\nstale = true\n[other]\nkeep = true\n",
    )
    .unwrap();

    upsert_theme_environment(&path, &normal_environment("dev-alpha-store"))
        .expect("replace environment around bracket comment");

    let actual = fs::read_to_string(path).unwrap();
    assert!(!actual.contains("stale = true"));
    assert!(actual.ends_with("[other]\nkeep = true\n"));
}

#[test]
fn missing_target_appends_one_blank_line_and_one_final_lf() {
    let fixture = tempfile::tempdir().expect("create TOML fixture");
    let path = fixture.path().join("shopify.theme.toml");
    fs::write(&path, "[other]\nkeep = true\n\n\n").unwrap();

    upsert_theme_environment(&path, &normal_environment("dev-alpha-store"))
        .expect("append missing environment");

    let actual = fs::read_to_string(path).unwrap();
    assert!(actual.starts_with("[other]\nkeep = true\n\n[environments.dev-alpha-store]\n"));
    assert!(actual.ends_with('\n'));
    assert!(!actual.ends_with("\n\n"));
}

#[test]
fn unsafe_final_toml_objects_are_rejected_untouched() {
    let fixture = tempfile::tempdir().expect("create TOML fixture");

    let target = fixture.path().join("target.toml");
    fs::write(&target, "outside = true\n").unwrap();
    let link = fixture.path().join("link.toml");
    symlink(&target, &link).unwrap();
    let error = upsert_theme_environment(&link, &normal_environment("dev-alpha-store"))
        .expect_err("final symlink must fail");
    assert_eq!(error.category(), "dev-toml-path-unsafe");
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "outside = true\n");

    let directory = fixture.path().join("directory.toml");
    fs::create_dir(&directory).unwrap();
    let error = upsert_theme_environment(&directory, &normal_environment("dev-alpha-store"))
        .expect_err("final directory must fail");
    assert_eq!(error.category(), "dev-toml-path-unsafe");
    assert!(directory.is_dir());

    let socket = fixture.path().join("socket.toml");
    let listener = UnixListener::bind(&socket).expect("create nonregular socket fixture");
    let error = upsert_theme_environment(&socket, &normal_environment("dev-alpha-store"))
        .expect_err("final nonregular object must fail");
    assert_eq!(error.category(), "dev-toml-path-unsafe");
    assert!(
        fs::symlink_metadata(&socket)
            .unwrap()
            .file_type()
            .is_socket()
    );
    drop(listener);
}

#[test]
fn hydration_uses_initial_lstat_existence_and_exact_absolute_argv() {
    let fixture = ProjectFixture::new();
    let mut options = fixture.options(false);

    let missing = plan_runtime_hydration(&options).expect("plan missing runtime hydration");
    assert!(missing.is_required());
    assert!(missing.remote_read());
    assert_eq!(
        missing.command(),
        [
            "theme",
            "pull",
            "--store",
            "example.myshopify.com",
            "--path",
            fixture.runtime().to_str().unwrap(),
            "--no-color",
        ]
    );

    fs::create_dir_all(fixture.runtime()).unwrap();
    let existing = plan_runtime_hydration(&options).expect("plan existing runtime hydration");
    assert!(!existing.is_required());
    assert!(!existing.remote_read());
    assert!(existing.command().is_empty());

    fs::remove_dir_all(fixture.runtime()).unwrap();
    fs::create_dir_all(fixture.runtime().parent().unwrap()).unwrap();
    fs::write(fixture.runtime(), "not a directory").unwrap();
    let error = plan_runtime_hydration(&options).expect_err("runtime file must fail");
    assert_eq!(error.category(), "dev-runtime-root-invalid");

    fs::remove_file(fixture.runtime()).unwrap();
    let outside = fixture.root.join("outside-runtime");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, fixture.runtime()).unwrap();
    let error = plan_runtime_hydration(&options).expect_err("runtime symlink must fail");
    assert_eq!(error.category(), "dev-runtime-root-invalid");

    options.dry_run = true;
    fs::remove_file(fixture.runtime()).unwrap();
    let dry = plan_runtime_hydration(&options).expect("plan dry hydration");
    assert!(dry.is_required());
    assert!(!dry.remote_read());
}

#[test]
fn runtime_output_is_strictly_contained_and_rejects_symlink_ancestry() {
    let fixture = ProjectFixture::new();
    let mut outside = fixture.options(true);
    outside.out = fixture.root.join("outside/alpha-store");
    let error = plan_runtime_hydration(&outside).expect_err("outside runtime must fail");
    assert_eq!(error.category(), "dev-runtime-output-invalid");

    let runtime_base = fixture.root.join(".runtime/shopify");
    fs::create_dir_all(runtime_base.parent().unwrap()).unwrap();
    let external = fixture.root.join("external-runtime");
    fs::create_dir(&external).unwrap();
    symlink(&external, &runtime_base).unwrap();
    let error = plan_runtime_hydration(&fixture.options(true))
        .expect_err("runtime symlink ancestor must fail");
    assert_eq!(error.category(), "dev-runtime-output-invalid");
}

#[test]
fn missing_dry_prepare_writes_toml_without_runtime_and_uses_immutable_authority() {
    let fixture = ProjectFixture::new();
    let immutable =
        inspect_composition_for_purpose(&fixture.root, "alpha-store", CompositionPurpose::Dev)
            .expect("inspect direct composition authority");

    let plan = prepare(fixture.options(true)).expect("prepare missing dry runtime");
    let json = plan_json(&plan);

    assert!(
        !fixture.runtime().exists(),
        "missing dry-run materialized runtime"
    );
    assert!(
        fixture.toml().is_file(),
        "missing dry-run omitted local TOML"
    );
    assert_eq!(json["runtime_hydration_required"], true);
    assert_eq!(json["runtime_hydration_remote_read"], false);
    assert_eq!(json["remote_write"], false);
    assert_eq!(
        json["overlay_evaluation"],
        serde_json::to_value(immutable.expected_evaluation()).unwrap()
    );
    assert_eq!(json["materialized_root_sha256"], immutable.root_sha256());
    assert_eq!(plan.runtime_owners(), immutable.owners());
}

#[test]
fn unique_missing_dry_prepare_uses_state_port_and_exact_plan_toml_contract() {
    let fixture = ProjectFixture::new();
    let port = dynamic_tcp4_port();
    seed_worktree_state(&fixture.root, None);
    let mut options = fixture.options(true);
    options.worktree_dev = true;
    options.port = i64::from(port);

    let plan = prepare(options).expect("prepare unique missing dry runtime");
    let actual = render_dev_plan_json(&plan).expect("render unique plan");
    let expected = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/dev_contract/plan_unique_worktree.json"),
    )
    .expect("read unique plan fixture")
    .replace("49321", &port.to_string())
    .replace("<ROOT>", fixture.root.to_str().expect("UTF-8 fixture root"));

    assert_eq!(actual, expected);
    assert!(!fixture.runtime().exists());
    let state = parse_worktree_state(
        &fs::read(fixture.root.join(WORKTREE_STATE_RELATIVE_PATH))
            .expect("read updated worktree state"),
    )
    .expect("parse updated worktree state");
    assert_eq!(state.ports().get("alpha-store"), Some(&port));
    assert_eq!(
        fs::read_to_string(fixture.toml()).expect("read unique TOML"),
        format!(
            "# Local Shopify CLI environments generated by shopify-theme-composer.\n\
# This file is intentionally ignored by git.\n\
\n\
[environments.dev-alpha-store-wt-0123456789ab]\n\
store = \"example.myshopify.com\"\n\
port = {port}\n\
host = \"127.0.0.1\"\n\
live-reload = \"hot-reload\"\n\
nodelete = true\n"
        )
    );
}

#[test]
fn unique_port_failures_retain_state_and_skip_toml() {
    let invalid = ProjectFixture::new();
    let mut invalid_options = invalid.options(true);
    invalid_options.worktree_dev = true;
    invalid_options.port = 65_536;

    let invalid_error = prepare(invalid_options).expect_err("invalid unique port must fail");

    assert_eq!(invalid_error.category(), "dev-port-invalid");
    assert!(
        invalid.root.join(WORKTREE_STATE_RELATIVE_PATH).is_file(),
        "new no-ports state must be retained before range failure"
    );
    let invalid_state =
        parse_worktree_state(&fs::read(invalid.root.join(WORKTREE_STATE_RELATIVE_PATH)).unwrap())
            .expect("parse retained new state");
    assert!(invalid_state.ports().is_empty());
    assert!(!invalid.toml().exists());
    assert!(!invalid.runtime().exists());

    let unavailable = ProjectFixture::new();
    let occupied = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .expect("occupy dynamic TCP4 port");
    let occupied_port = occupied.local_addr().expect("occupied address").port();
    let before = seed_worktree_state(&unavailable.root, None);
    let mut unavailable_options = unavailable.options(true);
    unavailable_options.worktree_dev = true;
    unavailable_options.port = i64::from(occupied_port);

    let unavailable_error =
        prepare(unavailable_options).expect_err("occupied unique port must fail");

    assert_eq!(
        unavailable_error.category(),
        "dev-worktree-port-unavailable"
    );
    assert_eq!(
        fs::read(unavailable.root.join(WORKTREE_STATE_RELATIVE_PATH)).unwrap(),
        before
    );
    assert!(!unavailable.toml().exists());
    assert!(!unavailable.runtime().exists());
    drop(occupied);
}

#[test]
fn unique_auto_exhaustion_retains_real_new_state_at_single_high_port_window() {
    let fixture = ProjectFixture::new();
    let registry_path = fixture.root.join("stores-config.yaml");
    let registry = fs::read_to_string(&registry_path)
        .expect("read registry")
        .replacen(
            "  distPath: dist\n",
            "  distPath: dist\n  worktreeDev:\n    slotCount: 1\n    basePort: 65535\n",
            1,
        );
    fs::write(&registry_path, registry).expect("write high-port registry");
    let occupied = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 65_535)).ok();
    let mut options = fixture.options(true);
    options.worktree_dev = true;

    let error = prepare(options).expect_err("single unavailable auto window must exhaust");

    assert_eq!(error.category(), "dev-worktree-port-exhausted");
    let state_path = fixture.root.join(WORKTREE_STATE_RELATIVE_PATH);
    let retained = parse_worktree_state(&fs::read(&state_path).expect("read retained new state"))
        .expect("parse retained new state");
    assert!(retained.ports().is_empty());
    assert!(!fixture.toml().exists());
    assert!(!fixture.runtime().exists());
    drop(occupied);
}

#[test]
fn unique_auto_prepare_uses_selected_store_base_over_registry_default() {
    let fixture = ProjectFixture::new();
    let selected_base = dynamic_tcp4_port();
    let default_base = if selected_base >= 30_000 {
        10_000
    } else {
        50_000
    };
    let registry_path = fixture.root.join("stores-config.yaml");
    let registry = fs::read_to_string(&registry_path)
        .expect("read registry")
        .replacen(
            "  distPath: dist\n",
            &format!(
                "  distPath: dist\n  worktreeDev:\n    slotCount: 1\n    basePort: {default_base}\n"
            ),
            1,
        )
        .replacen(
            "    rolloutStatus: baseline-imported\n",
            &format!(
                "    rolloutStatus: baseline-imported\n    worktreeDev:\n      slotCount: 1\n      basePort: {selected_base}\n"
            ),
            1,
        );
    fs::write(&registry_path, registry).expect("write layered base registry");
    seed_worktree_state(&fixture.root, Some(selected_base));
    let mut options = fixture.options(true);
    options.worktree_dev = true;

    let plan = prepare(options).expect("prepare with selected-store base");
    let json = plan_json(&plan);

    assert_eq!(json["port"], selected_base);
    assert_eq!(
        parse_worktree_state(&fs::read(fixture.root.join(WORKTREE_STATE_RELATIVE_PATH)).unwrap())
            .unwrap()
            .ports()
            .get("alpha-store"),
        Some(&selected_base)
    );
}

#[test]
fn existing_dry_prepare_preserves_unmanaged_and_reports_full_merged_hash() {
    let fixture = ProjectFixture::new();
    write(&fixture.runtime(), "assets/unmanaged.js", b"unmanaged\n");

    let plan = prepare(fixture.options(true)).expect("prepare existing dry runtime");
    let json = plan_json(&plan);
    let merged = freeze_tree(&fixture.runtime(), TreeKind::Store).expect("freeze merged runtime");

    assert_eq!(
        fs::read(fixture.runtime().join("assets/unmanaged.js")).unwrap(),
        b"unmanaged\n"
    );
    assert_eq!(
        fs::read(fixture.runtime().join("layout/theme.liquid")).unwrap(),
        b"managed-theme\n"
    );
    assert_eq!(
        json["materialized_root_sha256"],
        merged.root_sha256.unwrap()
    );
    assert_eq!(
        json["overlay_evaluation"]["materializedRootSha256"],
        json["materialized_root_sha256"]
    );
    assert!(
        plan.runtime_owners()
            .iter()
            .all(|owner| owner.runtime_path != "assets/unmanaged.js")
    );
}

#[test]
fn live_existing_prepare_publishes_locally_and_only_declares_remote_write() {
    let fixture = ProjectFixture::new();
    write(&fixture.runtime(), "assets/unmanaged.js", b"unmanaged\n");

    let plan = prepare(fixture.options(false)).expect("prepare existing live runtime");
    let json = plan_json(&plan);

    assert_eq!(json["remote_write"], true);
    assert_eq!(json["runtime_hydration_required"], false);
    assert_eq!(
        fs::read(fixture.runtime().join("layout/theme.liquid")).unwrap(),
        b"managed-theme\n"
    );
    assert_eq!(
        fs::read(fixture.runtime().join("assets/unmanaged.js")).unwrap(),
        b"unmanaged\n"
    );
}

#[test]
fn explicit_theme_and_prepare_phase_order_are_exact() {
    let explicit = ProjectFixture::new();
    let mut options = explicit.options(true);
    options.theme = "synthetic-theme".to_owned();
    options.environment = "  Explicit / Env  ".to_owned();
    options.port = 9393;
    let plan = prepare(options).expect("prepare explicit theme");
    let json = plan_json(&plan);
    assert_eq!(json["environment"], "explicit-env");
    assert_eq!(json["theme_role"], "explicit");
    assert_eq!(json["theme"], "synthetic-theme");
    assert_eq!(
        json["command"].as_array().unwrap()[4..8],
        [
            "--theme",
            "synthetic-theme",
            "--path",
            explicit.runtime().to_str().unwrap()
        ]
    );
    let toml = fs::read_to_string(explicit.toml()).unwrap();
    assert!(toml.contains("[environments.explicit-env]\n"));
    assert!(toml.contains("theme = \"synthetic-theme\"\nport = 9393\n"));

    let early = ProjectFixture::new();
    let mut early_options = early.options(true);
    early_options.worktree_dev = true;
    early_options.theme = "synthetic-theme".to_owned();
    let error = prepare(early_options).expect_err("theme conflict must be early");
    assert_eq!(error.category(), "dev-worktree-theme-conflict");
    assert!(!early.runtime().exists());
    assert!(!early.toml().exists());

    let late = ProjectFixture::new();
    fs::create_dir_all(late.runtime()).unwrap();
    let mut late_options = late.options(true);
    late_options.worktree_dev = true;
    late_options.environment = "explicit".to_owned();
    let error = prepare(late_options).expect_err("environment conflict must be late");
    assert_eq!(error.category(), "dev-worktree-environment-conflict");
    assert_eq!(
        fs::read(late.runtime().join("layout/theme.liquid")).unwrap(),
        b"managed-theme\n"
    );
    assert!(!late.toml().exists());
    assert!(
        !late.root.join(WORKTREE_STATE_RELATIVE_PATH).exists(),
        "environment conflict must precede worktree state"
    );
}

#[test]
fn composition_review_intent_remains_the_only_report_authority() {
    let fixture = ProjectFixture::new();
    let mut options = fixture.options(true);
    options.overlay_review_intent = " \t ".to_owned();

    let error = prepare(options).expect_err("composition must reject whitespace intent");

    assert_eq!(error.category(), "overlay-review-intent-invalid");
    assert!(!fixture.runtime().exists());
    assert!(!fixture.toml().exists());

    let no_target = ProjectFixture::new();
    let mut options = no_target.options(true);
    options.overlay_review_intent = "review-approved".to_owned();
    let error = prepare(options).expect_err("Task 1 must reject intent without a target");
    assert_eq!(error.category(), "overlay-review-intent-no-target");
    assert!(!no_target.runtime().exists());
    assert!(!no_target.toml().exists());
}

#[test]
fn missing_dry_prepare_rejects_final_toml_symlink_without_runtime_mutation() {
    let fixture = ProjectFixture::new();
    let external = fixture.root.join("external-theme.toml");
    fs::write(&external, "outside = true\n").unwrap();
    symlink(&external, fixture.toml()).unwrap();

    let error = prepare(fixture.options(true)).expect_err("final TOML symlink must fail");

    assert_eq!(error.category(), "dev-toml-path-unsafe");
    assert_eq!(fs::read_to_string(&external).unwrap(), "outside = true\n");
    assert!(
        fs::symlink_metadata(fixture.toml())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!fixture.runtime().exists());
}

#[test]
fn missing_dry_wrong_suffix_remains_inspect_only_until_later_orchestration() {
    let fixture = ProjectFixture::new();
    let mut options = fixture.options(true);
    options.out = fixture.root.join(".runtime/shopify/not-the-store");

    let plan = prepare(options).expect("missing dry wrong suffix remains a local plan");
    let json = plan_json(&plan);

    assert_eq!(json["runtime_hydration_required"], true);
    assert_eq!(
        json["runtime_root"],
        fixture
            .root
            .join(".runtime/shopify/not-the-store")
            .to_str()
            .unwrap()
    );
    assert!(!fixture.root.join(".runtime/shopify/not-the-store").exists());
    assert!(fixture.toml().is_file());
}

#[test]
fn prepare_failure_returns_no_partial_plan_value() {
    let fixture = ProjectFixture::new();
    let mut options = fixture.options(true);
    options.port = 65_536;

    let result = prepare(options);

    assert!(result.is_err(), "invalid port returned a partial Plan");
    assert!(!fixture.toml().exists(), "invalid port wrote TOML");
}
