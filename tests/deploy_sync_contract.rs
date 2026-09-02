use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use shopify_theme_composer::deploy::sync::{
    NETWORK_GIT_TIMEOUT, NETWORK_GIT_WAIT_DELAY, REMOTE_REF_TIMEOUT, SyncGitCall,
    SyncGitEnvironment, SyncGitFamily, SyncGitOutput, SyncGitRunner, SyncProcessContext,
    SyncProcessError, synchronize_connected_branch_with_runner,
    synchronize_deploy_branch_with_runner, synchronize_deploy_branch_with_runner_and_context,
};

const L0: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const D0: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const M0: &str = "cccccccccccccccccccccccccccccccccccccccc";
const BRANCH: &str = "deploy/main/store/default";
const TAINT: &str = "synthetic-credential-value";

struct FakeRunner {
    calls: Vec<SyncGitCall>,
    outputs: VecDeque<SyncGitOutput>,
}

impl SyncGitRunner for FakeRunner {
    fn run(&mut self, call: SyncGitCall) -> SyncGitOutput {
        self.calls.push(call);
        self.outputs.pop_front().expect("one fake Git output")
    }
}

fn success(output: impl Into<Vec<u8>>) -> SyncGitOutput {
    SyncGitOutput::success(output)
}

fn failed(code: i32, output: impl Into<Vec<u8>>) -> SyncGitOutput {
    SyncGitOutput::failed(SyncProcessError::Exit(Some(code)), output)
}

