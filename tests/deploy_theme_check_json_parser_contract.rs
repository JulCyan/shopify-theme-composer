use std::path::Path;

use serde_json::json;
use shopify_theme_composer::composition::tree::{FrozenFile, FrozenTree, root_hash};
use shopify_theme_composer::deploy::theme_check::{
    ThemeCheckSeverity, parse_theme_check_snapshot, parse_theme_check_text_summary,
    project_theme_check_blocking_error, validate_theme_check_run_consistency,
};
use tempfile::TempDir;

fn file(path: &str, body: &[u8], mode: u32) -> FrozenFile {
    FrozenFile {
        path: path.to_owned(),
        bytes: body.to_vec(),
        mode,
    }
}

fn tree(files: Vec<FrozenFile>) -> FrozenTree {
    FrozenTree {
        root_sha256: Some(root_hash(&files).expect("tree hash")),
        files,
    }
}

fn warning(path: &str) -> serde_json::Value {
    json!({
        "path": path,
        "offenses": [{
            "check": "SyntheticCheck",
            "severity": "warning",
            "start_row": 0,
            "start_column": 0,
            "end_row": 1,
            "end_column": 4,
            "message": "synthetic warning"
        }],
        "errorCount": 0,
        "warningCount": 1,
        "infoCount": 0
    })
}

#[test]
fn top_level_slice_semantics_allow_null_empty_and_missing_file_rows() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![
        file("sections/a.liquid", b"a", 0o100644),
        file("sections/b.liquid", b"b", 0o100755),
    ]);
    let text = parse_theme_check_text_summary(
        b"Theme Check Summary.\n2 files inspected with no offenses found.",
    )
    .expect("clean text");

    for body in [b"null".as_slice(), b"[]"] {
        let snapshot = parse_theme_check_snapshot(body, root.path(), &inspection)
            .expect("null and empty slices are valid");
        assert_eq!(snapshot.error_count(), 0);
        assert_eq!(snapshot.warning_count(), 0);
        assert_eq!(snapshot.info_count(), 0);
        validate_theme_check_run_consistency(&text, None, &snapshot, None)
            .expect("zero rows remain consistent with positive clean text coverage");
    }

    assert!(parse_theme_check_snapshot(b"[null]", root.path(), &inspection).is_err());
    assert!(parse_theme_check_snapshot(b"{}", root.path(), &inspection).is_err());
    assert!(parse_theme_check_snapshot(b"[] []", root.path(), &inspection).is_err());
}

#[test]
fn known_keys_use_unicode15_simple_fold_sequential_duplicates_and_type_errors() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![file("sections/a.liquid", b"a", 0o100644)]);
    let folded = r#"[{"PATH":"sections/a.liquid","offenſes":[{"CHECK":"Folded","ſeverity":"warning","START_ROW":0,"START_COLUMN":0,"END_ROW":1,"END_COLUMN":1,"MESSAGE":"folded"}],"WARNINGCOUNT":1,"unknown":{"wrong":true}}]"#;
    let snapshot = parse_theme_check_snapshot(folded.as_bytes(), root.path(), &inspection)
        .expect("folded known fields");
    assert_eq!(snapshot.warning_count(), 1);

    let scalar_null_noop = r#"[{"path":"sections/a.liquid","path":null,"errorCount":7,"errorCount":null,"errorCount":0,"offenses":null}]"#;
    assert!(
        parse_theme_check_snapshot(scalar_null_noop.as_bytes(), root.path(), &inspection).is_ok()
    );

    let slice_null_clears = format!(
        "[{{\"path\":\"sections/a.liquid\",\"offenses\":[{}],\"offenses\":null,\"warningCount\":0}}]",
        warning("sections/a.liquid")["offenses"][0]
    );
    let snapshot =
        parse_theme_check_snapshot(slice_null_clears.as_bytes(), root.path(), &inspection)
            .expect("slice null clears an earlier value");
    assert_eq!(snapshot.warning_count(), 0);

    let offense_scalar_null = r#"[{"path":"sections/a.liquid","offenses":[{"check":"kept","check":null,"severity":"warning","severity":null,"start_row":1,"start_row":null,"start_column":2,"end_row":3,"end_column":4,"message":"kept","message":null}],"warningCount":1}]"#;
    let snapshot =
        parse_theme_check_snapshot(offense_scalar_null.as_bytes(), root.path(), &inspection)
            .expect("offense scalar null is a no-op");
    let offense = &snapshot.offenses("sections/a.liquid", ThemeCheckSeverity::Warning)[0];
    assert_eq!(offense.check(), "kept");
    assert_eq!(offense.message(), "kept");

    for body in [
        r#"[{"path":7,"path":"sections/a.liquid"}]"#,
        r#"[{"path":"sections/a.liquid","path":7}]"#,
        r#"[{"path":"sections/a.liquid","errorCount":"0","errorCount":0}]"#,
        r#"[{"path":"sections/a.liquid","errorCount":0,"errorCount":"0"}]"#,
        r#"[{"path":"sections/a.liquid","offenses":{},"offenses":[]}]"#,
        r#"[{"path":"sections/a.liquid","offenses":[],"offenses":{}}]"#,
    ] {
        assert!(
            parse_theme_check_snapshot(body.as_bytes(), root.path(), &inspection).is_err(),
            "known-field type error was ignored: {body}"
        );
    }
}

