use std::ffi::OsString;
use std::path::{Path, PathBuf};

use shopify_theme_composer::deploy::lineage::{
    DeployArtifactEvidence, DeployPlanRunState, DirectLineageBoundary, LineageArguments,
    LineageOptions, LineageOutcome, LineageReport, LineageRunResult, execute_direct_lineage,
    parse_deploy_lineage_arguments,
};
use shopify_theme_composer::deploy::orchestrate::DeployError;

fn parse(arguments: &[&str]) -> Result<LineageArguments, String> {
    parse_deploy_lineage_arguments(arguments.iter().map(OsString::from).collect())
        .map_err(|error| error.to_string())
}

fn valid_arguments() -> LineageArguments {
    parse(&[
        "--root",
        ".",
        "--store",
        "alpha-store",
        "--dist",
        "dist/alpha-store",
        "--connected-root",
        "connected/alpha-store",
        "--expected-branch",
        "deploy/dev/alpha-store",
        "--artifact-evidence",
        ".runtime/deploy-plan/alpha-store/run-alpha/reports/deploy-plan.json",
        "--expected-parent",
        "1111111111111111111111111111111111111111",
        "--run-id",
        "run-alpha",
    ])
    .expect("valid lineage arguments")
}

#[test]
fn parser_removes_all_double_dash_stops_like_go_and_keeps_last_scalar() {
    let parsed = parse(&[
        "--",
        "-store",
        "first-store",
        "--store=alpha-store",
        "--",
        "--dist=dist/alpha-store",
        "--connected-root",
        "connected/alpha-store",
        "--expected-branch",
        "deploy/dev/alpha-store",
        "--artifact-evidence",
        "evidence.json",
        "--expected-parent",
        "1111111111111111111111111111111111111111",
        "--run-id",
        "first",
        "-run-id=run-alpha",
        "--json=false",
        "-json",
    ])
    .expect("Go FlagSet-compatible lineage arguments");
    assert_eq!(parsed.store, "alpha-store");
    assert_eq!(parsed.run_id, "run-alpha");
    assert!(parsed.json);

    for stop in ["positional", "-"] {
        let mut arguments = vec![
            "--store",
            "alpha-store",
            "--dist",
            "dist/alpha-store",
            "--connected-root",
            "connected/alpha-store",
            "--expected-branch",
            "deploy/dev/alpha-store",
            "--artifact-evidence",
            "evidence.json",
            "--expected-parent",
            "1111111111111111111111111111111111111111",
            "--run-id",
            "run-alpha",
        ];
        arguments.extend([stop, "--json"]);
        let parsed = parse(&arguments).expect("first nonflag stops parsing");
        assert!(!parsed.json);
    }
}

#[test]
fn parser_requires_exactly_the_seven_frozen_nonempty_fields() {
    let required = [
        ("--store", "--store is required"),
        ("--dist", "--dist is required"),
        ("--connected-root", "--connected-root is required"),
        ("--expected-branch", "--expected-branch is required"),
        ("--artifact-evidence", "--artifact-evidence is required"),
        ("--expected-parent", "--expected-parent is required"),
        ("--run-id", "--run-id is required"),
    ];
    for (missing, expected) in required {
        let values = [
            ("--store", "alpha-store"),
            ("--dist", "dist/alpha-store"),
            ("--connected-root", "connected/alpha-store"),
            ("--expected-branch", "deploy/dev/alpha-store"),
            ("--artifact-evidence", "evidence.json"),
            (
                "--expected-parent",
                "1111111111111111111111111111111111111111",
            ),
            ("--run-id", "run-alpha"),
        ];
        let arguments = values
            .into_iter()
            .filter(|(flag, _)| *flag != missing)
            .flat_map(|(flag, value)| [flag, value])
            .collect::<Vec<_>>();
        assert_eq!(parse(&arguments).unwrap_err(), expected, "{missing}");
    }

    let whitespace = parse(&[
        "--store",
        " ",
        "--dist",
        "\t",
        "--connected-root",
        " ",
        "--expected-branch",
        "\u{205f}",
        "--artifact-evidence",
        " ",
        "--expected-parent",
        " ",
        "--readback-base",
        " ",
        "--run-id",
        " ",
    ])
    .expect("parser uses exact-empty gates");
    assert_eq!(whitespace.readback_base, " ");
}

