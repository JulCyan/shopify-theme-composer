use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use shopify_theme_composer::composition::tree::{FrozenFile, FrozenTree, root_hash};
use shopify_theme_composer::deploy::lineage::LineageOutcome;
use shopify_theme_composer::deploy::plan::{Plan, Step, StepId, ThemeCheckMode};
use shopify_theme_composer::deploy::push::PushProcessContext;
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target, TargetProcessContext,
};
use shopify_theme_composer::deploy::theme_check::{
    FrozenThemeCheckInputs, THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM,
    THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM, THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM,
    THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM, ThemeCheckBaselineInput,
    ThemeCheckCandidateAuthority, ThemeCheckCandidateInput, ThemeCheckCandidateSource,
    ThemeCheckCliIdentity, ThemeCheckConfigSource, ThemeCheckError, ThemeCheckProcessFailure,
    ThemeCheckRunError, ThemeCheckRunResult, ThemeCheckSnapshot, ThemeCheckTextSummary,
    ThemeCheckWorkflowRuntime, parse_theme_check_snapshot, run_theme_check_workflow_with_runtime,
};

const DEPLOY_REF: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DEPLOY_COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const LINEAGE_COMMIT: &str = "cccccccccccccccccccccccccccccccccccccccc";
const ARTIFACT_COMMIT: &str = "dddddddddddddddddddddddddddddddddddddddd";

fn file(body: &[u8]) -> FrozenFile {
    FrozenFile {
        path: "sections/main.liquid".to_owned(),
        bytes: body.to_vec(),
        mode: 0o100644,
    }
}

fn tree(body: &[u8]) -> FrozenTree {
    let files = vec![file(body)];
    FrozenTree {
        root_sha256: Some(root_hash(&files).expect("fixture root")),
        files,
    }
}

fn parsed_snapshot(files: &[FrozenFile], errors: i64) -> ThemeCheckSnapshot {
    let inspection = FrozenTree {
        root_sha256: Some(root_hash(files).expect("snapshot root")),
        files: files.to_vec(),
    };
    let body = if errors == 0 {
        b"[]".to_vec()
    } else {
        serde_json::to_vec(&serde_json::json!([{
            "path": "sections/main.liquid",
            "offenses": [{
                "check": "SyntheticRule",
                "severity": "error",
                "start_row": 1,
                "start_column": 2,
                "end_row": 1,
                "end_column": 3,
                "message": "synthetic failure"
            }],
            "errorCount": 1,
            "warningCount": 0,
            "infoCount": 0
        }]))
        .expect("snapshot JSON")
    };
    parse_theme_check_snapshot(&body, Path::new("/synthetic/frozen/theme"), &inspection)
        .expect("parsed snapshot")
}

fn completed_run(
    files: &[FrozenFile],
    errors: i64,
) -> ThemeCheckRunResult<ThemeCheckTextSummary, ThemeCheckSnapshot> {
    ThemeCheckRunResult {
        text_summary: ThemeCheckTextSummary {
            inspected_files: 1,
            offense_files: i64::from(errors != 0),
            errors,
            warnings: 0,
            infos: 0,
        },
        json_snapshot: parsed_snapshot(files, errors),
        text_failure: (errors != 0).then_some(ThemeCheckProcessFailure::Exit(Some(1))),
        json_failure: (errors != 0).then_some(ThemeCheckProcessFailure::Exit(Some(1))),
        json_child_started: true,
    }
}