#[test]
fn replaces_invalid_utf8_and_unpaired_surrogates_without_persisting_raw_output() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![file("sections/a.liquid", b"a", 0o100644)]);
    let mut invalid = br#"[{"path":"sections/a.liquid","offenses":[{"check":"Invalid","severity":"warning","start_row":1,"start_column":1,"end_row":1,"end_column":2,"message":"before"#.to_vec();
    invalid.push(0xff);
    invalid.extend_from_slice(br#"after"}],"warningCount":1}]"#);
    let snapshot = parse_theme_check_snapshot(&invalid, root.path(), &inspection)
        .expect("invalid UTF-8 is replaced");
    assert_eq!(
        snapshot.offenses("sections/a.liquid", ThemeCheckSeverity::Warning)[0].message(),
        "before\u{fffd}after"
    );

    let surrogate = br#"[{"path":"sections/a.liquid","offenses":[{"check":"Surrogate","severity":"warning","start_row":1,"start_column":1,"end_row":1,"end_column":2,"message":"before\ud800after"}],"warningCount":1}]"#;
    let snapshot = parse_theme_check_snapshot(surrogate, root.path(), &inspection)
        .expect("unpaired surrogate is replaced");
    assert_eq!(
        snapshot.offenses("sections/a.liquid", ThemeCheckSeverity::Warning)[0].message(),
        "before\u{fffd}after"
    );

    let text = parse_theme_check_text_summary(
        b"raw-text-sentinel\nTheme Check Summary.\n2 files inspected with 1 total offenses found across 1 file.\n1 error.",
    )
    .expect("text summary");
    assert_eq!(text.errors, 1);
    let sentinel_json = br#"[{"path":"sections/a.liquid","offenses":[{"check":"raw-check-sentinel","severity":"error","start_row":1,"start_column":2,"end_row":3,"end_column":4,"message":"raw-message-sentinel"}],"errorCount":1}]"#;
    let snapshot = parse_theme_check_snapshot(sentinel_json, root.path(), &inspection)
        .expect("sentinel snapshot");
    let projection = project_theme_check_blocking_error(
        &snapshot.offenses("sections/a.liquid", ThemeCheckSeverity::Error)[0],
    )
    .expect("blocking projection");
    let encoded = serde_json::to_string(&projection).expect("closed evidence JSON");
    for forbidden in [
        "raw-text-sentinel",
        "raw-check-sentinel",
        "raw-message-sentinel",
        "text_sha256",
        "json_sha256",
    ] {
        assert!(
            !encoded.contains(forbidden),
            "leaked {forbidden}: {encoded}"
        );
    }
    assert!(!format!("{snapshot:?}").contains("raw-message-sentinel"));
    assert!(!format!("{snapshot:?}").contains("raw-check-sentinel"));
}

