use std::ffi::OsString;
use std::path::Path;

use shopify_theme_composer::deploy::options::{
    SourceClass, parse_deploy_arguments, validate_pre_registry,
};

fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

#[test]
fn parser_removes_every_double_dash_and_accepts_one_or_two_dash_flags() {
    let parsed = parse_deploy_arguments(args(&[
        "--",
        "-store",
        "alpha-store",
        "--",
        "--source-class=dev",
        "--",
        "--json",
    ]))
    .expect("parse normalized Go FlagSet vector");

    assert_eq!(parsed.store, "alpha-store");
    assert_eq!(parsed.source_class, "dev");
    assert!(parsed.json);
}

#[test]
fn scalar_consumes_option_looking_value_repetition_is_last_wins_and_positional_stops() {
    let parsed = parse_deploy_arguments(args(&[
        "--store",
        "first-store",
        "--store=alpha-store",
        "--ops-purpose",
        "--json",
        "--source-class",
        "dev",
        "positional",
        "--yes",
        "--target-theme-id=ignored",
    ]))
    .expect("parse Go scalar and positional behavior");

    assert_eq!(parsed.store, "alpha-store");
    assert_eq!(parsed.ops_purpose, "--json");
    assert!(!parsed.json, "option-looking scalar value was consumed");
    assert!(!parsed.yes, "flags after first positional are ignored");
    assert!(parsed.target_theme_id.is_empty());

    let stopped = parse_deploy_arguments(args(&[
        "--store=alpha-store",
        "--source-class=dev",
        "-",
        "--json",
    ]))
    .expect("lone dash stops parsing");
    assert!(!stopped.json);
}

#[test]
fn all_go_bool_lexemes_and_bare_last_wins_are_preserved() {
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
        let parsed = parse_deploy_arguments(args(&[
            "--store=alpha-store",
            "--source-class=dev",
            &format!("--dry-run={lexeme}"),
        ]))
        .expect("parse Go bool lexeme");
        assert_eq!(parsed.dry_run, expected, "{lexeme}");
    }

    let parsed = parse_deploy_arguments(args(&[
        "--dry-run=false",
        "--dry-run",
        "--yes=true",
        "--yes=0",
    ]))
    .expect("parse repeated booleans");
    assert!(parsed.dry_run);
    assert!(!parsed.yes);
    assert!(parse_deploy_arguments(args(&["--json= yes"])).is_err());
}

#[test]
fn theme_check_duplicate_scan_is_full_vector_but_explicit_empty_gate_is_visit_only() {
    let after_stop = parse_deploy_arguments(args(&[
        "--store=alpha-store",
        "--source-class=dev",
        "positional",
        "--theme-check-mode=",
    ]))
    .expect("single mode after stop is ignored");
    let normalized = validate_pre_registry(after_stop).expect("default mode remains valid");
    assert_eq!(normalized.theme_check_mode, "none");

    let bare_after_stop = parse_deploy_arguments(args(&[
        "--store=alpha-store",
        "--source-class=dev",
        "-",
        "--theme-check-mode",
    ]))
    .expect("bare mode after stop is ignored without a value");
    assert_eq!(
        validate_pre_registry(bare_after_stop)
            .expect("default mode")
            .theme_check_mode,
        "none"
    );

    assert!(
        parse_deploy_arguments(args(&[
            "positional",
            "--theme-check-mode=pre",
            "--theme-check-mode=post",
        ]))
        .is_err()
    );
    let explicit_empty = parse_deploy_arguments(args(&[
        "--store=alpha-store",
        "--source-class=dev",
        "--theme-check-mode=",
    ]))
    .expect("FlagSet accepts explicit empty scalar");
    assert!(validate_pre_registry(explicit_empty).is_err());
    assert!(parse_deploy_arguments(args(&["--theme-check-mode"])).is_err());
}

#[test]
fn only_frozen_flags_exist_and_retired_compatibility_surface_is_unknown() {
    for retired in [
        "--environment",
        "--base-ref",
        "--deploy-ref",
        "--preserve",
        "--delivery",
        "--bootstrap-lineage",
        "--evidence-out",
    ] {
        assert!(
            parse_deploy_arguments(args(&[retired])).is_err(),
            "{retired}"
        );
    }
}

#[test]
fn pre_registry_normalization_is_field_specific_and_effective_dry_is_exact() {
    let parsed = parse_deploy_arguments(args(&[
        "--root= ./raw-root ",
        "--store= alpha-store ",
        "--source-class=\u{205f}config\u{3000}",
        "--feature-slug=\u{205f}feature.slug\u{3000}",
        "--deploy-branch=\u{205f}deploy/other/store/slug\u{3000}",
        "--dist= ./raw-dist ",
        "--connected-root= ./raw-connected ",
        "--theme-check-mode=\u{205f}future\u{3000}",
        "--theme-check-config=\u{205f}/tmp/check.yml\u{3000}",
        "--target-theme-id=\u{205f}123\u{3000}",
        "--target-theme-name=\u{205f}Preview\u{3000}",
        "--target-connected-branch=\u{205f}deploy/branch\u{3000}",
        "--confirm-live=\u{205f}123\u{3000}",
        "--run-id=\u{205f}run.alpha\u{3000}",
        "--yes=false",
    ]))
    .expect("parse field-specific values");
    let normalized = validate_pre_registry(parsed).expect("normalize pre-registry fields");

    assert_eq!(normalized.root, Path::new(" ./raw-root "));
    assert_eq!(normalized.store, " alpha-store ");
    assert_eq!(normalized.source_class, SourceClass::Config);
    assert_eq!(normalized.feature_slug, "feature.slug");
    assert_eq!(normalized.deploy_branch, "deploy/other/store/slug");
    assert_eq!(normalized.dist, Path::new(" ./raw-dist "));
    assert_eq!(normalized.connected_root, Path::new(" ./raw-connected "));
    assert_eq!(normalized.theme_check_mode, "future");
    assert_eq!(normalized.theme_check_config, Path::new("/tmp/check.yml"));
    assert_eq!(normalized.target_theme_id, "123");
    assert_eq!(normalized.target_theme_name, "Preview");
    assert_eq!(normalized.target_connected_branch, "deploy/branch");
    assert_eq!(normalized.confirm_live, "123");
    assert_eq!(normalized.run_id, "run.alpha");
    assert!(normalized.effective_dry_run);

    assert!(
        validate_pre_registry(
            parse_deploy_arguments(args(&["--store=alpha-store", "--source-class=future"]))
                .unwrap()
        )
        .is_err()
    );
    assert!(
        validate_pre_registry(
            parse_deploy_arguments(args(&["--store=", "--source-class=dev"])).unwrap()
        )
        .is_err()
    );
}
