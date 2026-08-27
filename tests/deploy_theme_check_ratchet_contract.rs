use serde_json::{Value, json};
use shopify_theme_composer::composition::tree::{FrozenFile, FrozenTree, root_hash};
use shopify_theme_composer::deploy::theme_check::{
    THEME_CHECK_ABSOLUTE_ZERO_POLICY, THEME_CHECK_RATCHET_POLICY, ThemeCheckSeverity,
    compare_theme_check_snapshots, parse_theme_check_snapshot, theme_check_requires_baseline,
};
use tempfile::TempDir;

fn file(path: &str, body: &[u8], mode: u32) -> FrozenFile {
    FrozenFile {
        path: path.to_owned(),
        bytes: body.to_vec(),
        mode,
    }
}

fn snapshot(
    root: &TempDir,
    files: Vec<FrozenFile>,
    rows: Vec<Value>,
) -> shopify_theme_composer::deploy::theme_check::ThemeCheckSnapshot {
    let inspection = FrozenTree {
        root_sha256: Some(root_hash(&files).expect("tree hash")),
        files,
    };
    parse_theme_check_snapshot(
        &serde_json::to_vec(&rows).expect("rows"),
        root.path(),
        &inspection,
    )
    .expect("snapshot")
}

fn offense(
    check: &str,
    severity: &str,
    start_row: i64,
    start_column: i64,
    end_row: i64,
    end_column: i64,
    message: &str,
) -> Value {
    json!({
        "check": check,
        "severity": severity,
        "start_row": start_row,
        "start_column": start_column,
        "end_row": end_row,
        "end_column": end_column,
        "message": message
    })
}

fn row(path: &str, offenses: Vec<Value>) -> Value {
    let mut errors = 0;
    let mut warnings = 0;
    let mut infos = 0;
    for offense in &offenses {
        match offense["severity"].as_str().unwrap() {
            "error" => errors += 1,
            "warning" => warnings += 1,
            "info" => infos += 1,
            value => panic!("unexpected severity {value}"),
        }
    }
    json!({
        "path": path,
        "offenses": offenses,
        "errorCount": errors,
        "warningCount": warnings,
        "infoCount": infos
    })
}

fn error(check: &str, row: i64) -> Value {
    offense(check, "error", row, 1, row, 2, "synthetic error")
}

#[test]
fn absolute_zero_ignores_warnings_and_infos_but_any_error_requires_a_baseline() {
    assert_eq!(THEME_CHECK_ABSOLUTE_ZERO_POLICY, "absolute-zero-errors");
    let root = TempDir::new().expect("root");
    let files = vec![file("sections/a.liquid", b"a", 0o100644)];
    let zero = snapshot(
        &root,
        files.clone(),
        vec![row(
            "sections/a.liquid",
            vec![
                offense("Warn", "warning", 1, 1, 1, 2, "warning"),
                offense("Info", "info", 2, 1, 2, 2, "info"),
            ],
        )],
    );
    assert!(!theme_check_requires_baseline(&zero));

    let errors = snapshot(
        &root,
        files,
        vec![row("sections/a.liquid", vec![error("Error", 1)])],
    );
    assert!(theme_check_requires_baseline(&errors));
}