#[test]
fn json_integers_are_exact_target_ints_and_semantics_reject_malformed_offenses() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![file("sections/a.liquid", b"a", 0o100644)]);

    for number in ["1.0", "1e0", "9223372036854775808", "-9223372036854775809"] {
        let body =
            format!(r#"[{{"path":"sections/a.liquid","offenses":[],"errorCount":{number}}}]"#);
        assert!(parse_theme_check_snapshot(body.as_bytes(), root.path(), &inspection).is_err());
    }

    for number in ["9223372036854775807", "-9223372036854775808"] {
        let body =
            format!(r#"[{{"path":"sections/a.liquid","offenses":[],"errorCount":{number}}}]"#);
        let error = parse_theme_check_snapshot(body.as_bytes(), root.path(), &inspection)
            .expect_err("representable count reaches semantic counter validation");
        assert_eq!(error.category(), "json-counters");
    }

    let maximum_location = br#"[{"path":"sections/a.liquid","offenses":[{"check":"c","severity":"warning","start_row":9223372036854775807,"start_column":-0,"end_row":9223372036854775807,"end_column":0,"message":"m"}],"warningCount":1}]"#;
    let snapshot = parse_theme_check_snapshot(maximum_location, root.path(), &inspection)
        .expect("representable target ints");
    assert_eq!(
        snapshot.offenses("sections/a.liquid", ThemeCheckSeverity::Warning)[0].start_row(),
        i64::MAX
    );

    let leading_zero = br#"[{"path":"sections/a.liquid","errorCount":01}]"#;
    let error = parse_theme_check_snapshot(leading_zero, root.path(), &inspection)
        .expect_err("JSON leading zero is invalid");
    assert_eq!(error.category(), "json-decode");

    let malformed = [
        r#"[{"path":"sections/a.liquid","offenses":[{"check":"","severity":"warning","start_row":0,"start_column":0,"end_row":0,"end_column":0,"message":"m"}],"warningCount":1}]"#,
        r#"[{"path":"sections/a.liquid","offenses":[{"check":"c","severity":"warning","start_row":-1,"start_column":0,"end_row":0,"end_column":0,"message":"m"}],"warningCount":1}]"#,
        r#"[{"path":"sections/a.liquid","offenses":[{"check":"c","severity":"Warning","start_row":0,"start_column":0,"end_row":0,"end_column":0,"message":"m"}],"warningCount":1}]"#,
        r#"[{"path":"sections/a.liquid","offenses":[null],"warningCount":1}]"#,
        r#"[{"path":"sections/a.liquid","offenses":[],"warningCount":1}]"#,
        r#"[{"path":"sections/a.liquid","offenses":[],"errorCount":-1}]"#,
    ];
    for body in malformed {
        assert!(parse_theme_check_snapshot(body.as_bytes(), root.path(), &inspection).is_err());
    }
}

#[test]
fn paths_are_lexical_root_relative_members_and_duplicates_are_checked_after_normalization() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![file("sections/a.liquid", b"body", 0o100755)]);
    let absolute = root.path().join("sections/a.liquid");

    for path in [
        "sections/a.liquid",
        "sections/./a.liquid",
        absolute.to_str().unwrap(),
    ] {
        let body = serde_json::to_vec(&vec![warning(path)]).expect("body");
        let snapshot = parse_theme_check_snapshot(&body, root.path(), &inspection)
            .expect("inside member path");
        assert_eq!(snapshot.warning_count(), 1);
        assert_eq!(snapshot.file_sha256("sections/a.liquid").unwrap().len(), 64);
    }

    for path in [
        "",
        ".",
        "../outside.liquid",
        "/outside.liquid",
        "assets/missing.js",
    ] {
        let body = serde_json::to_vec(&vec![warning(path)]).expect("body");
        assert!(parse_theme_check_snapshot(&body, root.path(), &inspection).is_err());
    }

    let duplicate = serde_json::to_vec(&vec![
        warning("sections/a.liquid"),
        warning("sections/./a.liquid"),
    ])
    .expect("duplicate body");
    assert!(parse_theme_check_snapshot(&duplicate, root.path(), &inspection).is_err());

    let root_row =
        serde_json::to_vec(&vec![warning(root.path().to_str().unwrap())]).expect("root row");
    assert!(parse_theme_check_snapshot(&root_row, root.path(), &inspection).is_err());
}

#[test]
fn blocking_projection_contains_only_the_frozen_six_safe_fields() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![file("sections/a.liquid", b"body", 0o100644)]);
    let body = serde_json::to_vec(&json!([{
        "path": "sections/a.liquid",
        "offenses": [{
            "check": "not-persisted",
            "severity": "error",
            "start_row": 0,
            "start_column": 0,
            "end_row": 1,
            "end_column": 4,
            "message": "not-persisted"
        }],
        "errorCount": 1
    }]))
    .expect("body");
    let snapshot = parse_theme_check_snapshot(&body, root.path(), &inspection).expect("snapshot");
    let projection = project_theme_check_blocking_error(
        &snapshot.offenses("sections/a.liquid", ThemeCheckSeverity::Error)[0],
    )
    .expect("blocking projection");

    let value = serde_json::to_value(projection).expect("projection");
    let keys = value
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        keys,
        [
            "end_column",
            "end_row",
            "path",
            "severity",
            "start_column",
            "start_row",
        ]
    );
    assert_eq!(
        value,
        json!({
            "path": "sections/a.liquid",
            "severity": "error",
            "start_row": 0,
            "start_column": 0,
            "end_row": 1,
            "end_column": 4
        })
    );
    assert_eq!(snapshot.file_sha256("sections/a.liquid").unwrap().len(), 64);

    let warning_body = serde_json::to_vec(&vec![warning("sections/a.liquid")]).expect("body");
    let warning_snapshot =
        parse_theme_check_snapshot(&warning_body, root.path(), &inspection).expect("warning");
    assert!(
        project_theme_check_blocking_error(
            &warning_snapshot.offenses("sections/a.liquid", ThemeCheckSeverity::Warning)[0]
        )
        .is_none()
    );
}

#[test]
fn path_parser_does_not_require_the_reported_row_for_every_frozen_file() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![
        file("sections/a.liquid", b"a", 0o100644),
        file("sections/b.liquid", b"b", 0o100644),
    ]);
    let body = serde_json::to_vec(&vec![warning("sections/a.liquid")]).expect("body");
    assert!(parse_theme_check_snapshot(&body, root.path(), &inspection).is_ok());
}

#[test]
fn absolute_inside_path_uses_the_supplied_root_not_the_process_cwd() {
    let root = TempDir::new().expect("root");
    let inspection = tree(vec![file("sections/a.liquid", b"a", 0o100644)]);
    let body = serde_json::to_vec(&vec![warning(
        root.path()
            .join(Path::new("sections/a.liquid"))
            .to_str()
            .unwrap(),
    )])
    .expect("body");
    assert!(parse_theme_check_snapshot(&body, root.path(), &inspection).is_ok());
}
