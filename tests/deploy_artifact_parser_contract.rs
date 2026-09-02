use std::ffi::OsString;
use std::path::PathBuf;

use shopify_theme_composer::deploy::artifact::parse_deploy_plan_arguments;

fn parse(
    arguments: &[&str],
) -> Result<shopify_theme_composer::deploy::artifact::DeployPlanArguments, String> {
    parse_deploy_plan_arguments(arguments.iter().map(OsString::from).collect())
        .map_err(|error| error.to_string())
}

#[test]
fn deploy_plan_parser_removes_all_double_dash_and_preserves_go_stop_semantics() {
    let removed = parse(&[
        "--",
        "--store",
        "alpha-store",
        "--",
        "--out",
        "dist/alpha-store",
        "--",
        "--json",
    ])
    .expect("all exact separators are removed");
    assert_eq!(removed.store, "alpha-store");
    assert_eq!(removed.out, PathBuf::from("dist/alpha-store"));
    assert!(removed.json);

    for stop in ["positional", "-"] {
        let stopped = parse(&[
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
            stop,
            "--json",
            "--store",
            "ignored-store",
        ])
        .expect("first nonflag stops parsing");
        assert_eq!(stopped.store, "alpha-store");
        assert!(!stopped.json);
    }
}

#[test]
fn repeated_scalars_bool_lexemes_and_option_looking_values_match_go_flagset() {
    let repeated = parse(&[
        "-store",
        "first-store",
        "--store=alpha-store",
        "-out",
        "first",
        "--out=dist/alpha-store",
        "--run-id",
        "first",
        "-run-id=last",
        "--json=false",
        "-json",
    ])
    .expect("one/two dash and last-wins forms");
    assert_eq!(repeated.store, "alpha-store");
    assert_eq!(repeated.out, PathBuf::from("dist/alpha-store"));
    assert_eq!(repeated.run_id, "last");
    assert!(repeated.json);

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
        let parsed = parse(&[
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
            &format!("--json={lexeme}"),
        ])
        .expect("Go boolean lexeme");
        assert_eq!(parsed.json, expected, "{lexeme}");
    }
    assert!(
        parse(&[
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
            "--json=yes",
        ])
        .unwrap_err()
        .contains("invalid value")
    );

    let option_value = parse(&["--store", "--json", "--out", "dist/alpha-store"])
        .expect("scalar consumes an option-looking next token");
    assert_eq!(option_value.store, "--json");
    assert!(!option_value.json);
}

#[test]
fn required_values_are_exact_empty_only_and_retired_surface_is_unknown() {
    assert_eq!(
        parse(&["--out", "dist/alpha-store"]).unwrap_err(),
        "--store is required"
    );
    assert_eq!(
        parse(&["--store", "alpha-store"]).unwrap_err(),
        "--out is required"
    );

    let whitespace = parse(&["--store", " ", "--out", "\t", "--run-id", " \t "])
        .expect("whitespace is not an exact-empty parser failure");
    assert_eq!(whitespace.store, " ");
    assert_eq!(whitespace.out, PathBuf::from("\t"));
    assert_eq!(whitespace.run_id, " \t ");

    for retired in [
        vec!["--evidence-out"],
        vec!["--evidence-out="],
        vec!["--evidence-out=ignored"],
        vec!["-evidence-out", "ignored"],
    ] {
        let mut arguments = vec!["--store", "alpha-store", "--out", "dist/alpha-store"];
        arguments.extend(retired);
        assert!(
            parse(&arguments)
                .unwrap_err()
                .contains("flag provided but not defined: -evidence-out")
        );
    }
}
