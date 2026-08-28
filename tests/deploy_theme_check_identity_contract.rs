use std::path::{Path, PathBuf};

use shopify_theme_composer::deploy::target::TargetProcessContext;
use shopify_theme_composer::deploy::theme_check::{
    ThemeCheckCliIdentity, ThemeCheckError, ThemeCheckIdentityRuntime,
    ThemeCheckIdentityWorkflowResult, ThemeCheckIdentityWorkflowRuntime, ThemeCheckProcessFailure,
    ThemeCheckProcessOutput, run_theme_check_identity_workflow_with_runtime,
    sample_theme_check_cli_identity_with_runtime,
};

#[derive(Default)]
struct IdentityRuntime {
    events: Vec<String>,
    version_output: ThemeCheckProcessOutput,
    fail_at: Option<&'static str>,
}

impl IdentityRuntime {
    fn stable() -> Self {
        Self {
            version_output: ThemeCheckProcessOutput::success(
                "\u{205f}3.99.0-synthetic\u{3000}\n".as_bytes().to_vec(),
            ),
            ..Self::default()
        }
    }

    fn fail(&self, point: &'static str) -> Result<(), ThemeCheckError> {
        if self.fail_at == Some(point) {
            Err(ThemeCheckError::new(
                point,
                format!("synthetic {point} failure"),
            ))
        } else {
            Ok(())
        }
    }
}

impl ThemeCheckIdentityRuntime for IdentityRuntime {
    fn look_path(&mut self, executable: &str) -> Result<PathBuf, ThemeCheckError> {
        self.events.push(format!("look-path:{executable}"));
        self.fail("look-path")?;
        Ok(PathBuf::from("/bin/shopify-link"))
    }

    fn eval_symlinks(&mut self, path: &Path) -> Result<PathBuf, ThemeCheckError> {
        self.events.push(format!("eval:{}", path.display()));
        self.fail("eval")?;
        Ok(PathBuf::from("/bin/shopify-real"))
    }

    fn read_executable(&mut self, path: &Path) -> Result<Vec<u8>, ThemeCheckError> {
        self.events.push(format!("read:{}", path.display()));
        self.fail("read")?;
        Ok(b"synthetic executable".to_vec())
    }

    fn run_version(
        &mut self,
        _context: &TargetProcessContext,
        project_root: &Path,
    ) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
        self.events
            .push(format!("version:{}", project_root.display()));
        self.fail("version-call")?;
        Ok(self.version_output.clone())
    }
}

#[test]
fn identity_is_lookpath_symlink_read_hash_then_literal_version_and_raw_is_redacted() {
    let mut runtime = IdentityRuntime::stable();
    let identity = sample_theme_check_cli_identity_with_runtime(
        &TargetProcessContext::background(),
        Path::new("/project"),
        &mut runtime,
    )
    .expect("identity sample");
    assert_eq!(
        runtime.events,
        [
            "look-path:shopify",
            "eval:/bin/shopify-link",
            "read:/bin/shopify-real",
            "version:/project",
        ]
    );
    assert_eq!(identity.executable_path, Path::new("/bin/shopify-real"));
    assert_eq!(
        identity.executable_sha256,
        "eb4ffe43c9edcf310dc3513998df4fa1700fc6570c6c46e32dd3af9e028fe720"
    );
    assert_eq!(identity.version_identity(), "captured-in-memory");
    let debug = format!("{identity:?}");
    assert!(!debug.contains("3.99.0-synthetic"));
    assert!(!debug.contains("804f3474"), "Debug must stay closed too");
}

