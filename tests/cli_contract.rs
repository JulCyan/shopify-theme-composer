use std::process::{Command, Output};

const BINARY: &str = env!("CARGO_BIN_EXE_shopify-theme-composer");

fn run(arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .output()
        .expect("CLI binary should run")
}

#[test]
fn top_level_help_lists_composition_commands_and_succeeds() {
    let output = run(&["--help"]);

    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("check"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("build"));
    assert!(output.stderr.is_empty());
}

#[test]
fn missing_command_reports_category_to_stderr_and_exits_one() {
    let output = run(&[]);

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing command"));
}

#[test]
fn unknown_command_reports_category_to_stderr_and_exits_one() {
    let output = run(&["unknown"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown command"));
}

#[test]
fn check_help_reports_flag_category_to_stderr_and_exits_one() {
    let output = run(&["check", "--help"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(stderr.contains("flag: help requested"));
    assert!(stderr.contains("Usage:"));
    assert!(stderr.contains("check"));
}

#[test]
fn build_help_reports_flag_category_to_stderr_and_exits_one() {
    let output = run(&["build", "--help"]);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(stderr.contains("flag: help requested"));
    assert!(stderr.contains("Usage:"));
    assert!(stderr.contains("build"));
}

#[test]
fn unimplemented_composition_commands_do_not_succeed() {
    for command in ["check", "build"] {
        let output = run(&[command]);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            output.status.code(),
            Some(1),
            "{command} must fail explicitly"
        );
        assert!(
            stderr.contains(&format!("{command} is not implemented")),
            "{command} must report its stable unimplemented category"
        );
    }
}
