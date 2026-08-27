use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use shopify_theme_composer::deploy::lineage::LineageOutcome;
use shopify_theme_composer::deploy::push::{
    PushGitEnvironment, PushGitFamily, PushGitOutput, PushProcessContext, PushProcessError,
};
use shopify_theme_composer::deploy::readback::{
    FrozenDeployBindingOptions, GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM, GovernedGitContextMode,
    GovernedGitKind, GovernedReadbackGitCall, GovernedReadbackGitRunner, GovernedReadbackOptions,
    SPECIAL_FILE_CANNOT_CLAIM, SystemGovernedReadbackGitRunner, TEMP_CLEANUP_CANNOT_CLAIM,
    freeze_governed_readback_with_runner, git_commit_path_bytes_if_exists_with_runner,
    readback_deletion_has_boundary_evidence_with_runner,
    validate_frozen_deploy_binding_with_runner,
};

const DEPLOY: &str = "1111111111111111111111111111111111111111";
const BASE: &str = "2222222222222222222222222222222222222222";
const LINEAGE_PARENT: &str = "3333333333333333333333333333333333333333";
const LINEAGE: &str = "4444444444444444444444444444444444444444";
const ARTIFACT_PARENT: &str = "5555555555555555555555555555555555555555";
const ARTIFACT: &str = "6666666666666666666666666666666666666666";
const OID: &str = "7777777777777777777777777777777777777777";

#[derive(Default)]
struct FakeGitRunner {
    calls: Vec<GovernedReadbackGitCall>,
    outputs: VecDeque<PushGitOutput>,
}

impl FakeGitRunner {
    fn from_outputs(outputs: impl IntoIterator<Item = PushGitOutput>) -> Self {
        Self {
            calls: Vec::new(),
            outputs: outputs.into_iter().collect(),
        }
    }
}

impl GovernedReadbackGitRunner for FakeGitRunner {
    fn run(&mut self, call: GovernedReadbackGitCall) -> PushGitOutput {
        self.calls.push(call);
        self.outputs.pop_front().expect("fake governed Git output")
    }
}

fn options() -> GovernedReadbackOptions {
    GovernedReadbackOptions {
        connected_root: PathBuf::from("/synthetic/connected"),
        deploy_commit: DEPLOY.to_owned(),
        readback_base: BASE.to_owned(),
        deploy_ref: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
        lineage_commit: LINEAGE.to_owned(),
        artifact_commit: ARTIFACT.to_owned(),
        context: PushProcessContext::background(),
    }
}

fn success(output: impl Into<Vec<u8>>) -> PushGitOutput {
    PushGitOutput::success(output)
}

fn missing() -> PushGitOutput {
    success(Vec::new())
}

fn tree(mode: &str, kind: &str, oid: &str, path: &str) -> PushGitOutput {
    success(format!("{mode} {kind} {oid}\t{path}\0").into_bytes())
}

fn parents(values: &[&str]) -> PushGitOutput {
    success(format!("{}\n", values.join(" ")).into_bytes())
}

fn arguments(call: &GovernedReadbackGitCall) -> Vec<String> {
    call.arguments
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect()
}

fn assert_unbounded_blob_policy(call: &GovernedReadbackGitCall, kind: GovernedGitKind) {
    assert_eq!(call.kind, kind);
    assert_eq!(call.context_mode, GovernedGitContextMode::None);
    assert!(call.context.is_none());
    assert_eq!(call.family, PushGitFamily::StdoutOutput);
    assert_eq!(call.environment, PushGitEnvironment::Parent);
    assert_eq!(call.timeout, None);
    assert_eq!(call.wait_delay, None);
    assert_eq!(call.cwd, None);
    assert!(call.stdin_null);
}

fn binding(outcome: LineageOutcome) -> FrozenDeployBindingOptions {
    FrozenDeployBindingOptions {
        connected_root: PathBuf::from("/synthetic/connected"),
        deploy_commit: match outcome {
            LineageOutcome::Merged => LINEAGE.to_owned(),
            LineageOutcome::Reused => BASE.to_owned(),
        },
        deploy_ref: match outcome {
            LineageOutcome::Merged => LINEAGE_PARENT.to_owned(),
            LineageOutcome::Reused => BASE.to_owned(),
        },
        lineage_commit: LINEAGE.to_owned(),
        artifact_commit: ARTIFACT.to_owned(),
        outcome,
        context: PushProcessContext::background(),
    }
}

