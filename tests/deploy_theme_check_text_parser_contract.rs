use shopify_theme_composer::deploy::theme_check::parse_theme_check_text_summary;

fn summary_body(details: &str) -> Vec<u8> {
    format!("preamble\nTheme Check Summary.\n{details}").into_bytes()
}

#[test]
fn normalizes_crlf_lone_cr_and_exact_ansi_csi_before_parsing_the_summary_suffix() {
    let output = b"ignored 999 files inspected\r\n\x1b[31mTheme Check Summary.\x1b[0m\r475 files inspected with 3 total offenses found across 2 files.\r\n2 errors.\n1 warning.";

    let summary = parse_theme_check_text_summary(output).expect("normalized summary");

    assert_eq!(summary.inspected_files, 475);
    assert_eq!(summary.offense_files, 2);
    assert_eq!(summary.errors, 2);
    assert_eq!(summary.warnings, 1);
    assert_eq!(summary.infos, 0);
}

#[test]
fn marker_must_appear_exactly_once_in_the_whole_output() {
    for output in [
        b"475 files inspected with no offenses found.".as_slice(),
        b"Theme Check Summary.\nTheme Check Summary.\n475 files inspected with no offenses found.",
    ] {
        assert!(parse_theme_check_text_summary(output).is_err());
    }

    let incomplete_ansi =
        b"Theme Check Summary.\x1b[31\n475 files inspected with no offenses found.";
    assert!(parse_theme_check_text_summary(incomplete_ansi).is_ok());
}

#[test]
fn uses_ascii_regexp_whitespace_plural_and_first_match_semantics() {
    let accepted = summary_body(
        "0001\tfile\ninspected with 0001 total offenses found across\x0c0001 file.\n0001 info issue.\n2 total offenses found across 1 file.",
    );
    let summary = parse_theme_check_text_summary(&accepted).expect("first total wins");
    assert_eq!(summary.inspected_files, 1);
    assert_eq!(summary.offense_files, 1);
    assert_eq!(summary.infos, 1);

    let unicode_space = summary_body("1\u{00a0}file inspected with no offenses found.");
    assert!(parse_theme_check_text_summary(&unicode_space).is_err());

    let vertical_tab = summary_body("1\x0bfile inspected with no offenses found.");
    assert!(parse_theme_check_text_summary(&vertical_tab).is_err());
}

#[test]
fn freezes_zero_no_offense_conflict_and_severity_ambiguity_rules() {
    let clean =
        parse_theme_check_text_summary(&summary_body("4 files inspected with no offenses found."))
            .expect("clean summary");
    assert_eq!(
        (
            clean.offense_files,
            clean.errors,
            clean.warnings,
            clean.infos
        ),
        (0, 0, 0, 0)
    );

    let cases = [
        "00 files inspected with no offenses found.",
        "1 file inspected with no offenses found. 1 total offenses found across 1 file.",
        "1 file inspected with 0 total offenses found across 1 file.",
        "1 file inspected with 1 total offenses found across 0 files. 1 error.",
        "1 file inspected with 1 total offenses found across 2 files. 1 error.",
        "1 file inspected with 1 total offenses found across 1 file. 0 errors. 1 warning.",
        "1 file inspected with 2 total offenses found across 1 file. 1 error. 1 error.",
        "1 file inspected with 2 total offenses found across 1 file. 1 error.",
    ];
    for details in cases {
        assert!(
            parse_theme_check_text_summary(&summary_body(details)).is_err(),
            "unexpectedly accepted {details:?}"
        );
    }
}

#[test]
fn text_counts_use_the_frozen_64_bit_target_int_domain() {
    let maximum = summary_body(
        "9223372036854775807 files inspected with 9223372036854775807 total offenses found across 1 file. 9223372036854775807 errors.",
    );
    let summary = parse_theme_check_text_summary(&maximum).expect("target int maximum");
    assert_eq!(summary.inspected_files, i64::MAX);
    assert_eq!(summary.errors, i64::MAX);

    for details in [
        "9223372036854775808 files inspected with no offenses found.",
        "1 file inspected with 9223372036854775808 total offenses found across 1 file. 1 error.",
        "1 file inspected with 1 total offenses found across 9223372036854775808 files. 1 error.",
        "1 file inspected with 9223372036854775808 total offenses found across 1 file. 9223372036854775808 errors.",
    ] {
        assert!(parse_theme_check_text_summary(&summary_body(details)).is_err());
    }
}