#[test]
fn early_report_has_exact_order_required_null_and_raw_readback_base() {
    let arguments = valid_arguments();
    let report = LineageReport::early(&arguments);
    assert_eq!(
        serde_json::to_string(&report).expect("serialize early report"),
        concat!(
            "{\"stage\":\"Shopify Theme Composer deploy lineage\",",
            "\"store\":\"alpha-store\",",
            "\"dist_root\":\"dist/alpha-store\",",
            "\"connected_root\":\"connected/alpha-store\",",
            "\"expected_branch\":\"deploy/dev/alpha-store\",",
            "\"current_branch\":\"\",",
            "\"parent_commit\":\"1111111111111111111111111111111111111111\",",
            "\"readback_base\":\"\",",
            "\"artifact_root_sha256\":\"\",",
            "\"source_commit\":\"\",",
            "\"remote_write\":false,",
            "\"cannot_claim\":null}"
        )
    );
}

#[test]
fn populated_report_preserves_optional_field_order_and_outcome_lexeme() {
    let mut report = LineageReport::early(&valid_arguments());
    report.current_branch = "deploy/dev/alpha-store".to_owned();
    report.readback_base = "1111111111111111111111111111111111111111".to_owned();
    report.artifact_commit = Some("2222222222222222222222222222222222222222".to_owned());
    report.artifact_root_sha256 = "a".repeat(64);
    report.source_commit = "3333333333333333333333333333333333333333".to_owned();
    report.outcome = Some(LineageOutcome::Merged);
    report.lineage_commit = Some("4444444444444444444444444444444444444444".to_owned());
    report.deploy_commit = Some("4444444444444444444444444444444444444444".to_owned());
    report.merge_command = Some(vec!["git".to_owned(), "merge".to_owned()]);
    report.conflict_paths = Some(vec!["sections/main.liquid".to_owned()]);
    report.conflict_paths_withheld = Some(true);
    report.readback_paths = Some(vec!["layout/theme.liquid".to_owned()]);
    report.readback_paths_withheld = Some(true);
    report.continue_command = Some(vec!["git".to_owned(), "merge".to_owned()]);
    report.abort_command = Some(vec!["git".to_owned(), "merge".to_owned()]);
    report.cannot_claim = Some(vec!["local-only".to_owned()]);
    report.error = Some("synthetic failure".to_owned());

    let value = serde_json::to_value(&report).expect("serialize populated report");
    assert_eq!(value["outcome"], "merged");
    let encoded = serde_json::to_string(&report).expect("encode populated report");
    let keys = [
        "stage",
        "store",
        "dist_root",
        "connected_root",
        "expected_branch",
        "current_branch",
        "parent_commit",
        "readback_base",
        "artifact_commit",
        "artifact_root_sha256",
        "source_commit",
        "outcome",
        "lineage_commit",
        "deploy_commit",
        "merge_command",
        "conflict_paths",
        "conflict_paths_withheld",
        "readback_paths",
        "readback_paths_withheld",
        "continue_command",
        "abort_command",
        "remote_write",
        "cannot_claim",
        "error",
    ];
    let mut cursor = 0usize;
    for key in keys {
        let offset = encoded[cursor..]
            .find(&format!("\"{key}\":"))
            .unwrap_or_else(|| panic!("missing report key {key}"));
        cursor += offset + key.len() + 3;
    }
}

#[derive(Default)]
struct FakeBoundary {
    calls: Vec<&'static str>,
    read_error: Option<&'static str>,
    validate_error: Option<&'static str>,
    load_error: Option<&'static str>,
    run_error: Option<&'static str>,
    state: DeployPlanRunState,
    observed_options: Option<LineageOptions>,
}

impl FakeBoundary {
    fn passing() -> Self {
        Self {
            state: DeployPlanRunState {
                status: "succeeded".to_owned(),
                source_commit: "3333333333333333333333333333333333333333".to_owned(),
                source_worktree_dirty: false,
                source_detached: false,
            },
            ..Self::default()
        }
    }
}