fn plan(mode: ThemeCheckMode) -> Plan {
    let requested = RequestedTarget {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: "main".to_owned(),
        expected_name: String::new(),
        target_theme_id: "42".to_owned(),
        target_theme_name: String::new(),
        expected_role: String::new(),
        expected_connected_branch: "deploy/main/store/default".to_owned(),
    };
    Plan {
        project_root: PathBuf::from("/synthetic/project"),
        store: "alpha-store".to_owned(),
        source_class: "main".to_owned(),
        feature_slug: "default".to_owned(),
        feature_slug_source: "default-feature-slug".to_owned(),
        source_branch_gate: None,
        deploy_branch: "deploy/main/store/default".to_owned(),
        dist_root: "/synthetic/project/dist/alpha-store".to_owned(),
        connected_root: "/synthetic/connected".to_owned(),
        connected_origin: Vec::new(),
        connected_push_urls: Vec::new(),
        theme_check_mode: mode,
        theme_check_config_path: "/synthetic/project/config/theme-check.deploy.yml".to_owned(),
        requested_target: requested.clone(),
        target_resolution: Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: false,
            summary: "synthetic target".to_owned(),
            error: None,
        },
        target: Some(Target {
            store: requested.store.clone(),
            store_label: requested.store_label.clone(),
            shopify_store: requested.shopify_store.clone(),
            theme_id: "42".to_owned(),
            theme_name: "Synthetic Theme".to_owned(),
            expected_name: String::new(),
            role: "unpublished".to_owned(),
            connected_branch: requested.expected_connected_branch,
            binding_matched: false,
            preview_url: String::new(),
            editor_url: String::new(),
        }),
        binding_matched: false,
        readback_paths: Vec::new(),
        steps: vec![Step {
            id: StepId::ThemeCheck,
            command: vec![
                "shopify".to_owned(),
                "theme".to_owned(),
                "check".to_owned(),
                "--path".to_owned(),
                "/synthetic/project/dist/alpha-store".to_owned(),
                "--config".to_owned(),
                "/synthetic/project/config/theme-check.deploy.yml".to_owned(),
                "--fail-level".to_owned(),
                "error".to_owned(),
                "--no-color".to_owned(),
                "--output".to_owned(),
                "text".to_owned(),
            ],
            remote_write: false,
            required: true,
            summary: "planned Theme Check".to_owned(),
            status: None,
            evidence: None,
        }],
        remote_write: true,
        requires_confirm: true,
        live_write: false,
        publish_invoked: false,
        cannot_claim: Vec::new(),
        deploy_ref: DEPLOY_REF.to_owned(),
        remote_deploy_ref: DEPLOY_REF.to_owned(),
        connected_head_before: DEPLOY_REF.to_owned(),
        run_id: "theme-check-workflow".to_owned(),
    }
}

fn authority() -> ThemeCheckCandidateAuthority {
    ThemeCheckCandidateAuthority::GovernedDeployCommit {
        deploy_commit: DEPLOY_COMMIT.to_owned(),
        lineage_commit: LINEAGE_COMMIT.to_owned(),
        artifact_commit: ARTIFACT_COMMIT.to_owned(),
        outcome: LineageOutcome::Merged,
        context: PushProcessContext::background(),
    }
}

struct SnapshotGuard {
    label: &'static str,
    events: Rc<RefCell<Vec<String>>>,
    cleanup_fails: bool,
}

impl Drop for SnapshotGuard {
    fn drop(&mut self) {
        self.events.borrow_mut().push(format!(
            "cleanup:{}:{}",
            self.label,
            if self.cleanup_fails { "error" } else { "ok" }
        ));
    }
}

struct FakeWorkflowRuntime {
    events: Rc<RefCell<Vec<String>>>,
    candidate: FrozenTree,
    baseline: FrozenTree,
    candidate_run: ThemeCheckRunResult<ThemeCheckTextSummary, ThemeCheckSnapshot>,
    baseline_run: ThemeCheckRunResult<ThemeCheckTextSummary, ThemeCheckSnapshot>,
    fail_at: Option<&'static str>,
    identity_mismatch: bool,
    cleanup_fails: bool,
    identity_samples: usize,
    snapshot_created: bool,
    config_read_attempted: bool,
    identity_attempted: bool,
    json_started: bool,
    observed_authority: Option<ThemeCheckCandidateAuthority>,
}