fn arguments(call: &SyncGitCall) -> Vec<String> {
    call.arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

fn runner(outputs: Vec<SyncGitOutput>) -> FakeRunner {
    FakeRunner {
        calls: Vec::new(),
        outputs: outputs.into(),
    }
}

fn evidence_keys(value: &serde_json::Value) -> Vec<&str> {
    value
        .as_object()
        .expect("evidence object")
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn local_head_failure_does_not_claim_that_a_connected_network_child_started() {
    let mut git = runner(vec![failed(23, TAINT.as_bytes())]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    assert!(error.is_some());
    assert!(!result.network_child_attempted);
    assert_eq!(git.calls.len(), 1);
}

#[test]
fn successful_sync_freezes_l0_d0_m0_and_uses_exact_noninteractive_pull_contract() {
    let root = PathBuf::from("/synthetic/connected");
    let mut git = runner(vec![
        success(L0.as_bytes()),
        success(format!("{TAINT}\n").into_bytes()),
        success(D0.as_bytes()),
        success(M0.as_bytes()),
        success(Vec::new()),
        success(Vec::new()),
        success(BRANCH.as_bytes()),
        success(b"!! .shopify/session.json\n".as_slice()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(&root, BRANCH, &mut git);

    assert!(error.is_none());
    assert_eq!(result.connected_head_before, L0);
    assert_eq!(result.remote_deploy_ref, D0);
    assert_eq!(result.deploy_ref, M0);
    assert!(result.network_child_attempted);
    assert_eq!(
        result.summary,
        "Connected deploy branch synchronization completed (merge)"
    );
    assert_eq!(result.evidence["local_head_before"], L0);
    assert_eq!(result.evidence["remote_head_after_pull"], D0);
    assert_eq!(result.evidence["connected_head_after_pull"], M0);
    assert_eq!(result.evidence["pull_status"], "succeeded");
    assert_eq!(result.evidence["remote_head_status"], "resolved");
    assert_eq!(result.evidence["post_pull_validation"], "passed");
    assert_eq!(result.evidence["sync_mode"], "merge");
    assert!(result.evidence.get("pull_output").is_none());
    assert!(
        !serde_json::to_string(&result.evidence)
            .expect("encode safe evidence")
            .contains(TAINT)
    );
    assert_eq!(
        evidence_keys(&result.evidence),
        [
            "connected_head_after_pull",
            "local_head_before",
            "non_interactive",
            "post_pull_validation",
            "pull_command",
            "pull_status",
            "remote_head_after_pull",
            "remote_head_status",
            "sync_mode",
        ]
    );
    assert_eq!(git.calls.len(), 8);
    assert_eq!(git.calls[0].root, root);
    assert_eq!(arguments(&git.calls[0]), ["rev-parse", "HEAD"]);
    assert_eq!(
        arguments(&git.calls[1]),
        ["pull", "--no-rebase", "--no-edit", "origin", BRANCH,]
    );
    assert_eq!(
        git.calls[1].environment,
        SyncGitEnvironment::NonInteractiveMerge
    );
    assert_eq!(git.calls[1].timeout, Some(NETWORK_GIT_TIMEOUT));
    assert_eq!(git.calls[1].wait_delay, Some(NETWORK_GIT_WAIT_DELAY));
    assert_eq!(NETWORK_GIT_TIMEOUT, Duration::from_secs(120));
    assert_eq!(NETWORK_GIT_WAIT_DELAY, Duration::from_millis(250));
    assert!(
        git.calls
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != 1)
            .all(|(_, call)| call.environment == SyncGitEnvironment::Parent
                && call.timeout.is_none()
                && call.wait_delay.is_none())
    );
    assert_eq!(
        arguments(&git.calls[4]),
        ["merge-base", "--is-ancestor", L0, M0]
    );
    assert_eq!(
        arguments(&git.calls[5]),
        ["merge-base", "--is-ancestor", D0, M0]
    );
    assert_eq!(
        arguments(&git.calls[7]),
        [
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored=matching",
        ]
    );
}

#[test]
fn pull_failure_still_reads_d0_and_d0_failure_takes_precedence() {
    let mut git = runner(vec![
        success(L0.as_bytes()),
        failed(9, TAINT.as_bytes()),
        failed(23, TAINT.as_bytes()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("D0 failure");
    assert_eq!(error.exit_code(), 23);
    assert!(
        error
            .to_string()
            .contains("resolve connected remote deploy head after pull")
    );
    assert!(
        !error
            .to_string()
            .contains("native connected deploy pull failed (L0=")
    );
    assert_eq!(result.connected_head_before, L0);
    assert_eq!(result.evidence["failure_phase"], "remote-head-after-pull");
    assert_eq!(result.evidence["pull_status"], "failed");
    assert_eq!(result.evidence["remote_head_status"], "failed");
    assert!(result.evidence.get("pull_output").is_none());
    assert!(!error.to_string().contains(TAINT));
    assert!(
        !serde_json::to_string(&result.evidence)
            .expect("encode safe evidence")
            .contains(TAINT)
    );
    assert_eq!(
        evidence_keys(&result.evidence),
        [
            "exit_status",
            "failure_phase",
            "local_head_before",
            "non_interactive",
            "process_category",
            "pull_command",
            "pull_status",
            "remote_head_after_pull",
            "remote_head_status",
        ]
    );
    assert_eq!(git.calls.len(), 3);
    assert_eq!(
        arguments(&git.calls[2]),
        vec!["rev-parse".to_owned(), format!("origin/{BRANCH}")]
    );
}

#[test]
fn pull_failure_then_conflict_inspection_failure_has_specific_precedence() {
    let mut git = runner(vec![
        success(L0.as_bytes()),
        failed(9, TAINT.as_bytes()),
        success(D0.as_bytes()),
        failed(7, TAINT.as_bytes()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("conflict inspection failure");
    assert!(
        error
            .to_string()
            .contains("native connected deploy pull failed and conflict inspection failed")
    );
    assert_eq!(result.evidence["failure_phase"], "conflict-inspection");
    assert!(!error.to_string().contains(TAINT));
    assert_eq!(git.calls.len(), 4);
    assert_eq!(
        arguments(&git.calls[3]),
        ["diff", "--name-only", "--diff-filter=U", "-z"]
    );
}

#[test]
fn pull_conflicts_are_nul_parsed_sorted_and_include_manual_recovery_evidence() {
    let mut git = runner(vec![
        success(L0.as_bytes()),
        failed(9, TAINT.as_bytes()),
        success(D0.as_bytes()),
        success(b"templates/z.json\0sections/a.liquid\0".as_slice()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("merge conflict");
    assert!(
        error
            .to_string()
            .contains("native connected deploy pull stopped on conflicts")
    );
    assert!(
        error
            .to_string()
            .contains("backfill/build/push did not continue")
    );
    assert_eq!(
        result.evidence["conflict_paths"],
        serde_json::json!(["sections/a.liquid", "templates/z.json"])
    );
    assert_eq!(result.evidence["conflict_paths_withheld"], false);
    assert_eq!(result.evidence["failure_phase"], "pull");
    assert_eq!(
        result.evidence["recovery_abort_command"],
        serde_json::json!(["git", "-C", "/synthetic/connected", "merge", "--abort"])
    );
}

#[test]
fn pull_failure_without_conflicts_returns_generic_failure_only_after_inspection() {
    let mut git = runner(vec![
        success(L0.as_bytes()),
        failed(17, TAINT.as_bytes()),
        success(D0.as_bytes()),
        success(Vec::new()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("generic pull failure");
    assert_eq!(error.exit_code(), 17);
    assert!(!error.to_string().contains(TAINT));
    assert_eq!(result.evidence["conflict_paths"], serde_json::json!([]));
    assert_eq!(result.evidence["conflict_paths_withheld"], false);
    assert_eq!(result.evidence["failure_phase"], "pull");
    assert_eq!(git.calls.len(), 4);
}

#[test]
fn successful_pull_rejects_non_descendant_m0_before_later_validation() {
    let mut git = runner(vec![
        success(L0.as_bytes()),
        success(Vec::new()),
        success(D0.as_bytes()),
        success(M0.as_bytes()),
        failed(1, Vec::new()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("ancestor failure");
    assert!(
        error
            .to_string()
            .contains("is not a descendant of local L0")
    );
    assert_eq!(result.evidence["failure_phase"], "local-ancestry");
    assert_eq!(result.deploy_ref, M0);
    assert_eq!(git.calls.len(), 5);
}

#[test]
fn successful_pull_revalidates_branch_and_clean_status_before_returning() {
    let mut git = runner(vec![
        success(L0.as_bytes()),
        success(Vec::new()),
        success(D0.as_bytes()),
        success(M0.as_bytes()),
        success(Vec::new()),
        success(Vec::new()),
        success(b"deploy/main/store/other".as_slice()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("post-pull branch mismatch");
    assert!(
        error
            .to_string()
            .contains("connected root changed during native pull after M0")
    );
    assert_eq!(result.evidence["post_pull_validation"], "failed");
    assert_eq!(result.evidence["failure_phase"], "connected-readiness");
    assert_eq!(git.calls.len(), 7);
}

#[test]
fn sync_mode_classification_matches_l0_d0_m0_relationships() {
    for (local, remote, merged, expected) in [
        (L0, L0, L0, "up-to-date"),
        (L0, D0, D0, "fast-forward"),
        (M0, D0, M0, "local-ahead"),
        (L0, D0, M0, "merge"),
    ] {
        let mut git = runner(vec![
            success(local.as_bytes()),
            success(Vec::new()),
            success(remote.as_bytes()),
            success(merged.as_bytes()),
            success(Vec::new()),
            success(Vec::new()),
            success(BRANCH.as_bytes()),
            success(Vec::new()),
        ]);
        let (result, error) = synchronize_connected_branch_with_runner(
            Path::new("/synthetic/connected"),
            BRANCH,
            &mut git,
        );
        assert!(error.is_none(), "mode {expected}: {error:?}");
        assert_eq!(result.evidence["sync_mode"], expected);
    }
}

#[test]
fn call_arguments_remain_structured_os_strings() {
    let call = SyncGitCall {
        root: PathBuf::from("/synthetic/root"),
        arguments: vec![OsString::from("rev-parse"), OsString::from("HEAD")],
        family: SyncGitFamily::CombinedOutput,
        environment: SyncGitEnvironment::Parent,
        timeout: None,
        wait_delay: None,
        context: SyncProcessContext::background(),
    };
    assert_eq!(arguments(&call), ["rev-parse", "HEAD"]);
}

fn local_sync_success(local: &str, remote: &str, merged: &str) -> Vec<SyncGitOutput> {
    vec![
        success(local.as_bytes()),
        success(Vec::new()),
        success(remote.as_bytes()),
        success(merged.as_bytes()),
        success(Vec::new()),
        success(Vec::new()),
        success(BRANCH.as_bytes()),
        success(Vec::new()),
    ]
}

#[test]
fn full_sync_fetches_exact_source_refspec_makes_m0_visible_and_revalidates_remote_cas() {
    let source = Path::new("/synthetic/source");
    let connected = Path::new("/synthetic/connected");
    let exact_ref = format!("refs/heads/{BRANCH}");
    let mut outputs = local_sync_success(L0, D0, M0);
    outputs.extend([
        success(format!("{TAINT}\n").into_bytes()),
        success(D0.as_bytes()),
        success(Vec::new()),
        success(format!("{D0}\t{exact_ref}\n").into_bytes()),
    ]);
    let mut git = runner(outputs);

    let (result, error) =
        synchronize_deploy_branch_with_runner(source, connected, BRANCH, &mut git);

    assert!(error.is_none(), "{error:?}");
    assert_eq!(result.connected_head_before, L0);
    assert_eq!(result.remote_deploy_ref, D0);
    assert_eq!(result.deploy_ref, M0);
    assert_eq!(result.evidence["source_fetch_status"], "succeeded");
    assert_eq!(result.evidence["source_remote_head"], D0);
    assert_eq!(result.evidence["remote_cas_head"], D0);
    assert!(result.evidence.get("source_fetch_output").is_none());
    assert!(
        !serde_json::to_string(&result.evidence)
            .expect("encode safe evidence")
            .contains(TAINT)
    );
    assert_eq!(
        evidence_keys(&result.evidence),
        [
            "connected_head_after_pull",
            "local_head_before",
            "non_interactive",
            "post_pull_validation",
            "pull_command",
            "pull_status",
            "remote_cas_head",
            "remote_head_after_pull",
            "remote_head_status",
            "source_fetch_status",
            "source_remote_head",
            "sync_mode",
        ]
    );
    assert_eq!(git.calls.len(), 12);
    assert_eq!(git.calls[8].root, source);
    assert_eq!(
        arguments(&git.calls[8]),
        [
            "fetch".to_owned(),
            "origin".to_owned(),
            format!("refs/heads/{BRANCH}:refs/remotes/origin/{BRANCH}"),
        ]
    );
    assert_eq!(git.calls[8].family, SyncGitFamily::CombinedOutput);
    assert_eq!(git.calls[8].environment, SyncGitEnvironment::NonInteractive);
    assert_eq!(git.calls[8].timeout, Some(NETWORK_GIT_TIMEOUT));
    assert_eq!(git.calls[8].wait_delay, Some(NETWORK_GIT_WAIT_DELAY));
    assert_eq!(git.calls[9].root, source);
    assert_eq!(
        arguments(&git.calls[9]),
        ["rev-parse", &format!("origin/{BRANCH}")]
    );
    assert_eq!(git.calls[9].family, SyncGitFamily::CombinedOutput);
    assert_eq!(git.calls[9].environment, SyncGitEnvironment::Parent);
    assert_eq!(git.calls[9].timeout, None);
    assert_eq!(git.calls[9].wait_delay, None);
    assert_eq!(
        arguments(&git.calls[10]),
        ["cat-file", "-e", &format!("{M0}^{{commit}}")]
    );
    assert_eq!(
        arguments(&git.calls[11]),
        ["ls-remote", "--refs", "origin", exact_ref.as_str()]
    );
    assert_eq!(git.calls[11].family, SyncGitFamily::StdoutOutput);
    assert_eq!(
        git.calls[11].environment,
        SyncGitEnvironment::NonInteractive
    );
    assert_eq!(git.calls[11].timeout, Some(REMOTE_REF_TIMEOUT));
    assert_eq!(git.calls[11].wait_delay, Some(NETWORK_GIT_WAIT_DELAY));
    assert_eq!(REMOTE_REF_TIMEOUT, Duration::from_secs(15));
}

#[test]
fn full_sync_threads_one_caller_context_through_every_local_and_network_git_child() {
    let context = SyncProcessContext::background();
    let mut outputs = local_sync_success(L0, D0, M0);
    outputs.extend([
        success(Vec::new()),
        success(D0.as_bytes()),
        success(Vec::new()),
        success(format!("{D0}\trefs/heads/{BRANCH}\n").into_bytes()),
    ]);
    let mut git = runner(outputs);

    let (_, error) = synchronize_deploy_branch_with_runner_and_context(
        Path::new("/synthetic/source"),
        Path::new("/synthetic/connected"),
        BRANCH,
        &context,
        &mut git,
    );

    assert!(error.is_none());
    assert_eq!(git.calls.len(), 12);
    assert!(git.calls.iter().all(|call| call.context == context));
}

#[test]
fn source_fetch_failure_withholds_output_and_stops_before_source_ref_inspection() {
    let mut outputs = local_sync_success(L0, D0, M0);
    outputs.push(failed(31, TAINT.as_bytes()));
    let mut git = runner(outputs);

    let (result, error) = synchronize_deploy_branch_with_runner(
        Path::new("/synthetic/source"),
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("source fetch failure");
    assert_eq!(error.exit_code(), 31);
    assert!(error.to_string().contains("source root git fetch failed"));
    assert_eq!(result.evidence["source_fetch_status"], "failed");
    assert_eq!(result.evidence["failure_phase"], "source-fetch");
    assert!(result.evidence.get("source_fetch_output").is_none());
    assert!(!error.to_string().contains(TAINT));
    assert_eq!(
        result.summary,
        "step deploy-branch-sync failed during source-fetch"
    );
    assert_eq!(
        evidence_keys(&result.evidence),
        [
            "connected_head_after_pull",
            "exit_status",
            "failure_phase",
            "local_head_before",
            "non_interactive",
            "post_pull_validation",
            "process_category",
            "pull_command",
            "pull_status",
            "remote_head_after_pull",
            "remote_head_status",
            "source_fetch_status",
            "sync_mode",
        ]
    );
    assert_eq!(git.calls.len(), 9);
}

#[test]
fn connected_and_source_d0_mismatch_stops_before_commit_transfer_and_cas() {
    let mut outputs = local_sync_success(L0, D0, M0);
    outputs.extend([success(Vec::new()), success(L0.as_bytes())]);
    let mut git = runner(outputs);

    let (result, error) = synchronize_deploy_branch_with_runner(
        Path::new("/synthetic/source"),
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("D0 mismatch");
    assert!(
        error
            .to_string()
            .contains(&format!("connected_D0={D0} source_D0={L0}"))
    );
    assert_eq!(result.evidence["failure_phase"], "source-remote-head");
    assert_eq!(git.calls.len(), 10);
}

#[test]
fn source_tracking_lookup_uses_unicode15_trim_but_combined_stderr_pollution_stops_availability() {
    let mut padded_outputs = local_sync_success(L0, D0, M0);
    padded_outputs.extend([
        success(Vec::new()),
        success(format!("\u{3000}{D0}\u{205f}").into_bytes()),
        success(Vec::new()),
        success(format!("{D0}\trefs/heads/{BRANCH}\n").into_bytes()),
    ]);
    let mut padded = runner(padded_outputs);
    let (result, error) = synchronize_deploy_branch_with_runner(
        Path::new("/synthetic/source"),
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut padded,
    );
    assert!(error.is_none(), "{error:?}");
    assert_eq!(result.evidence["source_remote_head"], D0);

    for polluted in [
        format!("{D0}{TAINT}"),
        format!("{D0}\n{TAINT}"),
        format!("{D0}\r{TAINT}"),
        format!("{D0}\0{TAINT}"),
    ] {
        let mut outputs = local_sync_success(L0, D0, M0);
        outputs.extend([success(Vec::new()), success(polluted.into_bytes())]);
        let mut git = runner(outputs);

        let (result, error) = synchronize_deploy_branch_with_runner(
            Path::new("/synthetic/source"),
            Path::new("/synthetic/connected"),
            BRANCH,
            &mut git,
        );

        let error = error.expect("combined lookup pollution must stop before availability");
        assert_eq!(result.evidence["failure_phase"], "source-remote-head");
        assert_eq!(
            result.evidence["source_remote_head"],
            "<unavailable-or-noncanonical>"
        );
        assert_eq!(git.calls.len(), 10);
        assert_eq!(git.calls[9].family, SyncGitFamily::CombinedOutput);
        assert!(!error.to_string().contains(TAINT));
        assert!(
            !serde_json::to_string(&result.evidence)
                .expect("encode safe evidence")
                .contains(TAINT)
        );
    }
}

#[test]
fn unavailable_m0_is_fetched_from_connected_root_then_verified_in_source_root() {
    let source = Path::new("/synthetic/source");
    let connected = Path::new("/synthetic/connected");
    let mut outputs = local_sync_success(L0, D0, M0);
    outputs.extend([
        success(Vec::new()),
        success(D0.as_bytes()),
        failed(1, Vec::new()),
        success(b"local object transfer\n".as_slice()),
        success(Vec::new()),
        success(format!("{D0}\trefs/heads/{BRANCH}\n").into_bytes()),
    ]);
    let mut git = runner(outputs);

    let (result, error) =
        synchronize_deploy_branch_with_runner(source, connected, BRANCH, &mut git);

    assert!(error.is_none(), "{error:?}");
    assert!(result.commit_availability_fetch_attempted);
    assert_eq!(git.calls.len(), 14);
    assert_eq!(git.calls[11].root, source);
    assert_eq!(
        arguments(&git.calls[11]),
        [
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            connected.to_string_lossy().as_ref(),
            M0,
        ]
    );
    assert_eq!(git.calls[11].environment, SyncGitEnvironment::Parent);
    assert_eq!(git.calls[11].timeout, None);
    assert_eq!(
        arguments(&git.calls[12]),
        ["cat-file", "-e", &format!("{M0}^{{commit}}")]
    );
}

#[test]
fn commit_availability_freezes_conditional_one_two_and_three_call_paths() {
    let source = Path::new("/synthetic/source");
    let connected = Path::new("/synthetic/connected");

    let mut existing_outputs = local_sync_success(L0, D0, M0);
    existing_outputs.extend([
        success(Vec::new()),
        success(D0.as_bytes()),
        success(Vec::new()),
        success(format!("{D0}\trefs/heads/{BRANCH}\n").into_bytes()),
    ]);
    let mut existing = runner(existing_outputs);
    let (result, error) =
        synchronize_deploy_branch_with_runner(source, connected, BRANCH, &mut existing);
    assert!(error.is_none());
    assert!(!result.commit_availability_fetch_attempted);
    assert_eq!(existing.calls.len(), 12);

    let mut fetch_failure_outputs = local_sync_success(L0, D0, M0);
    fetch_failure_outputs.extend([
        success(Vec::new()),
        success(D0.as_bytes()),
        failed(1, b"synthetic-probe-output".as_slice()),
        failed(23, TAINT.as_bytes()),
    ]);
    let mut fetch_failure = runner(fetch_failure_outputs);
    let (result, error) =
        synchronize_deploy_branch_with_runner(source, connected, BRANCH, &mut fetch_failure);
    let error = error.expect("local fetch failure");
    assert!(result.commit_availability_fetch_attempted);
    assert_eq!(result.evidence["failure_phase"], "commit-availability");
    assert_eq!(fetch_failure.calls.len(), 12);
    assert_eq!(arguments(&fetch_failure.calls[11])[0], "fetch");
    assert!(fetch_failure.calls.iter().all(|call| {
        arguments(call)
            .first()
            .is_none_or(|argument| argument != "ls-remote")
    }));
    assert!(!error.to_string().contains("synthetic-probe-output"));
    assert!(!error.to_string().contains(TAINT));

    let mut verify_failure_outputs = local_sync_success(L0, D0, M0);
    verify_failure_outputs.extend([
        success(Vec::new()),
        success(D0.as_bytes()),
        failed(1, Vec::new()),
        success(Vec::new()),
        failed(17, TAINT.as_bytes()),
    ]);
    let mut verify_failure = runner(verify_failure_outputs);
    let (result, error) =
        synchronize_deploy_branch_with_runner(source, connected, BRANCH, &mut verify_failure);
    let error = error.expect("local verify failure");
    assert!(result.commit_availability_fetch_attempted);
    assert_eq!(verify_failure.calls.len(), 13);
    assert_eq!(arguments(&verify_failure.calls[12])[0], "cat-file");
    assert!(verify_failure.calls.iter().all(|call| {
        arguments(call)
            .first()
            .is_none_or(|argument| argument != "ls-remote")
    }));
    assert!(!error.to_string().contains(TAINT));
}

#[test]
fn every_initial_commit_probe_error_is_swallowed_before_local_fetch_and_reverification() {
    for probe_error in [
        SyncProcessError::Start,
        SyncProcessError::Exit(Some(1)),
        SyncProcessError::Wait,
        SyncProcessError::Capture,
        SyncProcessError::TimedOut,
        SyncProcessError::WaitDelay,
        SyncProcessError::Cancelled,
        SyncProcessError::CancelledBeforeSpawn,
    ] {
        let mut outputs = local_sync_success(L0, D0, M0);
        outputs.extend([
            success(Vec::new()),
            success(D0.as_bytes()),
            SyncGitOutput::failed(probe_error, TAINT.as_bytes()),
            success(Vec::new()),
            success(Vec::new()),
            success(format!("{D0}\trefs/heads/{BRANCH}\n").into_bytes()),
        ]);
        let mut git = runner(outputs);

        let (result, error) = synchronize_deploy_branch_with_runner(
            Path::new("/synthetic/source"),
            Path::new("/synthetic/connected"),
            BRANCH,
            &mut git,
        );

        assert!(error.is_none(), "probe_error={probe_error:?}: {error:?}");
        assert!(result.commit_availability_fetch_attempted);
        assert_eq!(git.calls.len(), 14);
        assert_eq!(arguments(&git.calls[11])[0], "fetch");
        assert_eq!(arguments(&git.calls[12])[0], "cat-file");
    }
}

#[test]
fn final_remote_cas_requires_one_canonical_exact_ref_binding_and_rejects_movement() {
    for (label, remote_output, expected) in [
        ("missing", String::new(), "was not found"),
        (
            "multiple",
            format!("{D0}\trefs/heads/{BRANCH}\n{D0}\trefs/heads/{BRANCH}\n"),
            "resolved to 2 entries",
        ),
        (
            "malformed",
            format!("not-a-sha\trefs/heads/{BRANCH}\n"),
            "malformed binding",
        ),
        (
            "moved",
            format!("{L0}\trefs/heads/{BRANCH}\n"),
            "frozen_D0=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb remote=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
    ] {
        let mut outputs = local_sync_success(L0, D0, M0);
        outputs.extend([
            success(Vec::new()),
            success(D0.as_bytes()),
            success(Vec::new()),
            success(remote_output.into_bytes()),
        ]);
        let mut git = runner(outputs);
        let (result, error) = synchronize_deploy_branch_with_runner(
            Path::new("/synthetic/source"),
            Path::new("/synthetic/connected"),
            BRANCH,
            &mut git,
        );
        let error = error.unwrap_or_else(|| panic!("{label} CAS must fail"));
        assert!(error.to_string().contains(expected), "{label}: {error}");
        assert_eq!(result.evidence["failure_phase"], "final-remote-cas");
        assert!(!error.to_string().contains("not-a-sha"));
    }
}

#[test]
fn final_remote_cas_process_failure_stops_with_source_root_stdout_family_and_no_raw_output() {
    let source = Path::new("/synthetic/source");
    let connected = Path::new("/synthetic/connected-with-different-origin");
    let mut outputs = local_sync_success(L0, D0, M0);
    outputs.extend([
        success(Vec::new()),
        success(D0.as_bytes()),
        success(Vec::new()),
        failed(23, TAINT.as_bytes()),
    ]);
    let mut git = runner(outputs);

    let (result, error) =
        synchronize_deploy_branch_with_runner(source, connected, BRANCH, &mut git);

    let error = error.expect("final CAS process failure");
    assert_eq!(error.exit_code(), 23);
    assert_eq!(result.evidence["failure_phase"], "final-remote-cas");
    assert_eq!(result.evidence["process_category"], "nonzero");
    assert!(result.evidence.get("remote_cas_head").is_none());
    assert_eq!(git.calls.len(), 12);
    let call = &git.calls[11];
    assert_eq!(call.root, source);
    assert_eq!(call.family, SyncGitFamily::StdoutOutput);
    assert_eq!(call.environment, SyncGitEnvironment::NonInteractive);
    assert_eq!(call.timeout, Some(REMOTE_REF_TIMEOUT));
    assert_eq!(call.wait_delay, Some(NETWORK_GIT_WAIT_DELAY));
    assert!(!error.to_string().contains(TAINT));
    assert!(
        !serde_json::to_string(&result.evidence)
            .expect("encode safe evidence")
            .contains(TAINT)
    );
}

#[test]
fn noncanonical_l0_is_never_reused_in_argv_or_exposed_in_evidence_or_error() {
    let mut git = runner(vec![
        success(TAINT.as_bytes()),
        success(Vec::new()),
        success(D0.as_bytes()),
        success(M0.as_bytes()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    let error = error.expect("identity validation failure");
    assert!(error.to_string().contains("noncanonical-git-identity"));
    assert_eq!(result.evidence["failure_phase"], "identity-validation");
    assert_eq!(
        result.evidence["local_head_before"],
        "<unavailable-or-noncanonical>"
    );
    assert_eq!(git.calls.len(), 4);
    assert!(!error.to_string().contains(TAINT));
    assert!(
        !serde_json::to_string(&result.evidence)
            .expect("encode safe evidence")
            .contains(TAINT)
    );
    assert_eq!(
        evidence_keys(&result.evidence),
        [
            "connected_head_after_pull",
            "failure_phase",
            "local_head_before",
            "non_interactive",
            "process_category",
            "pull_command",
            "pull_status",
            "remote_head_after_pull",
            "remote_head_status",
        ]
    );
}

#[test]
fn noncanonical_d0_or_m0_stops_after_the_fixed_observation_prefix_before_identity_reuse() {
    for (label, local, remote, merged) in [
        ("D0", L0.as_bytes(), TAINT.as_bytes(), M0.as_bytes()),
        ("M0", L0.as_bytes(), D0.as_bytes(), TAINT.as_bytes()),
    ] {
        let mut git = runner(vec![
            success(local),
            success(Vec::new()),
            success(remote),
            success(merged),
        ]);

        let (result, error) = synchronize_connected_branch_with_runner(
            Path::new("/synthetic/connected"),
            BRANCH,
            &mut git,
        );

        let error = error.unwrap_or_else(|| panic!("{label} must fail identity validation"));
        assert_eq!(result.evidence["failure_phase"], "identity-validation");
        assert_eq!(git.calls.len(), 4, "label={label}");
        assert!(error.to_string().contains("noncanonical-git-identity"));
        assert!(!error.to_string().contains(TAINT));
        assert!(
            !serde_json::to_string(&result.evidence)
                .expect("encode safe evidence")
                .contains(TAINT)
        );
    }
}

#[test]
fn l0_d0_and_m0_use_whole_unicode15_trim_before_canonical_identity_validation() {
    let mut git = runner(vec![
        success(format!("\u{205f}{L0}\u{3000}").into_bytes()),
        success(Vec::new()),
        success(format!("\t{D0}\r\n").into_bytes()),
        success(format!("\u{3000}{M0}\u{205f}").into_bytes()),
        success(Vec::new()),
        success(Vec::new()),
        success(BRANCH.as_bytes()),
        success(Vec::new()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    assert!(error.is_none(), "{error:?}");
    assert_eq!(result.connected_head_before, L0);
    assert_eq!(result.remote_deploy_ref, D0);
    assert_eq!(result.deploy_ref, M0);
    assert_eq!(
        arguments(&git.calls[4]),
        ["merge-base", "--is-ancestor", L0, M0]
    );
    assert_eq!(
        arguments(&git.calls[5]),
        ["merge-base", "--is-ancestor", D0, M0]
    );
}

#[test]
fn unsafe_conflict_paths_are_withheld_while_nonempty_conflict_still_stops_sync() {
    let mut git = runner(vec![
        success(L0.as_bytes()),
        failed(9, TAINT.as_bytes()),
        success(D0.as_bytes()),
        success(b"../../synthetic-secret\0sections/safe.liquid\0".as_slice()),
    ]);

    let (result, error) = synchronize_connected_branch_with_runner(
        Path::new("/synthetic/connected"),
        BRANCH,
        &mut git,
    );

    assert!(error.is_some());
    assert_eq!(
        result.evidence["conflict_paths"],
        serde_json::json!(["sections/safe.liquid"])
    );
    assert_eq!(result.evidence["conflict_paths_withheld"], true);
    let encoded = serde_json::to_string(&result.evidence).expect("encode safe evidence");
    assert!(!encoded.contains("synthetic-secret"));
    assert!(!encoded.contains(TAINT));
}
