use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");

fn run(arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .output()
        .expect("CLI binary should run")
}

struct CliProjectFixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    fake_bin: PathBuf,
    shopify_log: PathBuf,
}

impl CliProjectFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create CLI project fixture");
        let project = temp.path().join("project");
        fs::create_dir(&project).expect("create CLI project root");
        let root = project.canonicalize().expect("canonical CLI project root");
        write_cli_fixture(
            &root,
            "src/config/settings_schema.json",
            br#"[{"name":"theme_info","theme_name":"Synthetic Theme","theme_author":"Synthetic Author","theme_version":"1.0.0"}]"#,
        );
        write_cli_fixture(&root, "src/layout/theme.liquid", b"managed-theme\n");
        write_cli_fixture(
            &root,
            "stores/alpha-store/templates/product.json",
            br#"{"store":"alpha"}"#,
        );
        write_cli_fixture(
            &root,
            "overlays/manifest.json",
            br#"{"version":2,"id":"synthetic-runtime","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}"#,
        );
        write_cli_fixture(
            &root,
            "overlays/patches.json",
            br#"{"version":2,"patches":[]}"#,
        );
        write_cli_fixture(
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
        assert!(initialized.success());

        let fake_bin = temp.path().join("bin");
        fs::create_dir(&fake_bin).unwrap();
        let shopify_log = temp.path().join("shopify-calls.log");
        write_cli_fixture(
            &fake_bin,
            "shopify",
            b"#!/bin/sh\nif [ \"$FAKE_SHOPIFY_SCENARIO\" = \"dev-success\" ] && [ \"$2\" = \"dev\" ]; then\n  printf 'CALL\\tdev\\n' >> \"$FAKE_SHOPIFY_LOG\"\n  printf 'fake-dev-stdout\\n'\n  printf 'fake-dev-stderr\\n' >&2\n  exit 0\nfi\nprintf 'unexpected shopify call' >> \"$FAKE_SHOPIFY_LOG\"\nexit 97\n",
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(fake_bin.join("shopify"), fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        Self {
            _temp: temp,
            root,
            fake_bin,
            shopify_log,
        }
    }

    fn run(&self, extra: &[&str]) -> Output {
        self.run_with_scenario(extra, None)
    }

    fn run_with_scenario(&self, extra: &[&str], scenario: Option<&str>) -> Output {
        let mut command = Command::new(BINARY);
        command.args(["dev", "--root"]);
        command.arg(&self.root);
        command.args(["--store", "alpha-store"]);
        command.args(extra);
        command.env(
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.fake_bin.display()),
        );
        command.env("FAKE_SHOPIFY_LOG", &self.shopify_log);
        if let Some(scenario) = scenario {
            command.env("FAKE_SHOPIFY_SCENARIO", scenario);
        }
        command.output().expect("CLI binary should run")
    }

    fn assert_zero_shopify(&self) {
        assert!(
            !self.shopify_log.exists(),
            "dry-run invoked the fake Shopify executable"
        );
    }

    fn runtime(&self) -> PathBuf {
        self.root.join(".runtime/shopify/alpha-store")
    }
}

fn write_cli_fixture(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture parent");
    fs::write(path, bytes).expect("write fixture file");
}

fn expected_dev_fixture(name: &str, root: &Path) -> String {
    fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/dev_contract")
            .join(name),
    )
    .expect("read tracked dev fixture")
    .replace("<ROOT>", root.to_str().expect("UTF-8 fixture root"))
}