impl DirectLineageBoundary for FakeBoundary {
    fn read_evidence(
        &mut self,
        _root: &Path,
        _store: &str,
        _evidence_path: &Path,
    ) -> Result<DeployArtifactEvidence, DeployError> {
        self.calls.push("read");
        if let Some(error) = self.read_error {
            return Err(DeployError::new(error));
        }
        Ok(DeployArtifactEvidence {
            output_root: "dist/alpha-store".to_owned(),
            artifact_root_sha256: "a".repeat(64),
        })
    }

    fn validate_report(
        &mut self,
        _root: &Path,
        _evidence: &DeployArtifactEvidence,
    ) -> Result<(), DeployError> {
        self.calls.push("validate");
        self.validate_error
            .map_or(Ok(()), |error| Err(DeployError::new(error)))
    }

    fn load_deploy_plan_run(
        &mut self,
        _root: &Path,
        _store: &str,
        _run_id: &str,
    ) -> Result<DeployPlanRunState, DeployError> {
        self.calls.push("load");
        self.load_error.map_or_else(
            || Ok(self.state.clone()),
            |error| Err(DeployError::new(error)),
        )
    }

    fn run_lineage(&mut self, options: LineageOptions) -> LineageRunResult {
        self.calls.push("run");
        self.observed_options = Some(options.clone());
        let mut report = LineageReport::for_run(&options);
        report.current_branch = options.expected_branch;
        report.artifact_commit = Some("2222222222222222222222222222222222222222".to_owned());
        report.outcome = Some(LineageOutcome::Merged);
        report.lineage_commit = Some("4444444444444444444444444444444444444444".to_owned());
        report.deploy_commit = Some("4444444444444444444444444444444444444444".to_owned());
        match self.run_error {
            Some(error) => LineageRunResult::failure(report, DeployError::new(error)),
            None => LineageRunResult::success(report),
        }
    }
}

#[test]
fn direct_flow_always_loads_once_after_read_and_conditional_validation() {
    let arguments = valid_arguments();
    for (read, validate, load, expected_calls, expected_error) in [
        (
            Some("read-first"),
            None,
            Some("load-later"),
            vec!["read", "load"],
            "read-first",
        ),
        (
            None,
            Some("validate-first"),
            Some("load-later"),
            vec!["read", "validate", "load"],
            "validate-first",
        ),
        (
            None,
            None,
            Some("load-first"),
            vec!["read", "validate", "load"],
            "load-first",
        ),
    ] {
        let mut boundary = FakeBoundary::passing();
        boundary.read_error = read;
        boundary.validate_error = validate;
        boundary.load_error = load;
        let result = execute_direct_lineage(&arguments, &mut boundary);
        assert_eq!(boundary.calls, expected_calls);
        assert_eq!(
            result.error.expect("expected direct error").to_string(),
            expected_error
        );
        assert_eq!(result.report.readback_base, "");
    }
}

#[test]
fn direct_flow_gates_second_manifest_then_dist_and_passes_manifest_source_to_run() {
    let arguments = valid_arguments();
    for (status, dirty, detached) in [
        ("failed", false, false),
        ("succeeded", true, false),
        ("succeeded", false, true),
    ] {
        let mut boundary = FakeBoundary::passing();
        boundary.state.status = status.to_owned();
        boundary.state.source_worktree_dirty = dirty;
        boundary.state.source_detached = detached;
        let result = execute_direct_lineage(&arguments, &mut boundary);
        assert_eq!(boundary.calls, ["read", "validate", "load"]);
        assert!(result.error.is_some());
    }

    let mut boundary = FakeBoundary::passing();
    let result = execute_direct_lineage(&arguments, &mut boundary);
    assert!(result.error.is_none());
    assert_eq!(boundary.calls, ["read", "validate", "load", "run"]);
    let options = boundary.observed_options.expect("lineage options");
    assert_eq!(options.source_commit, boundary.state.source_commit);
    assert_eq!(options.artifact_root_sha256, "a".repeat(64));
    assert_eq!(options.readback_base, "");
    assert_eq!(result.report.readback_base, options.expected_parent);

    let mut mismatched = FakeBoundary::passing();
    let mut mismatch_arguments = arguments;
    mismatch_arguments.dist = PathBuf::from("dist/beta-store");
    let mismatch = execute_direct_lineage(&mismatch_arguments, &mut mismatched);
    assert_eq!(mismatched.calls, ["read", "validate", "load"]);
    assert!(mismatch.error.is_some());
}