#[test]
fn frozen_merged_binding_requires_exact_lineage_parents_before_blob_freeze() {
    let options = binding(LineageOutcome::Merged);
    let mut runner = FakeGitRunner::from_outputs([parents(&[LINEAGE_PARENT, ARTIFACT])]);
    validate_frozen_deploy_binding_with_runner(&options, &mut runner)
        .expect("merged binding passes");
    assert_eq!(runner.calls.len(), 1);
    assert_eq!(runner.calls[0].root, options.connected_root);
    assert_eq!(runner.calls[0].kind, GovernedGitKind::CommitParents);
    assert_eq!(runner.calls[0].context_mode, GovernedGitContextMode::Caller);
    assert_eq!(runner.calls[0].family, PushGitFamily::StdoutOutput);
    assert_eq!(
        arguments(&runner.calls[0]),
        ["show", "-s", "--format=%P", LINEAGE]
    );

    let mut wrong_parent = FakeGitRunner::from_outputs([parents(&[BASE, ARTIFACT])]);
    assert!(validate_frozen_deploy_binding_with_runner(&options, &mut wrong_parent).is_err());
    let mut malformed = options.clone();
    malformed.deploy_commit = "not-a-commit".to_owned();
    let mut zero = FakeGitRunner::default();
    assert!(validate_frozen_deploy_binding_with_runner(&malformed, &mut zero).is_err());
    assert!(zero.calls.is_empty());
}

#[test]
fn frozen_reused_binding_adds_exact_combined_first_parent_history_lookup() {
    let options = binding(LineageOutcome::Reused);
    let mut runner = FakeGitRunner::from_outputs([
        parents(&[LINEAGE_PARENT, ARTIFACT]),
        success(format!("{BASE}\n{LINEAGE}\n{LINEAGE_PARENT}\n").into_bytes()),
    ]);
    validate_frozen_deploy_binding_with_runner(&options, &mut runner)
        .expect("reused binding is first-parent reachable");
    assert_eq!(runner.calls.len(), 2);
    assert_eq!(runner.calls[1].root, options.connected_root);
    assert_eq!(runner.calls[1].kind, GovernedGitKind::FirstParentHistory);
    assert_eq!(runner.calls[1].context_mode, GovernedGitContextMode::Caller);
    assert_eq!(runner.calls[1].family, PushGitFamily::CombinedOutput);
    assert_eq!(runner.calls[1].environment, PushGitEnvironment::Parent);
    assert_eq!(runner.calls[1].timeout, None);
    assert_eq!(runner.calls[1].wait_delay, None);
    assert_eq!(runner.calls[1].cwd, None);
    assert!(runner.calls[1].stdin_null);
    assert_eq!(
        arguments(&runner.calls[1]),
        ["rev-list", "--first-parent", BASE]
    );

    let mut missing = FakeGitRunner::from_outputs([
        parents(&[LINEAGE_PARENT, ARTIFACT]),
        success(format!("{BASE}\n{LINEAGE_PARENT}\n").into_bytes()),
    ]);
    assert!(validate_frozen_deploy_binding_with_runner(&options, &mut missing).is_err());
}

#[test]
fn present_blob_uses_exact_unbounded_ls_tree_then_cat_file_and_preserves_bytes() {
    for mode in ["100644", "100755"] {
        let body = b"exact\0governed\nbytes\xff".to_vec();
        let mut runner = FakeGitRunner::from_outputs([
            tree(mode, "blob", OID, "assets/theme.js"),
            success(body.clone()),
        ]);

        let found = git_commit_path_bytes_if_exists_with_runner(
            Path::new("/synthetic/connected"),
            DEPLOY,
            "assets/theme.js",
            &mut runner,
        )
        .expect("read exact governed blob");

        assert_eq!(found, Some(body));
        assert_eq!(runner.calls.len(), 2);
        assert_eq!(runner.calls[0].root, Path::new("/synthetic/connected"));
        assert_eq!(
            arguments(&runner.calls[0]),
            ["ls-tree", "-z", DEPLOY, "--", "assets/theme.js"]
        );
        assert_unbounded_blob_policy(&runner.calls[0], GovernedGitKind::ListBlob);
        assert_eq!(arguments(&runner.calls[1]), ["cat-file", "blob", OID]);
        assert_unbounded_blob_policy(&runner.calls[1], GovernedGitKind::ReadBlob);
    }
}

