use serde_json::json;
use shopify_theme_composer::composition::tree::{FrozenFile, FrozenTree, root_hash};
use shopify_theme_composer::deploy::theme_check::{
    ThemeCheckProcessFailure, ThemeCheckTextSummary, parse_theme_check_snapshot,
    validate_theme_check_run_consistency,
};
use tempfile::TempDir;

fn inspection() -> FrozenTree {
    let files = vec![FrozenFile {
        path: "sections/a.liquid".to_owned(),
        bytes: b"a".to_vec(),
        mode: 0o100644,
    }];
    FrozenTree {
        root_sha256: Some(root_hash(&files).expect("hash")),
        files,
    }
}

fn snapshot(
    root: &TempDir,
    offenses: serde_json::Value,
) -> shopify_theme_composer::deploy::theme_check::ThemeCheckSnapshot {
    let body = serde_json::to_vec(&offenses).expect("body");
    parse_theme_check_snapshot(&body, root.path(), &inspection()).expect("snapshot")
}

fn summary(offense_files: i64, errors: i64, warnings: i64, infos: i64) -> ThemeCheckTextSummary {
    ThemeCheckTextSummary {
        inspected_files: 1,
        offense_files,
        errors,
        warnings,
        infos,
    }
}

fn offense(severity: &str) -> serde_json::Value {
    json!({
        "check": "Synthetic",
        "severity": severity,
        "start_row": 1,
        "start_column": 2,
        "end_row": 3,
        "end_column": 4,
        "message": "synthetic"
    })
}

#[test]
fn severity_and_union_file_counts_must_match_before_exit_consistency() {
    let root = TempDir::new().expect("root");
    let snapshot = snapshot(
        &root,
        json!([{
            "path": "sections/a.liquid",
            "offenses": [offense("error"), offense("warning"), offense("info")],
            "errorCount": 1,
            "warningCount": 1,
            "infoCount": 1
        }]),
    );

    assert!(
        validate_theme_check_run_consistency(
            &summary(1, 1, 1, 1),
            Some(ThemeCheckProcessFailure::Exit(Some(1))),
            &snapshot,
            Some(ThemeCheckProcessFailure::Exit(Some(1))),
        )
        .is_ok()
    );
    assert_eq!(snapshot.offense_file_count(), 1);

    let severity =
        validate_theme_check_run_consistency(&summary(1, 2, 1, 1), None, &snapshot, None)
            .expect_err("severity mismatch");
    assert_eq!(severity.category(), "consistency-severity");

    let files = validate_theme_check_run_consistency(&summary(2, 1, 1, 1), None, &snapshot, None)
        .expect_err("file mismatch");
    assert_eq!(files.category(), "consistency-files");
}

#[test]
fn each_output_must_exit_one_exactly_when_json_reports_errors() {
    let root = TempDir::new().expect("root");
    let snapshot = snapshot(
        &root,
        json!([{
            "path": "sections/a.liquid",
            "offenses": [offense("error")],
            "errorCount": 1
        }]),
    );
    let expected = summary(1, 1, 0, 0);

    for (text, json) in [
        (None, Some(ThemeCheckProcessFailure::Exit(Some(1)))),
        (Some(ThemeCheckProcessFailure::Exit(Some(1))), None),
        (
            Some(ThemeCheckProcessFailure::Exit(Some(2))),
            Some(ThemeCheckProcessFailure::Exit(Some(1))),
        ),
        (
            Some(ThemeCheckProcessFailure::Cancelled),
            Some(ThemeCheckProcessFailure::Exit(Some(1))),
        ),
    ] {
        assert!(validate_theme_check_run_consistency(&expected, text, &snapshot, json).is_err());
    }
}

#[test]
fn zero_errors_require_success_even_when_warnings_exist() {
    let root = TempDir::new().expect("root");
    let snapshot = snapshot(
        &root,
        json!([{
            "path": "sections/a.liquid",
            "offenses": [offense("warning")],
            "warningCount": 1
        }]),
    );
    let expected = summary(1, 0, 1, 0);

    assert!(validate_theme_check_run_consistency(&expected, None, &snapshot, None).is_ok());
    assert!(
        validate_theme_check_run_consistency(
            &expected,
            Some(ThemeCheckProcessFailure::Exit(Some(1))),
            &snapshot,
            None,
        )
        .is_err()
    );
    assert!(
        validate_theme_check_run_consistency(
            &expected,
            None,
            &snapshot,
            Some(ThemeCheckProcessFailure::Wait),
        )
        .is_err()
    );
}
