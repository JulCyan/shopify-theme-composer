#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use shopify_theme_composer::deploy::runtime::{RuntimeClock, RuntimeInstant};
use shopify_theme_composer::deploy::source::{
    BeginRunOptions, RUNTIME_PATH_BINDING_LIMITATION, SourceProvenance, SourceState,
    begin_runtime_with_git_and_clock, inspect_source_with_git, with_runtime_path_limitation,
};

const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct FakeGit {
    directory: tempfile::TempDir,
    executable: PathBuf,
}

struct CountingClock {
    count: Arc<AtomicUsize>,
    instant: RuntimeInstant,
}

impl RuntimeClock for CountingClock {
    fn now(&mut self) -> Result<RuntimeInstant, String> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(self.instant)
    }
}

impl FakeGit {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("create fake Git directory");
        let executable = directory.path().join("git");
        fs::write(
            &executable,
            r#"#!/bin/sh
set -u
fixture_dir=${0%/*}
if IFS= read -r ignored; then
  stdin_state=data
else
  stdin_state=eof
fi
printf '%s\t%s\t%s\t%s\n' "$1" "$3" "${4-}" "$stdin_state" >> "$fixture_dir/log"
mode=$(command cat "$fixture_dir/mode")
case "$3" in
  rev-parse)
    command cat "$fixture_dir/rev"
    if [ "$mode" = rev-error ]; then
      printf '%s\n' 'tainted-source-output' >&2
      exit 23
    fi
    ;;
  status)
    command cat "$fixture_dir/status"
    if [ "$mode" = status-error ]; then
      printf '%s\n' 'tainted-source-output' >&2
      exit 24
    fi
    ;;
  symbolic-ref)
    printf '%s\n' 'tainted-branch-output'
    printf '%s\n' 'tainted-source-output' >&2
    if [ "$mode" = branch-error ]; then
      exit 1
    fi
    ;;
  *) exit 91 ;;
esac
"#,
        )
        .expect("write fake Git");
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
            .expect("make fake Git executable");
        let fake = Self {
            directory,
            executable,
        };
        fake.set_mode("success");
        fake.set_rev(format!("\u{205f}{COMMIT}\u{3000}\n").as_bytes());
        fake.set_status(b"");
        fake.clear_log();
        fake
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn set_mode(&self, mode: &str) {
        fs::write(self.root().join("mode"), mode).expect("write fake mode");
    }

    fn set_rev(&self, bytes: &[u8]) {
        fs::write(self.root().join("rev"), bytes).expect("write fake rev output");
    }

    fn set_status(&self, bytes: &[u8]) {
        fs::write(self.root().join("status"), bytes).expect("write fake status output");
    }

    fn clear_log(&self) {
        fs::write(self.root().join("log"), b"").expect("clear fake log");
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.root().join("log"))
            .expect("read fake log")
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

#[test]
fn inspect_source_uses_exact_three_child_policy_and_raw_status_length() {
    let fake = FakeGit::new();
    fake.set_status(b" \n");

    let source =
        inspect_source_with_git(fake.root(), &fake.executable).expect("inspect synthetic source");

    assert_eq!(source.commit, COMMIT);
    assert!(
        source.worktree_dirty,
        "whitespace-only status is still dirty"
    );
    assert!(!source.detached);
    assert_eq!(
        fake.log(),
        [
            "-C\trev-parse\tHEAD\teof",
            "-C\tstatus\t--porcelain\teof",
            "-C\tsymbolic-ref\t--quiet\teof",
        ]
    );
}

#[test]
fn rev_and_status_errors_stop_at_one_or_two_children_without_tainted_output() {
    for (mode, calls) in [("rev-error", 1), ("status-error", 2)] {
        let fake = FakeGit::new();
        fake.set_mode(mode);
        fake.clear_log();
        let error = inspect_source_with_git(fake.root(), &fake.executable)
            .expect_err("configured source inspection failure");
        assert_eq!(fake.log().len(), calls, "{mode}");
        assert!(!error.to_string().contains("tainted-source-output"));
        assert!(!error.to_string().contains(COMMIT));
    }
}

#[test]
fn branch_failure_is_successful_detached_state_after_three_children() {
    let fake = FakeGit::new();
    fake.set_mode("branch-error");

    let source = inspect_source_with_git(fake.root(), &fake.executable)
        .expect("branch failure only means detached");

    assert_eq!(source.commit, COMMIT);
    assert!(!source.worktree_dirty);
    assert!(source.detached);
    assert_eq!(fake.log().len(), 3);
}

#[test]
fn provenance_fallback_and_runtime_path_suffix_use_closed_ordered_vectors() {
    const REMOTE: &str = "Shopify remote state was not read back by this local run";
    const DIRTY: &str = "source worktree was dirty when the runtime run began";
    const DETACHED: &str = "source HEAD was detached when the runtime run began";

    for (dirty, detached, expected) in [
        (false, false, vec![REMOTE]),
        (true, false, vec![REMOTE, DIRTY]),
        (false, true, vec![REMOTE, DETACHED]),
        (true, true, vec![REMOTE, DIRTY, DETACHED]),
    ] {
        let provenance = SourceProvenance::from_inspection(Ok(SourceState {
            commit: COMMIT.to_owned(),
            worktree_dirty: dirty,
            detached,
        }));
        assert_eq!(provenance.cannot_claim, expected, "{dirty}/{detached}");
    }

    let unavailable =
        SourceProvenance::from_inspection(Err("synthetic inspection failure".to_owned()));
    assert_eq!(unavailable.source.commit, "0".repeat(40));
    assert!(unavailable.source.worktree_dirty);
    assert!(unavailable.source.detached);
    assert_eq!(
        unavailable.cannot_claim,
        [
            REMOTE,
            "source commit unavailable because the project root is not a Git worktree",
            DIRTY,
            DETACHED,
        ]
    );

    assert_eq!(
        with_runtime_path_limitation(vec![
            "first".to_owned(),
            RUNTIME_PATH_BINDING_LIMITATION.to_owned(),
            "first".to_owned(),
            "second".to_owned(),
        ]),
        ["first", "second", RUNTIME_PATH_BINDING_LIMITATION,]
    );
}

fn write_registry(root: &Path) {
    fs::write(
        root.join("stores-config.yaml"),
        "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/theme\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n",
    )
    .expect("write neutral registry");
}

fn begin_options(root: &Path, run_id: &str) -> BeginRunOptions {
    BeginRunOptions {
        root: root.to_path_buf(),
        capability: "deploy-plan".to_owned(),
        store_id: "alpha-store".to_owned(),
        run_id: run_id.to_owned(),
        remote_write: false,
    }
}

fn runtime_instant() -> RuntimeInstant {
    RuntimeInstant::from_unix(1_777_424_496, 0).expect("valid runtime instant")
}

#[test]
fn begin_runtime_projects_rev_error_but_noncanonical_success_fails_after_full_prelude() {
    let fallback = FakeGit::new();
    write_registry(fallback.root());
    fallback.set_mode("rev-error");
    fallback.clear_log();
    let fallback_clock_calls = Arc::new(AtomicUsize::new(0));
    let begun = begin_runtime_with_git_and_clock(
        begin_options(fallback.root(), "fallback-run"),
        &fallback.executable,
        Box::new(CountingClock {
            count: fallback_clock_calls.clone(),
            instant: runtime_instant(),
        }),
    )
    .expect("inspection failure projects safe fallback and continues");
    assert_eq!(fallback.log().len(), 1);
    assert_eq!(fallback_clock_calls.load(Ordering::SeqCst), 1);
    assert_eq!(begun.run.source_commit(), "0".repeat(40));
    assert!(begun.run.source_worktree_dirty());
    assert!(begun.run.source_detached());
    assert_eq!(begun.provenance.cannot_claim.len(), 4);

    let noncanonical = FakeGit::new();
    write_registry(noncanonical.root());
    noncanonical.set_rev(b"not-a-canonical-commit\n");
    noncanonical.clear_log();
    let generation_clock_calls = Arc::new(AtomicUsize::new(0));
    let error = begin_runtime_with_git_and_clock(
        begin_options(noncanonical.root(), ""),
        &noncanonical.executable,
        Box::new(CountingClock {
            count: generation_clock_calls.clone(),
            instant: runtime_instant(),
        }),
    )
    .expect_err("noncanonical successful revision must fail the later SHA gate");
    assert!(error.to_string().contains("full lowercase SHA"));
    assert_eq!(noncanonical.log().len(), 3);
    assert_eq!(generation_clock_calls.load(Ordering::SeqCst), 1);
    assert!(!noncanonical.root().join(".runtime").exists());
}