#[test]
fn empty_tree_output_is_missing_and_unicode_fields_without_terminal_nul_remain_accepted() {
    let mut missing_runner = FakeGitRunner::from_outputs([missing()]);
    assert_eq!(
        git_commit_path_bytes_if_exists_with_runner(
            Path::new("/synthetic/connected"),
            DEPLOY,
            "assets/theme.js",
            &mut missing_runner,
        )
        .expect("empty ls-tree is missing"),
        None
    );
    assert_eq!(missing_runner.calls.len(), 1);

    let unicode = format!("100644\u{2003}blob\u{00a0}{OID}\tassets/theme.js");
    let mut unicode_runner =
        FakeGitRunner::from_outputs([success(unicode.into_bytes()), success(b"body".to_vec())]);
    assert_eq!(
        git_commit_path_bytes_if_exists_with_runner(
            Path::new("/synthetic/connected"),
            DEPLOY,
            "assets/theme.js",
            &mut unicode_runner,
        )
        .expect("Unicode 15 Fields metadata"),
        Some(b"body".to_vec())
    );
    assert_eq!(unicode_runner.calls[1].arguments[2], OsString::from(OID));
}

#[test]
fn malformed_tree_records_fail_before_cat_file() {
    let cases = [
        b"100644 blob synthetic-tainted-identity\tassets/theme.js\0".to_vec(),
        b"100644 tree 7777777777777777777777777777777777777777\tassets/theme.js\0".to_vec(),
        b"100600 blob 7777777777777777777777777777777777777777\tassets/theme.js\0".to_vec(),
        b"100644 blob 7777777777777777777777777777777777777777\tassets/other.js\0".to_vec(),
        b"100644 blob 7777777777777777777777777777777777777777 extra\tassets/theme.js\0".to_vec(),
        b"100644 blob 7777777777777777777777777777777777777777\tassets/theme.js\0\0".to_vec(),
        b"100644 blob 7777777777777777777777777777777777777777\tassets/theme.js\0\
100644 blob 8888888888888888888888888888888888888888\tassets/theme.js\0"
            .to_vec(),
        b"100644 blob 7777777777777777777777777777777777777777\tassets/theme.js\textra\0".to_vec(),
    ];
    for output in cases {
        let mut runner = FakeGitRunner::from_outputs([success(output)]);
        let error = git_commit_path_bytes_if_exists_with_runner(
            Path::new("/synthetic/connected"),
            DEPLOY,
            "assets/theme.js",
            &mut runner,
        )
        .expect_err("malformed ls-tree record must fail");
        assert!(error.to_string().contains("unique regular Git blob"));
        assert_eq!(runner.calls.len(), 1);
    }
}

#[test]
fn deletion_queries_parents_with_context_then_refs_in_exact_deduped_order_and_short_circuits() {
    let options = options();
    let mut runner = FakeGitRunner::from_outputs([
        parents(&[LINEAGE_PARENT, ARTIFACT]),
        parents(&[ARTIFACT_PARENT]),
        missing(),
        missing(),
        tree("100644", "blob", OID, "blocks/retired.liquid"),
        success(b"historical".to_vec()),
    ]);

    let found = readback_deletion_has_boundary_evidence_with_runner(
        &options,
        "blocks/retired.liquid",
        &mut runner,
    )
    .expect("inspect governed deletion refs");

    assert!(found);
    assert_eq!(runner.calls.len(), 6);
    for (index, commit) in [(0, LINEAGE), (1, ARTIFACT)] {
        let call = &runner.calls[index];
        assert_eq!(call.kind, GovernedGitKind::CommitParents);
        assert_eq!(call.context_mode, GovernedGitContextMode::Caller);
        assert_eq!(call.context.as_ref(), Some(&options.context));
        assert_eq!(arguments(call), ["show", "-s", "--format=%P", commit]);
        assert_eq!(call.family, PushGitFamily::StdoutOutput);
        assert_eq!(call.environment, PushGitEnvironment::Parent);
        assert_eq!(call.timeout, None);
        assert_eq!(call.wait_delay, None);
        assert_eq!(call.cwd, None);
        assert!(call.stdin_null);
    }
    let refs: Vec<_> = runner.calls[2..]
        .iter()
        .filter(|call| call.kind == GovernedGitKind::ListBlob)
        .map(|call| arguments(call)[2].clone())
        .collect();
    assert_eq!(refs, [BASE, LINEAGE_PARENT, LINEAGE]);
    assert!(
        runner
            .calls
            .iter()
            .all(|call| !arguments(call).iter().any(|arg| arg == ARTIFACT_PARENT))
    );
}

