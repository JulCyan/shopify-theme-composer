use std::process::{Command, Output};

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");

fn run(arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .output()
        .expect("CLI binary should run")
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