impl FakeWorkflowRuntime {
    fn new(candidate_errors: i64, baseline_errors: i64) -> Self {
        let candidate = tree(b"candidate");
        let baseline = if candidate_errors == baseline_errors {
            candidate.clone()
        } else {
            tree(b"baseline")
        };
        Self {
            events: Rc::new(RefCell::new(Vec::new())),
            candidate_run: completed_run(&candidate.files, candidate_errors),
            baseline_run: completed_run(&baseline.files, baseline_errors),
            candidate,
            baseline,
            fail_at: None,
            identity_mismatch: false,
            cleanup_fails: false,
            identity_samples: 0,
            snapshot_created: false,
            config_read_attempted: false,
            identity_attempted: false,
            json_started: false,
            observed_authority: None,
        }
    }

    fn event(&self, value: impl Into<String>) {
        self.events.borrow_mut().push(value.into());
    }

    fn checked(&self, point: &'static str) -> Result<(), ThemeCheckError> {
        if self.fail_at == Some(point) {
            Err(ThemeCheckError::new(
                point,
                format!("synthetic {point} failure"),
            ))
        } else {
            Ok(())
        }
    }

    fn event_values(&self) -> Vec<String> {
        self.events.borrow().clone()
    }
}

impl ThemeCheckWorkflowRuntime for FakeWorkflowRuntime {
    type Snapshot = SnapshotGuard;

    fn freeze_inputs(
        &mut self,
        _plan: &Plan,
        _command: &[String],
        authority: &ThemeCheckCandidateAuthority,
    ) -> Result<FrozenThemeCheckInputs, ThemeCheckError> {
        self.event("freeze-inputs");
        self.checked("freeze-inputs")?;
        self.config_read_attempted = true;
        self.observed_authority = Some(authority.clone());
        Ok(FrozenThemeCheckInputs {
            candidate: ThemeCheckCandidateInput {
                files: self.candidate.files.clone(),
                root_sha256: self.candidate.root_sha256.clone().expect("candidate root"),
                commit: DEPLOY_COMMIT.to_owned(),
                source: ThemeCheckCandidateSource::GovernedDeployCommit,
            },
            config_path: PathBuf::from("/synthetic/project/config/theme-check.deploy.yml"),
            config_bytes: b"root: .\n".to_vec(),
            config_sha256: "e".repeat(64),
            config_source: ThemeCheckConfigSource::SourceCommit,
            config_source_commit: Some("f".repeat(40)),
        })
    }

    fn freeze_snapshot(
        &mut self,
        label: &'static str,
        _files: &[FrozenFile],
        _config: &[u8],
    ) -> Result<Self::Snapshot, ThemeCheckError> {
        self.event(format!("freeze-snapshot:{label}"));
        self.checked(match label {
            "candidate" => "freeze-candidate",
            "baseline" => "freeze-baseline-snapshot",
            _ => "freeze-unknown",
        })?;
        self.snapshot_created = true;
        Ok(SnapshotGuard {
            label,
            events: Rc::clone(&self.events),
            cleanup_fails: self.cleanup_fails,
        })
    }

    fn validate_snapshot_identity(
        &mut self,
        label: &'static str,
        _snapshot: &Self::Snapshot,
        _root_sha256: &str,
        _config_sha256: &str,
    ) -> Result<(), ThemeCheckError> {
        self.event(format!("validate-snapshot:{label}"));
        self.checked(match label {
            "candidate" => "validate-candidate",
            "baseline" => "validate-baseline",
            _ => "validate-unknown",
        })
    }

