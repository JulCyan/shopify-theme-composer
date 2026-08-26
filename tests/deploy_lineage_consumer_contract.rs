use std::fs;
use std::path::Path;

use shopify_theme_composer::deploy::lineage::{
    DeployMerge, LineageArtifact, LineageConsumerOptions, LineageGovernanceBoundary,
    LineageOutcome, LineageReport, read_lineage_runtime_report, validate_lineage_report,
};
use shopify_theme_composer::deploy::orchestrate::DeployError;
use shopify_theme_composer::deploy::runtime::{
    ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, Run, RunOptions, RunStatus,
    Sensitivity,
};

const STORE: &str = "alpha-store";
const BRANCH: &str = "deploy/dev/alpha-store";
const EXPECTED_PARENT: &str = "1111111111111111111111111111111111111111";
const LINEAGE: &str = "2222222222222222222222222222222222222222";
const ARTIFACT: &str = "3333333333333333333333333333333333333333";
const ARTIFACT_PARENT: &str = "4444444444444444444444444444444444444444";
const SOURCE: &str = "5555555555555555555555555555555555555555";
const INTERMEDIATE: &str = "6666666666666666666666666666666666666666";
const TREE: &str = "7777777777777777777777777777777777777777";

#[derive(Default)]
struct FakeGovernance {
    calls: Vec<&'static str>,
    inspected: Option<DeployMerge>,
    parents: Vec<String>,
    history: Vec<String>,
}

impl LineageGovernanceBoundary for FakeGovernance {
    fn inspect_deploy_merge(
        &mut self,
        _root: &Path,
        _commit: &str,
    ) -> Result<Option<DeployMerge>, DeployError> {
        self.calls.push("inspect");
        Ok(self.inspected.clone())
    }

    fn commit_parents(&mut self, _root: &Path, _commit: &str) -> Result<Vec<String>, DeployError> {
        self.calls.push("parents");
        Ok(self.parents.clone())
    }

    fn first_parent_history(
        &mut self,
        _root: &Path,
        _head: &str,
    ) -> Result<Vec<String>, DeployError> {
        self.calls.push("history");
        Ok(self.history.clone())
    }
}

fn options(root: &Path) -> LineageConsumerOptions {
    LineageConsumerOptions {
        root: root.to_path_buf(),
        connected_root: root.join("connected"),
        store: STORE.to_owned(),
        run_id: "lineage-run".to_owned(),
        dist_root: root.join("dist/alpha-store"),
        expected_branch: BRANCH.to_owned(),
        expected_parent: EXPECTED_PARENT.to_owned(),
        readback_base: EXPECTED_PARENT.to_owned(),
        source_commit: SOURCE.to_owned(),
        artifact_root_sha256: "a".repeat(64),
    }
}

fn inspected(first_parent: &str) -> DeployMerge {
    DeployMerge {
        commit: LINEAGE.to_owned(),
        first_parent: first_parent.to_owned(),
        artifact: LineageArtifact {
            commit: ARTIFACT.to_owned(),
            parent: Some(ARTIFACT_PARENT.to_owned()),
            tree: TREE.to_owned(),
            store: STORE.to_owned(),
            source: SOURCE.to_owned(),
            root_sha256: "a".repeat(64),
        },
        store: STORE.to_owned(),
        branch: BRANCH.to_owned(),
        source: SOURCE.to_owned(),
        bootstrap: false,
    }
}