#[test]
fn changed_and_new_files_block_only_on_candidate_errors_and_ignore_mode_only_drift() {
    let root = TempDir::new().expect("root");
    let baseline = snapshot(
        &root,
        vec![file("sections/a.liquid", b"before", 0o100644)],
        vec![row("sections/a.liquid", vec![error("Inherited", 1)])],
    );
    let changed_error = snapshot(
        &root,
        vec![
            file("sections/a.liquid", b"after", 0o100644),
            file("sections/new.liquid", b"new", 0o100644),
        ],
        vec![
            row("sections/a.liquid", vec![error("Changed", 2)]),
            row("sections/new.liquid", vec![error("New", 3)]),
        ],
    );
    let report = compare_theme_check_snapshots(&changed_error, &baseline);
    assert!(!report.passed);
    assert_eq!(report.policy, THEME_CHECK_RATCHET_POLICY);
    assert_eq!(
        report.changed_files,
        ["sections/a.liquid", "sections/new.liquid"]
    );
    assert_eq!(report.blocking_errors.len(), 2);

    let changed_clean = snapshot(
        &root,
        vec![file("sections/a.liquid", b"after", 0o100644)],
        Vec::new(),
    );
    let report = compare_theme_check_snapshots(&changed_clean, &baseline);
    assert!(report.passed);
    assert_eq!(report.changed_files, ["sections/a.liquid"]);
    assert!(report.blocking_errors.is_empty());

    let mode_only = snapshot(
        &root,
        vec![file("sections/a.liquid", b"before", 0o100755)],
        vec![row("sections/a.liquid", vec![error("Inherited", 1)])],
    );
    assert_ne!(mode_only.root_sha256(), baseline.root_sha256());
    let report = compare_theme_check_snapshots(&mode_only, &baseline);
    assert!(report.passed);
    assert!(report.changed_files.is_empty());
}

#[test]
fn unchanged_files_require_the_exact_encoded_key_multiset_including_duplicate_counts() {
    let root = TempDir::new().expect("root");
    let files = vec![file("sections/a.liquid", b"same", 0o100644)];
    let inherited = error("Inherited", 1);
    let baseline = snapshot(
        &root,
        files.clone(),
        vec![row("sections/a.liquid", vec![inherited.clone()])],
    );

    let exact = snapshot(
        &root,
        files.clone(),
        vec![row("sections/a.liquid", vec![inherited.clone()])],
    );
    assert!(compare_theme_check_snapshots(&exact, &baseline).passed);

    let replacement = snapshot(
        &root,
        files.clone(),
        vec![row("sections/a.liquid", vec![error("Replacement", 1)])],
    );
    let report = compare_theme_check_snapshots(&replacement, &baseline);
    assert!(!report.passed);
    assert_eq!(report.unchanged_mismatch_files, ["sections/a.liquid"]);
    assert_eq!(report.blocking_errors.len(), 1);

    let duplicate = snapshot(
        &root,
        files.clone(),
        vec![row(
            "sections/a.liquid",
            vec![inherited.clone(), inherited.clone()],
        )],
    );
    let report = compare_theme_check_snapshots(&duplicate, &baseline);
    assert!(!report.passed);
    assert_eq!(report.blocking_errors.len(), 1);

    let resolved_without_byte_change = snapshot(&root, files, Vec::new());
    let report = compare_theme_check_snapshots(&resolved_without_byte_change, &baseline);
    assert!(!report.passed);
    assert_eq!(report.unchanged_mismatch_files, ["sections/a.liquid"]);
    assert!(report.blocking_errors.is_empty());
}

#[test]
fn removed_files_are_allowed_and_warning_info_deltas_never_block() {
    let root = TempDir::new().expect("root");
    let baseline = snapshot(
        &root,
        vec![
            file("layout/theme.liquid", b"layout", 0o100644),
            file("sections/removed.liquid", b"removed", 0o100644),
        ],
        vec![
            row("layout/theme.liquid", vec![error("Inherited", 1)]),
            row("sections/removed.liquid", vec![error("Removed", 1)]),
        ],
    );
    let candidate = snapshot(
        &root,
        vec![file("layout/theme.liquid", b"layout", 0o100644)],
        vec![row(
            "layout/theme.liquid",
            vec![
                error("Inherited", 1),
                offense("Warn", "warning", 2, 1, 2, 2, "warning"),
                offense("Info", "info", 3, 1, 3, 2, "info"),
            ],
        )],
    );

    let report = compare_theme_check_snapshots(&candidate, &baseline);
    assert!(report.passed);
    assert_eq!(report.removed_files, ["sections/removed.liquid"]);
    assert_eq!(report.candidate_warnings, 1);
    assert_eq!(report.baseline_warnings, 0);
    assert_eq!(report.warning_delta, 1);
    assert_eq!(report.candidate_infos, 1);
    assert_eq!(report.baseline_infos, 0);

    let clean_baseline = snapshot(
        &root,
        vec![file("sections/noisy.liquid", b"before", 0o100644)],
        Vec::new(),
    );
    let noisy_changed = snapshot(
        &root,
        vec![file("sections/noisy.liquid", b"after", 0o100644)],
        vec![row(
            "sections/noisy.liquid",
            vec![
                offense("Warn", "warning", 1, 1, 1, 2, "warning"),
                offense("Info", "info", 2, 1, 2, 2, "info"),
            ],
        )],
    );
    let report = compare_theme_check_snapshots(&noisy_changed, &clean_baseline);
    assert!(report.passed);
    assert_eq!(report.changed_files, ["sections/noisy.liquid"]);
    assert!(report.blocking_errors.is_empty());
}