    fn sample_identity(
        &mut self,
        _context: &TargetProcessContext,
        _project_root: &Path,
    ) -> Result<ThemeCheckCliIdentity, ThemeCheckError> {
        self.identity_samples += 1;
        self.identity_attempted = true;
        let point = if self.identity_samples == 1 {
            "identity-before"
        } else {
            "identity-after"
        };
        self.event(point);
        self.checked(point)?;
        let digest = if self.identity_mismatch && self.identity_samples > 1 {
            "2".repeat(64)
        } else {
            "1".repeat(64)
        };
        ThemeCheckCliIdentity::new(
            PathBuf::from("/synthetic/bin/shopify"),
            digest,
            b"3.99.0-synthetic".to_vec(),
        )
    }

    fn run_snapshot(
        &mut self,
        label: &'static str,
        _context: &TargetProcessContext,
        _project_root: &Path,
        _canonical_command: &[String],
        _snapshot: &mut Self::Snapshot,
        _plan: &Plan,
    ) -> Result<ThemeCheckRunResult<ThemeCheckTextSummary, ThemeCheckSnapshot>, ThemeCheckRunError>
    {
        self.event(format!("run:{label}"));
        let point = if label == "candidate" {
            "run-candidate"
        } else {
            "run-baseline"
        };
        if let Err(error) = self.checked(point) {
            return Err(ThemeCheckRunError {
                error,
                json_child_started: false,
            });
        }
        self.json_started = true;
        Ok(if label == "candidate" {
            self.candidate_run.clone()
        } else {
            self.baseline_run.clone()
        })
    }

    fn freeze_baseline(
        &mut self,
        _plan: &Plan,
        _context: &PushProcessContext,
    ) -> Result<ThemeCheckBaselineInput, ThemeCheckError> {
        self.event("freeze-baseline");
        self.checked("freeze-baseline")?;
        Ok(ThemeCheckBaselineInput {
            files: self.baseline.files.clone(),
            root_sha256: self.baseline.root_sha256.clone().expect("baseline root"),
            commit: DEPLOY_REF.to_owned(),
        })
    }

    fn verify_inputs_stable(
        &mut self,
        _plan: &Plan,
        _authority: &ThemeCheckCandidateAuthority,
        _frozen: &FrozenThemeCheckInputs,
    ) -> Result<(), ThemeCheckError> {
        self.event("verify-stable");
        self.checked("verify-stable")
    }

    fn cannot_claim(&self) -> Vec<&'static str> {
        let mut claims = Vec::new();
        if self.config_read_attempted {
            claims.push(THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM);
        }
        if self.identity_attempted {
            claims.push(THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM);
        }
        if self.snapshot_created {
            claims.push(THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM);
        }
        if self.json_started {
            claims.push(THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM);
        }
        claims
    }
}

fn run(
    runtime: &mut FakeWorkflowRuntime,
    mode: ThemeCheckMode,
) -> shopify_theme_composer::deploy::theme_check::ThemeCheckWorkflowOutcome {
    let plan = plan(mode);
    run_theme_check_workflow_with_runtime(
        &plan,
        &plan.steps[0].command,
        &authority(),
        &TargetProcessContext::background(),
        &PushProcessContext::background(),
        runtime,
    )
}

#[test]
fn zero_error_path_samples_after_then_stability_and_always_cleans_candidate() {
    let mut runtime = FakeWorkflowRuntime::new(0, 0);
    let outcome = run(&mut runtime, ThemeCheckMode::Pre);

    assert!(outcome.error.is_none(), "{:#?}", outcome.error);
    assert_eq!(
        runtime.event_values(),
        [
            "freeze-inputs",
            "freeze-snapshot:candidate",
            "validate-snapshot:candidate",
            "identity-before",
            "run:candidate",
            "identity-after",
            "verify-stable",
            "cleanup:candidate:ok",
        ]
    );
    assert_eq!(
        outcome.cannot_claim,
        [
            THEME_CHECK_CONFIG_FILESYSTEM_CANNOT_CLAIM,
            THEME_CHECK_EXECUTABLE_IDENTITY_CANNOT_CLAIM,
            THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM,
            THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM,
        ]
    );
    let evidence = outcome.evidence.expect("absolute-zero evidence");
    assert_eq!(evidence["policy"], "absolute-zero-errors");
    assert_eq!(evidence["candidate_source"], "governed_deploy_commit");
    assert_eq!(evidence["candidate_commit"], DEPLOY_COMMIT);
    assert_eq!(evidence["candidate_text_status"], "parsed");
    assert_eq!(evidence["candidate_json_status"], "parsed");
    assert_eq!(
        evidence["shopify_cli_identity"]["version_identity"],
        "matched"
    );
    let object = evidence.as_object().expect("closed object");
    assert_eq!(object.len(), 11);
    for forbidden in [
        "3.99.0-synthetic",
        "SyntheticRule",
        "synthetic failure",
        "text_sha256",
        "json_sha256",
    ] {
        assert!(!evidence.to_string().contains(forbidden));
    }
}