fn report(root: &Path, outcome: LineageOutcome) -> LineageReport {
    let deploy_commit = match outcome {
        LineageOutcome::Merged => LINEAGE,
        LineageOutcome::Reused => EXPECTED_PARENT,
    };
    LineageReport {
        stage: "synthetic evidence-only stage".to_owned(),
        store: STORE.to_owned(),
        dist_root: root.join("dist/alpha-store").to_string_lossy().into_owned(),
        connected_root: "synthetic evidence-only connected root".to_owned(),
        expected_branch: "synthetic evidence-only expected branch".to_owned(),
        current_branch: BRANCH.to_owned(),
        parent_commit: EXPECTED_PARENT.to_owned(),
        readback_base: EXPECTED_PARENT.to_owned(),
        artifact_commit: Some(ARTIFACT.to_owned()),
        artifact_root_sha256: "a".repeat(64),
        source_commit: SOURCE.to_owned(),
        outcome: Some(outcome),
        lineage_commit: Some(LINEAGE.to_owned()),
        deploy_commit: Some(deploy_commit.to_owned()),
        merge_command: Some(vec!["synthetic evidence-only command".to_owned()]),
        conflict_paths: Some(vec!["synthetic evidence-only conflict".to_owned()]),
        conflict_paths_withheld: Some(true),
        readback_paths: Some(vec![
            "sections/z.liquid".to_owned(),
            "layout/theme.liquid".to_owned(),
            "sections/z.liquid".to_owned(),
        ]),
        readback_paths_withheld: Some(false),
        continue_command: Some(vec!["synthetic evidence-only continue".to_owned()]),
        abort_command: Some(vec!["synthetic evidence-only abort".to_owned()]),
        remote_write: false,
        cannot_claim: Some(vec!["synthetic evidence-only limitation".to_owned()]),
        error: Some("synthetic evidence-only error".to_owned()),
    }
}

fn merged_boundary() -> FakeGovernance {
    FakeGovernance {
        inspected: Some(inspected(EXPECTED_PARENT)),
        parents: vec![EXPECTED_PARENT.to_owned(), ARTIFACT.to_owned()],
        ..FakeGovernance::default()
    }
}

#[test]
fn merged_consumer_rebinds_governed_commits_but_preserves_payload_readback_order() {
    let fixture = tempfile::tempdir().expect("create consumer fixture");
    let report = report(fixture.path(), LineageOutcome::Merged);
    let mut boundary = merged_boundary();
    let consumed = validate_lineage_report(&options(fixture.path()), report, &mut boundary)
        .expect("consume governed merged lineage");
    assert_eq!(boundary.calls, ["inspect", "parents"]);
    assert_eq!(
        consumed.readback_paths,
        Some(vec![
            "sections/z.liquid".to_owned(),
            "layout/theme.liquid".to_owned(),
            "sections/z.liquid".to_owned(),
        ])
    );
    assert_eq!(consumed.stage, "synthetic evidence-only stage");
    assert_eq!(
        consumed.expected_branch,
        "synthetic evidence-only expected branch"
    );
}

#[test]
fn reused_consumer_requires_first_parent_membership_without_merge_base_approximation() {
    let fixture = tempfile::tempdir().expect("create reused fixture");
    let reused_report = report(fixture.path(), LineageOutcome::Reused);
    let mut boundary = FakeGovernance {
        inspected: Some(inspected(ARTIFACT_PARENT)),
        parents: vec![ARTIFACT_PARENT.to_owned(), ARTIFACT.to_owned()],
        history: vec![
            EXPECTED_PARENT.to_owned(),
            INTERMEDIATE.to_owned(),
            LINEAGE.to_owned(),
        ],
        ..FakeGovernance::default()
    };
    validate_lineage_report(&options(fixture.path()), reused_report, &mut boundary)
        .expect("consume governed reused lineage");
    assert_eq!(boundary.calls, ["inspect", "parents", "history"]);

    boundary.calls.clear();
    boundary.history = vec![EXPECTED_PARENT.to_owned(), INTERMEDIATE.to_owned()];
    let error = validate_lineage_report(
        &options(fixture.path()),
        report(fixture.path(), LineageOutcome::Reused),
        &mut boundary,
    )
    .expect_err("reused lineage must be in first-parent history");
    assert!(error.to_string().contains("first-parent"));
    assert_eq!(boundary.calls, ["inspect", "parents", "history"]);
}