#[test]
fn dev_help_exposes_only_the_frozen_nonlegacy_surface() {
    let top_level = run(&["--help"]);
    assert!(top_level.status.success());
    assert!(String::from_utf8_lossy(&top_level.stdout).contains("dev"));
    assert!(top_level.stderr.is_empty());

    let output = run(&["dev", "--help"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(stderr.contains("flag: help requested"));
    for flag in [
        "--root",
        "--store",
        "--out",
        "--environment",
        "--theme",
        "--port",
        "--live-reload",
        "--worktree-dev",
        "--watch",
        "--watch-interval",
        "--watch-debounce",
        "--dry-run",
        "--json",
        "--overlay-review-intent",
    ] {
        assert!(stderr.contains(flag), "missing help flag {flag}: {stderr}");
    }
    for legacy in ["--slot", "--alias", "--lease", "--migration"] {
        assert!(!stderr.contains(legacy), "legacy flag leaked: {legacy}");
    }

    let legacy = run(&["dev", "--slot", "1"]);
    assert_eq!(legacy.status.code(), Some(1));
    assert!(legacy.stdout.is_empty());
    assert!(String::from_utf8_lossy(&legacy.stderr).contains("unexpected argument '--slot'"));
}

#[test]
fn dev_parse_failures_precede_missing_store() {
    for arguments in [
        vec!["dev", "--port", "not-an-integer"],
        vec!["dev", "--watch-interval", "not-a-duration"],
        vec!["dev", "--root"],
        vec!["dev", "--unknown"],
    ] {
        let output = run(&arguments);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert!(
            !stderr.contains("--store is required"),
            "{arguments:?}: {stderr}"
        );
    }
}

#[test]
fn dev_semantic_errors_follow_the_frozen_precedence() {
    let cases = [
        (vec!["dev"], "--store is required"),
        (
            vec![
                "dev",
                "--store",
                "alpha-store",
                "--json",
                "--overlay-review-intent",
                "review",
                "--live-reload",
                "invalid",
            ],
            "--json requires --dry-run for dev command",
        ),
        (
            vec![
                "dev",
                "--store",
                "alpha-store",
                "--overlay-review-intent",
                "review",
                "--live-reload",
                "invalid",
            ],
            "--overlay-review-intent requires --dry-run for dev command",
        ),
        (
            vec![
                "dev",
                "--store",
                "alpha-store",
                "--dry-run",
                "--live-reload",
                "invalid",
            ],
            "--live-reload must be hot-reload, full-page, or off",
        ),
    ];

    for (arguments, expected) in cases {
        let output = run(&arguments);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert!(stderr.contains(expected), "{arguments:?}: {stderr}");
    }
}

#[test]
fn leading_positional_stops_before_later_store() {
    let output = run(&["dev", "positional", "--store", "alpha-store", "--unknown"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--store is required"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn dev_preprocessing_leaves_existing_commands_unchanged() {
    for command in ["check", "build"] {
        let output = run(&[command, "--help"]);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(output.status.code(), Some(1), "{command}");
        assert!(output.stdout.is_empty(), "{command}");
        assert!(
            stderr.contains("flag: help requested"),
            "{command}: {stderr}"
        );
        assert!(stderr.contains(command), "{command}: {stderr}");
    }
}

#[test]
fn public_missing_dry_run_human_is_exact_fixture_and_zero_shopify() {
    let fixture = CliProjectFixture::new();

    let output = fixture.run(&["--dry-run"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/dev_contract/dry_run_missing.txt"),
    )
    .unwrap()
    .replace("<ROOT>", fixture.root.to_str().unwrap());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    assert!(fixture.root.join("shopify.theme.toml").is_file());
    assert!(!fixture.root.join(".runtime/shopify/alpha-store").exists());
    fixture.assert_zero_shopify();
}

#[test]
fn public_missing_dry_run_json_is_only_the_buffered_prepare_plan() {
    let fixture = CliProjectFixture::new();

    let output = fixture.run(&["--dry-run", "--json"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = expected_dev_fixture("plan_missing_runtime.json", &fixture.root);
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(expected.ends_with('\n'));
    assert!(fixture.root.join("shopify.theme.toml").is_file());
    assert!(!fixture.runtime().exists());
    fixture.assert_zero_shopify();
}

#[test]
fn public_existing_dry_run_json_preserves_unmanaged_and_never_pulls() {
    let fixture = CliProjectFixture::new();
    write_cli_fixture(&fixture.runtime(), "assets/unmanaged.js", b"unmanaged\n");

    let output = fixture.run(&["--dry-run", "--json"]);

    assert_eq!(output.status.code(), Some(0));
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = expected_dev_fixture("plan_existing_runtime.json", &fixture.root);
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(expected.ends_with('\n'));
    assert_eq!(
        fs::read(fixture.runtime().join("assets/unmanaged.js")).unwrap(),
        b"unmanaged\n"
    );
    assert_eq!(
        fs::read(fixture.runtime().join("layout/theme.liquid")).unwrap(),
        b"managed-theme\n"
    );
    assert!(fixture.root.join("shopify.theme.toml").is_file());
    fixture.assert_zero_shopify();
}

#[test]
fn public_dry_json_failures_emit_zero_partial_plan_and_zero_shopify() {
    for failure in ["registry", "composition", "toml-symlink"] {
        let fixture = CliProjectFixture::new();
        match failure {
            "registry" => fs::write(fixture.root.join("stores-config.yaml"), "invalid: [")
                .expect("write invalid registry"),
            "composition" => fs::write(
                fixture
                    .root
                    .join("stores/alpha-store/templates/product.json"),
                "{invalid",
            )
            .expect("write invalid store JSON"),
            "toml-symlink" => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::symlink;
                    let target = fixture.root.join("synthetic-theme-environments.toml");
                    fs::write(&target, "target = true\n").unwrap();
                    symlink(target, fixture.root.join("shopify.theme.toml")).unwrap();
                }
                #[cfg(not(unix))]
                {
                    continue;
                }
            }
            _ => unreachable!("literal failure case"),
        }

        let output = fixture.run(&["--dry-run", "--json"]);

        assert_eq!(output.status.code(), Some(1), "{failure}");
        assert!(
            output.stdout.is_empty(),
            "{failure}: partial Plan was written"
        );
        assert!(
            !output.stderr.is_empty(),
            "{failure}: missing categorized error"
        );
        fixture.assert_zero_shopify();
    }
}

#[test]
fn public_missing_live_preserves_positive_pull_exit_after_flushed_declaration() {
    let fixture = CliProjectFixture::new();

    let output = fixture.run(&[]);

    assert_eq!(output.status.code(), Some(97));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "runtime hydration: store=alpha-store runtime={} required=true remote_read=true theme_selection=shopify-cli publish=false\n",
            fixture.runtime().display()
        )
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("dev-runtime-hydration-failed"), "{stderr}");
    assert!(
        stderr.contains(fixture.runtime().to_str().unwrap()),
        "{stderr}"
    );
    assert!(stderr.contains("retained"), "{stderr}");
    assert!(stderr.contains("manually clean"), "{stderr}");
    assert!(stderr.contains("retry"), "{stderr}");
    assert!(fixture.root.join("shopify.theme.toml").is_file());
    assert!(fixture.runtime().is_dir());
    assert!(fs::read_dir(fixture.runtime()).unwrap().next().is_none());
    assert_eq!(
        fs::read_to_string(&fixture.shopify_log).unwrap(),
        "unexpected shopify call"
    );
}

#[test]
fn public_existing_watch_flushes_exact_plan_and_target_before_starting_and_reaping_child() {
    let fixture = CliProjectFixture::new();
    write_cli_fixture(&fixture.runtime(), "assets/unmanaged.js", b"unmanaged\n");

    let output = fixture.run_with_scenario(&[], Some("dev-success"));

    assert_eq!(output.status.code(), Some(0));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "dev plan for alpha-store: runtime={} environment=dev-alpha-store overlays=true remote_write=true\n\
dev target: store=alpha-store role=development environment=dev-alpha-store context= worktree= theme= port=9292 remote_write=true publish=false nodelete=true theme_editor_sync=true runtime_json_sync=true\n\
fake-dev-stdout\n",
            fixture.runtime().display()
        ),
        "stderr={stderr}"
    );
    assert_eq!(stderr, "fake-dev-stderr\n");
    assert_eq!(
        fs::read(fixture.runtime().join("assets/unmanaged.js")).unwrap(),
        b"unmanaged\n"
    );
    assert_eq!(
        fs::read(fixture.runtime().join("layout/theme.liquid")).unwrap(),
        b"managed-theme\n"
    );
    assert_eq!(
        fs::read_to_string(&fixture.shopify_log).unwrap(),
        "CALL\tdev\n"
    );
}