#[test]
fn ratchet_path_keeps_baseline_until_after_stability_then_cleans_lifo() {
    let mut runtime = FakeWorkflowRuntime::new(1, 1);
    let outcome = run(&mut runtime, ThemeCheckMode::Pre);

    assert!(outcome.error.is_none(), "{:#?}", outcome.error);
    assert_eq!(
        runtime.event_values(),
        [
            "freeze-inputs",
            "freeze-snapshot:candidate",
            "validate-snapshot:candidate",
            "identity-before",
            "run:candidate",
            "freeze-baseline",
            "freeze-snapshot:baseline",
            "validate-snapshot:baseline",
            "run:baseline",
            "identity-after",
            "verify-stable",
            "cleanup:baseline:ok",
            "cleanup:candidate:ok",
        ]
    );
    let evidence = outcome.evidence.expect("ratchet evidence");
    assert_eq!(evidence["policy"], "frozen-deploy-changed-file-ratchet-v1");
    assert_eq!(evidence["baseline_commit"], DEPLOY_REF);
    assert_eq!(evidence["candidate_errors"], 1);
    assert_eq!(evidence["baseline_errors"], 1);
    for field in [
        "changed_files",
        "removed_files",
        "unchanged_mismatch_files",
        "blocking_errors",
    ] {
        assert!(
            evidence[field].is_null(),
            "source nil slice must stay JSON null for {field}"
        );
    }
    assert_eq!(evidence.as_object().expect("closed object").len(), 27);
}

#[test]
fn after_identity_is_conditional_and_cleanup_covers_every_created_snapshot() {
    for (failure, expected_suffix) in [
        (
            "validate-candidate",
            vec!["validate-snapshot:candidate", "cleanup:candidate:ok"],
        ),
        (
            "identity-before",
            vec!["identity-before", "cleanup:candidate:ok"],
        ),
        (
            "run-candidate",
            vec!["run:candidate", "cleanup:candidate:ok"],
        ),
        (
            "freeze-baseline",
            vec!["freeze-baseline", "cleanup:candidate:ok"],
        ),
        (
            "run-baseline",
            vec![
                "run:baseline",
                "cleanup:baseline:ok",
                "cleanup:candidate:ok",
            ],
        ),
    ] {
        let mut runtime = FakeWorkflowRuntime::new(1, 1);
        runtime.fail_at = Some(failure);
        let outcome = run(&mut runtime, ThemeCheckMode::Pre);
        assert!(outcome.error.is_some(), "{failure}");
        let events = runtime.event_values();
        assert!(!events.iter().any(|event| event == "identity-after"));
        assert!(
            events.ends_with(
                &expected_suffix
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            )
        );
    }

    let mut after = FakeWorkflowRuntime::new(0, 0);
    after.fail_at = Some("identity-after");
    let outcome = run(&mut after, ThemeCheckMode::Pre);
    assert!(outcome.error.is_some());
    assert!(
        !after
            .event_values()
            .iter()
            .any(|event| event == "verify-stable")
    );

    let mut drift = FakeWorkflowRuntime::new(0, 0);
    drift.fail_at = Some("verify-stable");
    let outcome = run(&mut drift, ThemeCheckMode::Pre);
    assert!(outcome.error.is_some());
    assert_eq!(
        drift
            .event_values()
            .iter()
            .filter(|event| event.as_str() == "identity-after")
            .count(),
        1
    );
}

