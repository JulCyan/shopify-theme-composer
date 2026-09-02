use std::fs;
use std::path::{Path, PathBuf};

use shopify_theme_composer::backfill::dev_snapshot::DEV_SNAPSHOT_CANNOT_CLAIM;
use shopify_theme_composer::backfill::{BACKFILL_CANNOT_CLAIM, Report};
use shopify_theme_composer::deploy::runtime::{
    ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, Run, RunOptions, RunStatus,
    Sensitivity,
};
use shopify_theme_composer::deploy::source::{SourceProvenance, SourceState};

const SOURCE_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const REMOTE_UNREAD: &str = "Shopify remote state was not read back by this local run";
const SOURCE_UNAVAILABLE: &str =
    "source commit unavailable because the project root is not a Git worktree";
const SOURCE_DIRTY: &str = "source worktree was dirty when the runtime run began";
const SOURCE_DETACHED: &str = "source HEAD was detached when the runtime run began";

#[test]
fn product_reports_keep_fixed_local_claims_separate_from_runtime_provenance() {
    assert_eq!(
        BACKFILL_CANNOT_CLAIM,
        [
            "Backfill automation does not push or open a PR",
            "Backfill cursor is not advanced",
            "Deploy branch is not updated",
            "Live theme is not changed",
            "Remote theme changes outside the declared commit range are not processed",
            "all configured store rollouts have not been completed",
        ]
    );
    assert_eq!(
        DEV_SNAPSHOT_CANNOT_CLAIM,
        [
            "Shopify theme pull was not executed by this command",
            "Connected deploy branch is not updated",
            "Live theme is not changed",
            "PageFly/app-owned JSON is not automatically backfilled",
            "all configured store rollouts have not been completed",
        ]
    );

    let provenance = SourceProvenance::from_inspection(Ok(SourceState {
        commit: SOURCE_COMMIT.to_owned(),
        worktree_dirty: true,
        detached: true,
    }));
    assert_eq!(
        provenance.cannot_claim,
        [REMOTE_UNREAD, SOURCE_DIRTY, SOURCE_DETACHED]
    );
    for forbidden in [
        "Connector",
        "Preview",
        "Publish",
        "author",
        "email",
        "digest",
    ] {
        assert!(
            !BACKFILL_CANNOT_CLAIM
                .iter()
                .copied()
                .chain(DEV_SNAPSHOT_CANNOT_CLAIM.iter().copied())
                .chain(provenance.cannot_claim.iter().map(String::as_str))
                .any(|claim| claim.contains(forbidden)),
            "forbidden evidence claim leaked: {forbidden}"
        );
    }
}

#[test]
fn runtime_consumer_revalidates_terminal_identity_and_registered_report_bytes() {
    let project = project_fixture();
    let report = populated_report();
    let bytes = report_bytes(&report);
    let mut run = create_run(project.path(), "consumer", false);
    run.write_artifact("reports/backfill-plan.json", report_options(), &bytes)
        .expect("write registered backfill report");
    run.finish(
        RunStatus::Succeeded,
        vec![
            REMOTE_UNREAD.to_owned(),
            format!("  {REMOTE_UNREAD}  "),
            String::new(),
            SOURCE_DIRTY.to_owned(),
            SOURCE_DIRTY.to_owned(),
        ],
        None,
    )
    .expect("finish backfill runtime");

    let loaded = Run::load(project.path(), "backfill-plan", "alpha-store", "consumer")
        .expect("load backfill runtime");
    loaded
        .validate_manifest_parity()
        .expect("validate terminal manifest parity");
    loaded
        .validate_artifacts()
        .expect("validate registered report identity");
    assert_eq!(loaded.status(), "succeeded");
    assert!(!loaded.remote_write());
    let expected_claims = [REMOTE_UNREAD.to_owned(), SOURCE_DIRTY.to_owned()];
    assert_eq!(loaded.cannot_claim(), Some(expected_claims.as_slice()));
    assert_eq!(loaded.artifacts().len(), 1);
    assert_eq!(loaded.artifacts()[0].role(), "report");
    assert_eq!(
        loaded.artifacts()[0].evidence_eligibility(),
        "feature-evidence"
    );
    assert_eq!(
        usize::try_from(loaded.artifacts()[0].size_bytes()).expect("report size"),
        bytes.len()
    );

    fs::write(
        project
            .path()
            .join(".runtime/backfill-plan/alpha-store/consumer/reports/backfill-plan.json"),
        b"{}\n",
    )
    .expect("mutate report after runtime load");
    assert!(
        loaded.validate_artifacts().is_err(),
        "consumer accepted report hash/size drift"
    );
}