#[test]
fn blocking_errors_sort_by_the_raw_nul_key_and_decimal_coordinates() {
    let root = TempDir::new().expect("root");
    let baseline = snapshot(
        &root,
        vec![
            file("sections/a.liquid", b"before-a", 0o100644),
            file("sections/z.liquid", b"before-z", 0o100644),
        ],
        Vec::new(),
    );
    let candidate = snapshot(
        &root,
        vec![
            file("sections/z.liquid", b"after-z", 0o100644),
            file("sections/a.liquid", b"after-a", 0o100644),
        ],
        vec![
            row("sections/z.liquid", vec![error("Zed", 1)]),
            row(
                "sections/a.liquid",
                vec![error("Same", 2), error("Same", 10)],
            ),
        ],
    );

    let report = compare_theme_check_snapshots(&candidate, &baseline);
    assert_eq!(
        report.changed_files,
        ["sections/a.liquid", "sections/z.liquid"]
    );
    assert_eq!(
        report
            .blocking_errors
            .iter()
            .map(|offense| (offense.path.as_str(), offense.start_row))
            .collect::<Vec<_>>(),
        [
            ("sections/a.liquid", 10),
            ("sections/a.liquid", 2),
            ("sections/z.liquid", 1),
        ]
    );
}

#[test]
fn validator_accepted_distinct_tuples_with_the_same_nul_key_are_inherited() {
    let root = TempDir::new().expect("root");
    let files = vec![file("sections/a.liquid", b"same", 0o100644)];
    let baseline = snapshot(
        &root,
        files.clone(),
        vec![row(
            "sections/a.liquid",
            vec![offense(
                "a",
                "error",
                1,
                2,
                3,
                4,
                "X\x00error\x005\x006\x007\x008\x00Y",
            )],
        )],
    );
    let candidate = snapshot(
        &root,
        files,
        vec![row(
            "sections/a.liquid",
            vec![offense(
                "a\x00error\x001\x002\x003\x004\x00X",
                "error",
                5,
                6,
                7,
                8,
                "Y",
            )],
        )],
    );

    assert_ne!(
        baseline.offenses("sections/a.liquid", ThemeCheckSeverity::Error)[0].check(),
        candidate.offenses("sections/a.liquid", ThemeCheckSeverity::Error)[0].check()
    );
    let report = compare_theme_check_snapshots(&candidate, &baseline);
    assert!(report.passed);
    assert!(report.unchanged_mismatch_files.is_empty());
    assert!(report.blocking_errors.is_empty());
}

#[test]
fn closed_blocking_projection_never_contains_the_raw_key_fields() {
    let root = TempDir::new().expect("root");
    let baseline = snapshot(
        &root,
        vec![file("sections/a.liquid", b"before", 0o100644)],
        Vec::new(),
    );
    let candidate = snapshot(
        &root,
        vec![file("sections/a.liquid", b"after", 0o100644)],
        vec![row(
            "sections/a.liquid",
            vec![offense(
                "raw-check-ratchet-sentinel",
                "error",
                1,
                2,
                3,
                4,
                "raw-message-ratchet-sentinel",
            )],
        )],
    );
    let report = compare_theme_check_snapshots(&candidate, &baseline);
    let encoded = serde_json::to_string(&report.blocking_errors).expect("projection");
    assert!(!encoded.contains("raw-check-ratchet-sentinel"));
    assert!(!encoded.contains("raw-message-ratchet-sentinel"));
}