#[test]
fn post_uses_the_exact_governed_deploy_commit_and_never_falls_back_to_dist() {
    let mut runtime = FakeWorkflowRuntime::new(0, 0);
    let outcome = run(&mut runtime, ThemeCheckMode::Post);

    assert!(outcome.error.is_none());
    let Some(ThemeCheckCandidateAuthority::GovernedDeployCommit {
        deploy_commit,
        lineage_commit,
        artifact_commit,
        outcome: lineage_outcome,
        ..
    }) = runtime.observed_authority
    else {
        panic!("post must select the governed deploy commit authority");
    };
    assert_eq!(deploy_commit, DEPLOY_COMMIT);
    assert_eq!(lineage_commit, LINEAGE_COMMIT);
    assert_eq!(artifact_commit, ARTIFACT_COMMIT);
    assert_eq!(lineage_outcome, LineageOutcome::Merged);
    let evidence = outcome.evidence.expect("post evidence");
    assert_eq!(evidence["candidate_source"], "governed_deploy_commit");
    assert_eq!(evidence["candidate_commit"], DEPLOY_COMMIT);
}

#[test]
fn cleanup_errors_never_replace_the_ratchet_result_or_remove_the_limitation() {
    for candidate_errors in [0, 1] {
        let mut runtime = FakeWorkflowRuntime::new(candidate_errors, candidate_errors);
        runtime.cleanup_fails = true;
        let outcome = run(&mut runtime, ThemeCheckMode::Pre);

        assert!(outcome.error.is_none(), "cleanup changed the original pass");
        assert!(
            outcome
                .cannot_claim
                .contains(&THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM)
        );
        assert!(
            runtime
                .event_values()
                .iter()
                .any(|event| event.starts_with("cleanup:") && event.ends_with(":error"))
        );
    }

    let mut clean = FakeWorkflowRuntime::new(0, 0);
    let outcome = run(&mut clean, ThemeCheckMode::Pre);
    assert!(outcome.error.is_none());
    assert!(
        outcome
            .cannot_claim
            .contains(&THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM),
        "successful best-effort cleanup still has no observable proof"
    );

    let mut failing = FakeWorkflowRuntime::new(1, 0);
    failing.cleanup_fails = true;
    let outcome = run(&mut failing, ThemeCheckMode::Pre);
    assert_eq!(
        outcome.error.expect("original ratchet failure").category(),
        "ratchet"
    );
    assert!(
        outcome
            .cannot_claim
            .contains(&THEME_CHECK_SNAPSHOT_CLEANUP_CANNOT_CLAIM)
    );
}

#[test]
fn changed_file_error_returns_only_the_safe_ratchet_projection() {
    let mut runtime = FakeWorkflowRuntime::new(1, 0);
    let outcome = run(&mut runtime, ThemeCheckMode::Pre);

    let error = outcome.error.expect("ratchet failure");
    assert_eq!(error.category(), "ratchet");
    let evidence = outcome.evidence.expect("safe partial evidence");
    assert_eq!(
        evidence["blocking_errors"][0]["path"],
        "sections/main.liquid"
    );
    assert!(evidence["blocking_errors"][0].get("check").is_none());
    assert!(evidence["blocking_errors"][0].get("message").is_none());
    assert!(!error.to_string().contains("SyntheticRule"));
    assert!(!error.to_string().contains("synthetic failure"));
    assert!(runtime.event_values().ends_with(&[
        "cleanup:baseline:ok".to_owned(),
        "cleanup:candidate:ok".to_owned(),
    ]));
}