#[test]
fn source_unavailable_failure_keeps_raw_diagnostics_out_of_closed_evidence() {
    let project = project_fixture();
    let raw_sentinel = "untrusted-child-output-sentinel";
    let provenance = SourceProvenance::from_inspection(Err(raw_sentinel.to_owned()));
    assert_eq!(
        provenance.cannot_claim,
        [
            REMOTE_UNREAD,
            SOURCE_UNAVAILABLE,
            SOURCE_DIRTY,
            SOURCE_DETACHED,
        ]
    );

    let report = empty_report();
    let mut run = create_run(project.path(), "failed", false);
    run.write_artifact(
        "reports/backfill-plan.json",
        report_options(),
        &report_bytes(&report),
    )
    .expect("write zero product report");
    run.finish(
        RunStatus::Failed,
        provenance.cannot_claim,
        Some("safe local planning failure".to_owned()),
    )
    .expect("finish failed runtime");

    let manifest = fs::read_to_string(
        project
            .path()
            .join(".runtime/backfill-plan/alpha-store/failed/run-manifest.json"),
    )
    .expect("read failed runtime manifest");
    assert!(!manifest.contains(raw_sentinel));
    assert!(!manifest.contains("Connector"));
    assert!(!manifest.contains("Preview"));
    assert!(!manifest.contains("Publish"));
    let loaded = Run::load(project.path(), "backfill-plan", "alpha-store", "failed")
        .expect("load failed backfill runtime");
    loaded
        .validate_manifest_parity()
        .expect("failed manifest parity");
    loaded.validate_artifacts().expect("failed report identity");
    assert_eq!(loaded.status(), "failed");
    assert_eq!(loaded.error(), Some("safe local planning failure"));
    assert!(!loaded.remote_write());
}

fn create_run(project: &Path, run_id: &str, remote_write: bool) -> Run {
    Run::create(RunOptions {
        root: project.to_path_buf(),
        capability: "backfill-plan".to_owned(),
        store_id: "alpha-store".to_owned(),
        run_id: run_id.to_owned(),
        source_commit: SOURCE_COMMIT.to_owned(),
        source_worktree_dirty: false,
        source_detached: false,
        remote_write,
    })
    .expect("create backfill runtime")
}

fn report_options() -> ArtifactOptions {
    ArtifactOptions {
        role: ArtifactRole::Report,
        evidence_eligibility: EvidenceEligibility::FeatureEvidence,
        sensitivity: Sensitivity::Passed,
        content_type: ContentType::ApplicationJson,
    }
}

fn populated_report() -> Report {
    Report {
        stage: "Shopify Theme Composer local backfill plan".to_owned(),
        store: "alpha-store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_branch: "config/alpha-store".to_owned(),
        source_commit: SOURCE_COMMIT.to_owned(),
        cursor_ref: "cursor".to_owned(),
        cursor_commit: SOURCE_COMMIT.to_owned(),
        deploy_ref: "deploy".to_owned(),
        commit_range: "cursor..deploy".to_owned(),
        head_commit: SOURCE_COMMIT.to_owned(),
        apply: false,
        remote_write: false,
        accepted_paths: None,
        rejected_paths: None,
        semantic_diff_summary: None,
        path_provenance: Vec::new(),
        artifact_excluded_paths: Vec::new(),
        cannot_claim: BACKFILL_CANNOT_CLAIM.map(str::to_owned).to_vec(),
    }
}

fn empty_report() -> Report {
    Report {
        stage: String::new(),
        store: String::new(),
        shopify_store: String::new(),
        source_branch: String::new(),
        source_commit: String::new(),
        cursor_ref: String::new(),
        cursor_commit: String::new(),
        deploy_ref: String::new(),
        commit_range: String::new(),
        head_commit: String::new(),
        apply: false,
        remote_write: false,
        accepted_paths: None,
        rejected_paths: None,
        semantic_diff_summary: None,
        path_provenance: Vec::new(),
        artifact_excluded_paths: Vec::new(),
        cannot_claim: Vec::new(),
    }
}

fn report_bytes(report: &Report) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(report).expect("encode backfill report");
    bytes.push(b'\n');
    bytes
}

fn project_fixture() -> tempfile::TempDir {
    let temporary = tempfile::tempdir().expect("create evidence contract directory");
    copy_tree(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/minimal-project"),
        temporary.path(),
    );
    temporary
}

fn copy_tree(source: &Path, destination: &Path) {
    for entry in fs::read_dir(source).expect("read fixture directory") {
        let entry = entry.expect("read fixture entry");
        let target = destination.join(entry.file_name());
        if entry.file_type().expect("read fixture type").is_dir() {
            fs::create_dir(&target).expect("create fixture subdirectory");
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy fixture file");
        }
    }
}
