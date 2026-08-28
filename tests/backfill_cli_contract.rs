use std::ffi::OsString;
use std::path::PathBuf;

use shopify_theme_composer::backfill::{parse_backfill_arguments, validate_backfill_arguments};

fn arguments(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

#[test]
fn parser_exposes_only_the_current_backfill_surface_and_defaults() {
    let parsed = parse_backfill_arguments(arguments(&[
        "--store",
        "alpha-store",
        "--deploy-ref",
        "deploy/main/alpha-store/default",
        "--cursor",
        "cursor/base",
    ]))
    .expect("parse current backfill surface");

    assert_eq!(parsed.root, PathBuf::from("."));
    assert_eq!(parsed.store, "alpha-store");
    assert_eq!(parsed.deploy_ref, "deploy/main/alpha-store/default");
    assert_eq!(parsed.cursor, "cursor/base");
    assert_eq!(parsed.run_id, "");
    assert!(!parsed.apply);
    assert!(!parsed.json);
    validate_backfill_arguments(&parsed).expect("validate required backfill arguments");

    for removed in ["evidence-out", "base-ref"] {
        let error =
            parse_backfill_arguments(arguments(&[&format!("--{removed}"), "retired-value"]))
                .expect_err("removed flag must stay unknown");
        assert_eq!(
            error.to_string(),
            format!("flag provided but not defined: -{removed}")
        );
    }
}

#[test]
fn parser_removes_every_double_dash_and_stops_at_positional_or_lone_dash() {
    let parsed = parse_backfill_arguments(arguments(&[
        "--store",
        "alpha-store",
        "--",
        "--deploy-ref",
        "deploy",
        "--",
        "--cursor",
        "base",
    ]))
    .expect("double dash is removed before Go-compatible parsing");
    validate_backfill_arguments(&parsed).expect("all required flags survive removed separators");

    for stop in ["operand", "-"] {
        let parsed = parse_backfill_arguments(arguments(&[
            stop,
            "--store",
            "alpha-store",
            "--deploy-ref",
            "deploy",
            "--cursor",
            "base",
        ]))
        .expect("positional stop is not itself an error");
        assert_eq!(parsed.store, "");
        assert_eq!(
            validate_backfill_arguments(&parsed)
                .expect_err("stopped parser leaves store missing")
                .to_string(),
            "--store is required"
        );
    }
}

#[test]
fn scalar_values_consume_option_looking_tokens_and_repetition_is_last_wins() {
    let parsed = parse_backfill_arguments(arguments(&[
        "--root",
        "first",
        "--root=second",
        "--store",
        "--cursor",
        "--store",
        "alpha-store",
        "--deploy-ref",
        "first-deploy",
        "--deploy-ref=second-deploy",
        "--cursor",
        "base",
        "--run-id",
        "first-run",
        "--run-id=second-run",
    ]))
    .expect("parse repeated and option-looking scalar values");

    assert_eq!(parsed.root, PathBuf::from("second"));
    assert_eq!(parsed.store, "alpha-store");
    assert_eq!(parsed.deploy_ref, "second-deploy");
    assert_eq!(parsed.cursor, "base");
    assert_eq!(parsed.run_id, "second-run");
}

#[test]
fn bool_lexemes_bare_value_and_last_wins_match_go_flagset() {
    for (lexeme, expected) in [
        ("1", true),
        ("t", true),
        ("T", true),
        ("TRUE", true),
        ("true", true),
        ("True", true),
        ("0", false),
        ("f", false),
        ("F", false),
        ("FALSE", false),
        ("false", false),
        ("False", false),
    ] {
        let parsed = parse_backfill_arguments(arguments(&[
            &format!("--apply={lexeme}"),
            &format!("--json={lexeme}"),
        ]))
        .expect("parse Go bool lexeme");
        assert_eq!(parsed.apply, expected, "apply lexeme {lexeme}");
        assert_eq!(parsed.json, expected, "json lexeme {lexeme}");
    }

    let last = parse_backfill_arguments(arguments(&[
        "--apply",
        "--apply=false",
        "--json=false",
        "--json",
    ]))
    .expect("parse bare and repeated bools");
    assert!(!last.apply);
    assert!(last.json);

    let stopped =
        parse_backfill_arguments(arguments(&["--json", "true", "--store", "alpha-store"]))
            .expect("bare bool does not consume the following positional token");
    assert!(stopped.json);
    assert_eq!(stopped.store, "");

    let invalid = parse_backfill_arguments(arguments(&["--json=yes"]))
        .expect_err("non-Go bool lexeme must fail");
    assert_eq!(invalid.to_string(), "invalid value \"yes\" for flag -json");
}

#[test]
fn required_flags_use_raw_empty_values_and_fixed_precedence() {
    for (values, expected) in [
        (vec![], "--store is required"),
        (vec!["--store", "alpha-store"], "--deploy-ref is required"),
        (
            vec!["--store", "alpha-store", "--deploy-ref", "deploy"],
            "--cursor is required",
        ),
    ] {
        let parsed = parse_backfill_arguments(arguments(&values)).expect("parse required matrix");
        assert_eq!(
            validate_backfill_arguments(&parsed)
                .expect_err("matrix row must fail")
                .to_string(),
            expected
        );
    }

    let whitespace = parse_backfill_arguments(arguments(&[
        "--store",
        " ",
        "--deploy-ref",
        "\t",
        "--cursor",
        "\n",
    ]))
    .expect("parse whitespace values");
    validate_backfill_arguments(&whitespace)
        .expect("required flags compare exact empty without trimming");

    let last_empty = parse_backfill_arguments(arguments(&[
        "--store",
        "alpha-store",
        "--store=",
        "--deploy-ref",
        "deploy",
        "--cursor",
        "base",
    ]))
    .expect("parse exact empty last value");
    assert_eq!(
        validate_backfill_arguments(&last_empty)
            .expect_err("last empty store wins")
            .to_string(),
        "--store is required"
    );
}