#[test]
fn identity_failure_order_and_version_status_are_closed() {
    for (point, expected) in [
        ("look-path", vec!["look-path:shopify"]),
        ("eval", vec!["look-path:shopify", "eval:/bin/shopify-link"]),
        (
            "read",
            vec![
                "look-path:shopify",
                "eval:/bin/shopify-link",
                "read:/bin/shopify-real",
            ],
        ),
        (
            "version-call",
            vec![
                "look-path:shopify",
                "eval:/bin/shopify-link",
                "read:/bin/shopify-real",
                "version:/project",
            ],
        ),
    ] {
        let mut runtime = IdentityRuntime::stable();
        runtime.fail_at = Some(point);
        let error = sample_theme_check_cli_identity_with_runtime(
            &TargetProcessContext::background(),
            Path::new("/project"),
            &mut runtime,
        )
        .expect_err(point);
        assert_eq!(error.category(), point);
        assert_eq!(runtime.events, expected);
    }

    for (output, category, exit_code) in [
        (
            ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Start, false),
            "identity-version-process",
            None,
        ),
        (
            ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Exit(Some(23)), true),
            "identity-version-process",
            Some(23),
        ),
        (
            ThemeCheckProcessOutput::success("\u{205f}\u{3000}".as_bytes().to_vec()),
            "identity-version-empty",
            None,
        ),
    ] {
        let mut runtime = IdentityRuntime::stable();
        runtime.version_output = output;
        let error = sample_theme_check_cli_identity_with_runtime(
            &TargetProcessContext::background(),
            Path::new("/project"),
            &mut runtime,
        )
        .expect_err(category);
        assert_eq!(error.category(), category);
        assert_eq!(error.exit_code(), exit_code);
        assert!(!error.to_string().contains("3.99.0-synthetic"));
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CandidateRun {
    errors: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Baseline;

#[derive(Clone, Debug, Eq, PartialEq)]
struct BaselineRun;

struct WorkflowRuntime {
    events: Vec<&'static str>,
    candidate_errors: usize,
    fail_at: Option<&'static str>,
    before: ThemeCheckCliIdentity,
    after: ThemeCheckCliIdentity,
    samples: usize,
}

impl WorkflowRuntime {
    fn stable(candidate_errors: usize) -> Self {
        let identity = ThemeCheckCliIdentity::new(
            PathBuf::from("/synthetic/bin/shopify"),
            "a".repeat(64),
            b"3.99.0-synthetic".to_vec(),
        )
        .expect("synthetic identity");
        Self {
            events: Vec::new(),
            candidate_errors,
            fail_at: None,
            before: identity.clone(),
            after: identity,
            samples: 0,
        }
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
}

impl ThemeCheckIdentityWorkflowRuntime for WorkflowRuntime {
    type CandidateRun = CandidateRun;
    type Baseline = Baseline;
    type BaselineRun = BaselineRun;

    fn sample_identity(&mut self) -> Result<ThemeCheckCliIdentity, ThemeCheckError> {
        self.samples += 1;
        let label = if self.samples == 1 {
            "identity-before"
        } else {
            "identity-after"
        };
        self.events.push(label);
        self.checked(label)?;
        Ok(if self.samples == 1 {
            self.before.clone()
        } else {
            self.after.clone()
        })
    }

    fn run_candidate(&mut self) -> Result<Self::CandidateRun, ThemeCheckError> {
        self.events.push("candidate-run");
        self.checked("candidate-run")?;
        Ok(CandidateRun {
            errors: self.candidate_errors,
        })
    }

    fn candidate_error_count(&self, candidate: &Self::CandidateRun) -> usize {
        candidate.errors
    }

    fn prepare_baseline(&mut self) -> Result<Self::Baseline, ThemeCheckError> {
        self.events.push("baseline-prepare");
        self.checked("baseline-prepare")?;
        Ok(Baseline)
    }

    fn run_baseline(
        &mut self,
        _baseline: &mut Self::Baseline,
    ) -> Result<Self::BaselineRun, ThemeCheckError> {
        self.events.push("baseline-run");
        self.checked("baseline-run")?;
        Ok(BaselineRun)
    }

    fn verify_inputs_stable(&mut self) -> Result<(), ThemeCheckError> {
        self.events.push("input-stability");
        self.checked("input-stability")
    }
}

#[test]
fn after_identity_is_not_finally_and_only_runs_after_the_required_successful_runs() {
    let cases: &[(&str, usize, &[&str])] = &[
        ("candidate-run", 0, &["identity-before", "candidate-run"]),
        (
            "baseline-prepare",
            1,
            &["identity-before", "candidate-run", "baseline-prepare"],
        ),
        (
            "baseline-run",
            1,
            &[
                "identity-before",
                "candidate-run",
                "baseline-prepare",
                "baseline-run",
            ],
        ),
    ];
    for (point, candidate_errors, expected) in cases {
        let mut runtime = WorkflowRuntime::stable(*candidate_errors);
        runtime.fail_at = Some(point);
        let error = run_theme_check_identity_workflow_with_runtime(&mut runtime).expect_err(point);
        assert_eq!(error.category(), *point);
        assert_eq!(runtime.events, *expected, "{point}");
        assert_eq!(runtime.samples, 1, "{point}");
    }
}

#[test]
fn zero_error_and_ratchet_paths_sample_after_then_verify_stability() {
    let mut zero = WorkflowRuntime::stable(0);
    let result = run_theme_check_identity_workflow_with_runtime(&mut zero).expect("zero path");
    assert!(matches!(
        result,
        ThemeCheckIdentityWorkflowResult::AbsoluteZero { .. }
    ));
    assert_eq!(
        zero.events,
        [
            "identity-before",
            "candidate-run",
            "identity-after",
            "input-stability",
        ]
    );

    let mut ratchet = WorkflowRuntime::stable(3);
    let result =
        run_theme_check_identity_workflow_with_runtime(&mut ratchet).expect("ratchet path");
    assert!(matches!(
        result,
        ThemeCheckIdentityWorkflowResult::Ratchet { .. }
    ));
    assert_eq!(
        ratchet.events,
        [
            "identity-before",
            "candidate-run",
            "baseline-prepare",
            "baseline-run",
            "identity-after",
            "input-stability",
        ]
    );
}

#[test]
fn after_error_or_mismatch_never_reaches_input_stability() {
    let mut after_error = WorkflowRuntime::stable(0);
    after_error.fail_at = Some("identity-after");
    let error = run_theme_check_identity_workflow_with_runtime(&mut after_error)
        .expect_err("after failure");
    assert_eq!(error.category(), "identity-after");
    assert_eq!(
        error.to_string(),
        "Shopify CLI identity changed during Theme Check"
    );
    assert_eq!(error.exit_code(), None);
    assert_eq!(
        after_error.events,
        ["identity-before", "candidate-run", "identity-after"]
    );

    let mut mismatch = WorkflowRuntime::stable(1);
    mismatch.after = ThemeCheckCliIdentity::new(
        PathBuf::from("/synthetic/bin/shopify"),
        "b".repeat(64),
        b"3.99.0-synthetic".to_vec(),
    )
    .expect("drift identity");
    let error = run_theme_check_identity_workflow_with_runtime(&mut mismatch)
        .expect_err("identity mismatch");
    assert_eq!(error.category(), "identity-mismatch");
    assert_eq!(
        mismatch.events,
        [
            "identity-before",
            "candidate-run",
            "baseline-prepare",
            "baseline-run",
            "identity-after",
        ]
    );
}