#[test]
fn deletion_falls_back_to_deploy_ref_dedupes_first_occurrence_and_preserves_earlier_error() {
    let mut options = options();
    options.readback_base.clear();
    options.deploy_ref = LINEAGE_PARENT.to_owned();
    options.artifact_commit = LINEAGE.to_owned();
    let mut runner = FakeGitRunner::from_outputs([
        parents(&[LINEAGE_PARENT, ARTIFACT]),
        parents(&[]),
        missing(),
        PushGitOutput::failed(PushProcessError::Exit(Some(17)), b"tainted".to_vec()),
    ]);

    let error = readback_deletion_has_boundary_evidence_with_runner(
        &options,
        "blocks/retired.liquid",
        &mut runner,
    )
    .expect_err("earlier ref query error must stop deletion evidence");

    assert!(
        error
            .to_string()
            .contains("governed Git blob lookup failed")
    );
    assert!(!error.to_string().contains("tainted"));
    let refs: Vec<_> = runner.calls[2..]
        .iter()
        .map(|call| arguments(call)[2].clone())
        .collect();
    assert_eq!(refs, [LINEAGE_PARENT, LINEAGE]);
}

#[test]
fn parent_cardinality_and_full_identity_fail_before_any_blob_lookup() {
    for lineage_output in [
        parents(&[LINEAGE_PARENT]),
        parents(&[LINEAGE_PARENT, ARTIFACT, BASE]),
        parents(&["NOT-A-CANONICAL-SHA", ARTIFACT]),
    ] {
        let mut runner = FakeGitRunner::from_outputs([lineage_output]);
        assert!(
            readback_deletion_has_boundary_evidence_with_runner(
                &options(),
                "blocks/retired.liquid",
                &mut runner,
            )
            .is_err()
        );
        assert_eq!(runner.calls.len(), 1);
    }

    let mut runner = FakeGitRunner::from_outputs([
        parents(&[LINEAGE_PARENT, ARTIFACT]),
        parents(&[ARTIFACT_PARENT, BASE]),
    ]);
    assert!(
        readback_deletion_has_boundary_evidence_with_runner(
            &options(),
            "blocks/retired.liquid",
            &mut runner,
        )
        .is_err()
    );
    assert_eq!(runner.calls.len(), 2);
}

#[test]
fn freeze_governed_authority_reads_present_bytes_and_requires_boundary_evidence_for_missing() {
    let body = b"governed deploy bytes\n".to_vec();
    let mut runner = FakeGitRunner::from_outputs([
        tree("100644", "blob", OID, "assets/theme.js"),
        success(body.clone()),
        missing(),
        parents(&[LINEAGE_PARENT, ARTIFACT]),
        parents(&[ARTIFACT_PARENT]),
        tree("100644", "blob", OID, "blocks/retired.liquid"),
        success(b"historical".to_vec()),
    ]);

    let authority = freeze_governed_readback_with_runner(
        &options(),
        &[
            "assets/theme.js".to_owned(),
            "blocks/retired.liquid".to_owned(),
        ],
        &mut runner,
    )
    .expect("freeze present and governed missing authority");

    assert_eq!(authority.expected_files.len(), 1);
    assert_eq!(authority.expected_files["assets/theme.js"], body);
    assert_eq!(authority.expected_missing_paths, ["blocks/retired.liquid"]);
}

#[test]
fn freeze_rejects_unproven_deletion_and_preserves_present_vs_missing_duplicate_asymmetry() {
    let no_evidence_outputs = [
        missing(),
        parents(&[LINEAGE_PARENT, ARTIFACT]),
        parents(&[]),
        missing(),
        missing(),
        missing(),
        missing(),
    ];
    let mut no_evidence = FakeGitRunner::from_outputs(no_evidence_outputs);
    let error = freeze_governed_readback_with_runner(
        &options(),
        &["blocks/never-existed.liquid".to_owned()],
        &mut no_evidence,
    )
    .expect_err("missing path without boundary evidence must fail");
    assert!(error.to_string().contains("missing without"));

    let mut present_duplicate = FakeGitRunner::from_outputs([
        tree("100644", "blob", OID, "assets/theme.js"),
        success(b"body".to_vec()),
    ]);
    let error = freeze_governed_readback_with_runner(
        &options(),
        &["assets/theme.js".to_owned(), "assets/theme.js".to_owned()],
        &mut present_duplicate,
    )
    .expect_err("present duplicate must fail before second Git query");
    assert!(error.to_string().contains("duplicated"));
    assert_eq!(present_duplicate.calls.len(), 2);

    let one_missing_occurrence = || {
        [
            missing(),
            parents(&[LINEAGE_PARENT, ARTIFACT]),
            parents(&[]),
            tree("100644", "blob", OID, "blocks/retired.liquid"),
            success(b"historical".to_vec()),
        ]
    };
    let mut outputs = one_missing_occurrence().to_vec();
    outputs.extend(one_missing_occurrence());
    let mut missing_duplicate = FakeGitRunner::from_outputs(outputs);
    let authority = freeze_governed_readback_with_runner(
        &options(),
        &[
            "blocks/retired.liquid".to_owned(),
            "blocks/retired.liquid".to_owned(),
        ],
        &mut missing_duplicate,
    )
    .expect("missing duplicate is passed to low-level duplicate gate");
    assert_eq!(
        authority.expected_missing_paths,
        ["blocks/retired.liquid", "blocks/retired.liquid"]
    );
    assert_eq!(missing_duplicate.calls.len(), 10);
}

