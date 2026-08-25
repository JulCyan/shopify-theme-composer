#![cfg(unix)]

use std::fmt::Debug;
use std::os::unix::process::ExitStatusExt as _;
use std::process::{ExitStatus, Output};

use shopify_theme_composer::external::shopify::{
    DevelopmentThemeError, resolve_allocated_development_theme, resolve_existing_development_theme,
};

const CONTEXT: &str = "Development (a1b2c3-alpha)";

fn output(status: i32, stdout: &str) -> Output {
    Output {
        status: ExitStatus::from_raw(status << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

fn assert_category<T: Debug>(
    result: Result<T, DevelopmentThemeError>,
    expected: &str,
) -> DevelopmentThemeError {
    let error = result.expect_err("contract fixture must fail");
    assert_eq!(error.category(), expected);
    assert!(!error.context().is_empty());
    error
}

#[test]
fn lookup_accepts_unknown_fields_and_a_complete_trailing_value() {
    let result = resolve_existing_development_theme(
        &output(
            0,
            r#"[{"id":"0042","name":"Development (a1b2c3-alpha)","role":"development","future":{"enabled":true}}] {"ignored":"second"}"#,
        ),
        CONTEXT,
    )
    .expect("permissive first list value");

    assert_eq!(result.as_deref(), Some("0042"));
}

#[test]
fn bootstrap_accepts_unknown_fields_and_a_complete_trailing_value() {
    let result = resolve_allocated_development_theme(
        &output(
            0,
            r#"{"theme":{"id":"0043","role":"development","errors":{"asset":"ignored"}},"future":true} ["ignored","second"]"#,
        ),
        CONTEXT,
    )
    .expect("permissive first allocation value");

    assert_eq!(result, "0043");
}

#[test]
fn numeric_ids_preserve_arbitrary_precision_decimal_lexemes() {
    const HUGE: &str = "184467440737095516160000000000000000001";
    let list = format!(r#"[{{"id":{HUGE},"name":"{CONTEXT}","role":"development"}}]"#);
    let push = format!(r#"{{"theme":{{"id":{HUGE},"role":"development"}}}}"#);

    assert_eq!(
        resolve_existing_development_theme(&output(0, &list), CONTEXT)
            .expect("huge numeric list ID")
            .as_deref(),
        Some(HUGE)
    );
    assert_eq!(
        resolve_allocated_development_theme(&output(0, &push), CONTEXT)
            .expect("huge numeric allocation ID"),
        HUGE
    );
}

#[test]
fn string_ids_trim_outer_space_and_preserve_leading_zeroes() {
    let list = output(
        0,
        r#"[{"id":" \t\n00000042\r ","name":"Development (a1b2c3-alpha)","role":"development"}]"#,
    );
    let push = output(
        0,
        r#"{"theme":{"id":" \t\n00000043\r ","role":"development"}}"#,
    );

    assert_eq!(
        resolve_existing_development_theme(&list, CONTEXT)
            .expect("trimmed list string ID")
            .as_deref(),
        Some("00000042")
    );
    assert_eq!(
        resolve_allocated_development_theme(&push, CONTEXT).expect("trimmed allocation string ID"),
        "00000043"
    );
}

#[test]
fn both_parsers_reject_every_non_decimal_id_shape() {
    let cases = [
        (
            "missing",
            r#"[{"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"role":"development"}}"#,
        ),
        (
            "null",
            r#"[{"id":null,"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":null,"role":"development"}}"#,
        ),
        (
            "boolean",
            r#"[{"id":true,"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":true,"role":"development"}}"#,
        ),
        (
            "object",
            r#"[{"id":{},"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":{},"role":"development"}}"#,
        ),
        (
            "array",
            r#"[{"id":[],"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":[],"role":"development"}}"#,
        ),
        (
            "negative",
            r#"[{"id":-1,"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":-1,"role":"development"}}"#,
        ),
        (
            "fraction",
            r#"[{"id":1.5,"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":1.5,"role":"development"}}"#,
        ),
        (
            "exponent",
            r#"[{"id":1e3,"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":1e3,"role":"development"}}"#,
        ),
        (
            "internal whitespace",
            r#"[{"id":"12 3","name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":"12 3","role":"development"}}"#,
        ),
        (
            "trimmed empty",
            r#"[{"id":" \t\n ","name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            r#"{"theme":{"id":" \t\n ","role":"development"}}"#,
        ),
    ];

    for (case_name, list, push) in cases {
        let list_error =
            resolve_existing_development_theme(&output(0, list), CONTEXT).expect_err(case_name);
        let push_error =
            resolve_allocated_development_theme(&output(0, push), CONTEXT).expect_err(case_name);

        assert_eq!(
            list_error.category(),
            "development-theme-list-invalid",
            "{case_name}"
        );
        assert_eq!(
            push_error.category(),
            "development-theme-bootstrap-invalid",
            "{case_name}"
        );
    }
}

#[test]
fn lookup_ignores_invalid_nonmatches_and_requires_an_exact_name() {
    let exact = resolve_existing_development_theme(
        &output(
            0,
            r#"[{"id":{},"name":"another context","role":"unpublished"},{"id":"77","name":"prefix Development (a1b2c3-alpha) suffix","role":"development"},{"id":"88","name":"Development (a1b2c3-alpha)","role":"development"}]"#,
        ),
        CONTEXT,
    )
    .expect("nonmatching rows must not validate ID or role");
    let only_substring = resolve_existing_development_theme(
        &output(
            0,
            r#"[{"id":"77","name":"prefix Development (a1b2c3-alpha) suffix","role":"development"}]"#,
        ),
        CONTEXT,
    )
    .expect("substring name is not an exact match");

    assert_eq!(exact.as_deref(), Some("88"));
    assert_eq!(only_substring, None);
}

#[test]
fn lookup_top_level_null_and_null_rows_are_no_match_defaults() {
    for stdout in ["null", "[null]"] {
        let result = resolve_existing_development_theme(&output(0, stdout), CONTEXT)
            .expect("lookup null/default value");

        assert_eq!(result, None, "{stdout}");
    }
}

#[test]
fn lookup_ignores_null_rows_and_nonmatching_null_string_fields() {
    let result = resolve_existing_development_theme(
        &output(
            0,
            r#"[null,{"id":{},"name":null,"role":"development"},{"id":true,"name":"another context","role":null},{"id":"88","name":"Development (a1b2c3-alpha)","role":"development"}]"#,
        ),
        CONTEXT,
    )
    .expect("nullable nonmatches must not hide the exact valid row");

    assert_eq!(result.as_deref(), Some("88"));
}

#[test]
fn lookup_matching_id_null_remains_invalid() {
    assert_category(
        resolve_existing_development_theme(
            &output(
                0,
                r#"[{"id":null,"name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            ),
            CONTEXT,
        ),
        "development-theme-list-invalid",
    );
}

#[test]
fn lookup_requires_exact_development_role_for_an_exact_name() {
    assert_category(
        resolve_existing_development_theme(
            &output(
                0,
                r#"[{"id":"88","name":"Development (a1b2c3-alpha)","role":"Development"}]"#,
            ),
            CONTEXT,
        ),
        "development-theme-list-invalid",
    );
}

#[test]
fn lookup_rejects_a_second_valid_exact_match() {
    let error = assert_category(
        resolve_existing_development_theme(
            &output(
                0,
                r#"[{"id":"88","name":"Development (a1b2c3-alpha)","role":"development"},{"id":"89","name":"Development (a1b2c3-alpha)","role":"development"}]"#,
            ),
            CONTEXT,
        ),
        "development-theme-list-duplicate",
    );

    assert!(error.context().contains(CONTEXT));
}

#[test]
fn lookup_status_failure_precedes_valid_or_malformed_stdout() {
    for stdout in [
        r#"[{"id":"88","name":"Development (a1b2c3-alpha)","role":"development"}]"#,
        "not json",
    ] {
        let error = assert_category(
            resolve_existing_development_theme(&output(23, stdout), CONTEXT),
            "development-theme-list-failed",
        );
        assert!(error.context().contains("23"));
    }
}

#[test]
fn bootstrap_allocation_precedes_status_but_run_failure_precedes_parse_failure() {
    let allocated = resolve_allocated_development_theme(
        &output(
            24,
            r#"{"theme":{"id":"0043","role":"development","errors":{"asset":["invalid"]}}}"#,
        ),
        CONTEXT,
    )
    .expect("proven allocation survives nonessential seed upload failure");
    let run_error = assert_category(
        resolve_allocated_development_theme(&output(24, "not json"), CONTEXT),
        "development-theme-bootstrap-failed",
    );
    let parse_error = assert_category(
        resolve_allocated_development_theme(&output(0, "not json"), CONTEXT),
        "development-theme-bootstrap-invalid",
    );

    assert_eq!(allocated, "0043");
    assert!(run_error.context().contains("24"));
    assert!(!parse_error.context().contains("status 24"));
}

#[test]
fn bootstrap_requires_the_exact_development_role() {
    assert_category(
        resolve_allocated_development_theme(
            &output(0, r#"{"theme":{"id":"0043","role":"Development"}}"#),
            CONTEXT,
        ),
        "development-theme-bootstrap-invalid",
    );
}

#[test]
fn bootstrap_null_boundaries_never_prove_an_allocation() {
    let cases = [
        ("top-level null", "null"),
        ("missing theme", r#"{}"#),
        ("null theme", r#"{"theme":null}"#),
        ("null id", r#"{"theme":{"id":null,"role":"development"}}"#),
        ("null role", r#"{"theme":{"id":"0043","role":null}}"#),
    ];

    for (case_name, stdout) in cases {
        let error =
            resolve_allocated_development_theme(&output(0, stdout), CONTEXT).expect_err(case_name);

        assert_eq!(
            error.category(),
            "development-theme-bootstrap-invalid",
            "{case_name}"
        );
        assert!(error.context().contains(CONTEXT), "{case_name}");
    }

    assert_category(
        resolve_allocated_development_theme(&output(24, "null"), CONTEXT),
        "development-theme-bootstrap-failed",
    );
}