#[test]
fn authoritative_drift_and_unsafe_readback_fail_while_evidence_only_fields_do_not_gate() {
    let fixture = tempfile::tempdir().expect("create authority fixture");
    let base = report(fixture.path(), LineageOutcome::Merged);

    type ReportMutation = (&'static str, Box<dyn Fn(&mut LineageReport)>);
    let mutations: Vec<ReportMutation> = vec![
        (
            "store",
            Box::new(|value| value.store = "beta-store".to_owned()),
        ),
        (
            "dist",
            Box::new(|value| value.dist_root = "/synthetic/other".to_owned()),
        ),
        (
            "branch",
            Box::new(|value| value.current_branch = "other".to_owned()),
        ),
        ("remote", Box::new(|value| value.remote_write = true)),
        (
            "root",
            Box::new(|value| value.artifact_root_sha256 = "b".repeat(64)),
        ),
        (
            "parent",
            Box::new(|value| value.parent_commit = INTERMEDIATE.to_owned()),
        ),
        (
            "readback",
            Box::new(|value| value.readback_base = INTERMEDIATE.to_owned()),
        ),
        (
            "source",
            Box::new(|value| value.source_commit = INTERMEDIATE.to_owned()),
        ),
        (
            "artifact",
            Box::new(|value| value.artifact_commit = Some(INTERMEDIATE.to_owned())),
        ),
        (
            "deploy",
            Box::new(|value| value.deploy_commit = Some(INTERMEDIATE.to_owned())),
        ),
    ];
    for (label, mutate) in mutations {
        let mut changed = base.clone();
        mutate(&mut changed);
        let mut boundary = merged_boundary();
        assert!(
            validate_lineage_report(&options(fixture.path()), changed, &mut boundary).is_err(),
            "{label} drift must fail"
        );
    }

    for (paths, withheld) in [
        (Vec::new(), false),
        (vec!["../unsafe".to_owned()], false),
        (vec!["layout/theme.liquid".to_owned()], true),
    ] {
        let mut changed = base.clone();
        changed.readback_paths = Some(paths);
        changed.readback_paths_withheld = Some(withheld);
        let mut boundary = merged_boundary();
        assert!(validate_lineage_report(&options(fixture.path()), changed, &mut boundary).is_err());
        assert_eq!(boundary.calls, ["inspect", "parents"]);
    }
}

#[test]
fn runtime_reader_requires_terminal_clean_attached_registered_report_and_rehashes_bytes() {
    let fixture = tempfile::tempdir().expect("create runtime reader fixture");
    write_registry(fixture.path());
    let mut run = Run::create(RunOptions {
        root: fixture.path().to_path_buf(),
        capability: "deploy-lineage".to_owned(),
        store_id: STORE.to_owned(),
        run_id: "lineage-run".to_owned(),
        source_commit: SOURCE.to_owned(),
        source_worktree_dirty: false,
        source_detached: false,
        remote_write: false,
    })
    .expect("create lineage runtime");
    let body = serde_json::to_vec_pretty(&report(fixture.path(), LineageOutcome::Merged))
        .expect("encode lineage report");
    run.write_artifact(
        "reports/deploy-lineage.json",
        ArtifactOptions {
            role: ArtifactRole::Report,
            evidence_eligibility: EvidenceEligibility::FeatureEvidence,
            sensitivity: Sensitivity::Passed,
            content_type: ContentType::ApplicationJson,
        },
        &body,
    )
    .expect("write lineage report");
    run.finish(RunStatus::Succeeded, Vec::new(), None)
        .expect("finish lineage runtime");

    let loaded = read_lineage_runtime_report(fixture.path(), STORE, "lineage-run")
        .expect("load registered lineage report");
    assert_eq!(loaded.store, STORE);

    fs::write(run.path().join("reports/deploy-lineage.json"), b"{}").expect("drift report bytes");
    assert!(read_lineage_runtime_report(fixture.path(), STORE, "lineage-run").is_err());
}

fn write_registry(root: &Path) {
    fs::write(
        root.join("stores-config.yaml"),
        "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/theme\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n",
    )
    .expect("write neutral registry");
}