#[test]
fn all_calls_keep_structured_arguments_without_shell_tokens() {
    let mut runner = FakeGitRunner::from_outputs([
        tree("100644", "blob", OID, "assets/theme.js"),
        success(b"body".to_vec()),
    ]);
    git_commit_path_bytes_if_exists_with_runner(
        Path::new("/synthetic/connected root"),
        DEPLOY,
        "assets/theme.js",
        &mut runner,
    )
    .expect("structured Git call");
    assert_eq!(runner.calls[0].root, Path::new("/synthetic/connected root"));
    assert!(
        runner
            .calls
            .iter()
            .flat_map(|call| &call.arguments)
            .all(|arg| {
                let text = arg.to_string_lossy();
                !text.contains("sh -c") && !text.contains("&&") && arg != OsStr::new("git")
            })
    );
}

#[test]
fn source_limitations_are_explicit_cannot_claims_not_silent_guarantees() {
    assert_eq!(
        GOVERNED_BLOB_LOOKUP_CANNOT_CLAIM,
        "governed readback Git blob lookup has no internal timeout or cancellation context"
    );
    assert!(TEMP_CLEANUP_CANNOT_CLAIM.contains("cleanup outcome is not observable"));
    assert!(SPECIAL_FILE_CANNOT_CLAIM.contains("non-directory special file"));
}

#[test]
fn system_boundary_reads_exact_blob_and_missing_state_from_an_isolated_local_repository() {
    let fixture = tempfile::tempdir().expect("create governed local Git fixture");
    let root = fixture.path().join("connected repository");
    run_git(
        Path::new(""),
        &["init", "-q", "-b", "main", root.to_str().expect("root")],
    );
    run_git(&root, &["config", "user.name", "Neutral Reader"]);
    run_git(&root, &["config", "user.email", "reader@example.invalid"]);
    let path = root.join("assets/theme.js");
    fs::create_dir_all(path.parent().expect("theme parent")).expect("create theme parent");
    let body = b"exact local governed bytes\0\xff\n";
    fs::write(&path, body).expect("write governed blob");
    let mut permissions = fs::metadata(&path).expect("theme metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("make governed blob executable");
    run_git(&root, &["add", "assets/theme.js"]);
    run_git(&root, &["commit", "-qm", "chore: synthetic governed blob"]);
    let present = run_git(&root, &["rev-parse", "HEAD"]);

    let mut runner = SystemGovernedReadbackGitRunner;
    assert_eq!(
        git_commit_path_bytes_if_exists_with_runner(
            &root,
            present.trim(),
            "assets/theme.js",
            &mut runner,
        )
        .expect("read real local Git blob"),
        Some(body.to_vec())
    );

    run_git(&root, &["rm", "-q", "assets/theme.js"]);
    run_git(
        &root,
        &["commit", "-qm", "chore: synthetic governed deletion"],
    );
    let deleted = run_git(&root, &["rev-parse", "HEAD"]);
    assert_eq!(
        git_commit_path_bytes_if_exists_with_runner(
            &root,
            deleted.trim(),
            "assets/theme.js",
            &mut runner,
        )
        .expect("observe real local Git deletion"),
        None
    );
}

fn run_git(root: &Path, arguments: &[&str]) -> String {
    let mut command = Command::new("git");
    if !root.as_os_str().is_empty() {
        command.arg("-C").arg(root);
    }
    let output = command
        .args(arguments)
        .output()
        .expect("start local fixture Git");
    assert!(
        output.status.success(),
        "local fixture Git failed for neutral arguments"
    );
    String::from_utf8(output.stdout).expect("local fixture Git UTF-8 output")
}
