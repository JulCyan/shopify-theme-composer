use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use shopify_theme_composer::deploy::push::{
    PushGitCall, PushGitEnvironment, PushGitFamily, PushGitOutput, PushGitRunner,
    PushProcessContext, PushProcessError,
};
use shopify_theme_composer::deploy::theme_check::{
    freeze_theme_check_ratchet_baseline_with_runner, read_deploy_baseline_with_runner,
    read_theme_archive,
};
use shopify_theme_composer::deploy::{
    plan::{Plan, ThemeCheckMode},
    target::{RequestedTarget, Resolution, ResolutionStatus},
};
use tar::{Builder, EntryType, Header};

const M0: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[derive(Default)]
struct FakeGit {
    calls: Vec<PushGitCall>,
    outputs: VecDeque<PushGitOutput>,
}

impl PushGitRunner for FakeGit {
    fn run(&mut self, call: PushGitCall) -> PushGitOutput {
        self.calls.push(call);
        self.outputs.pop_front().expect("configured Git output")
    }
}

fn regular_header(mode: u32, size: usize) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(EntryType::Regular);
    header.set_mode(mode);
    header.set_size(u64::try_from(size).expect("fixture size"));
    header.set_cksum();
    header
}

fn baseline_archive() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut builder = Builder::new(&mut bytes);

        let mut directory = Header::new_gnu();
        directory.set_entry_type(EntryType::Directory);
        directory.set_mode(0o755);
        directory.set_size(0);
        directory.set_cksum();
        builder
            .append_data(&mut directory, "sections/", Cursor::new(Vec::<u8>::new()))
            .expect("directory entry");

        let first = b"section bytes";
        builder
            .append_data(
                &mut regular_header(0o644, first.len()),
                "sections/z.liquid",
                Cursor::new(first),
            )
            .expect("first file");

        builder
            .append_pax_extensions([("comment", b"synthetic".as_slice())])
            .expect("PAX header");
        let second = b"asset bytes";
        builder
            .append_data(
                &mut regular_header(0o711, second.len()),
                "assets/a.js",
                Cursor::new(second),
            )
            .expect("second file");
        builder.finish().expect("finish archive");
    }
    bytes
}

fn arguments(call: &PushGitCall) -> Vec<String> {
    call.arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

fn assert_caller_stdout_contract(call: &PushGitCall, root: &Path, context: &PushProcessContext) {
    assert_eq!(call.root, root);
    assert_eq!(call.family, PushGitFamily::StdoutOutput);
    assert_eq!(call.environment, PushGitEnvironment::Parent);
    assert_eq!(call.timeout, None);
    assert_eq!(call.wait_delay, None);
    assert_eq!(call.cwd, None);
    assert_eq!(&call.context, context);
}

#[test]
fn baseline_uses_m0_sorted_duplicate_roots_and_one_archive() {
    let root = Path::new("/synthetic/connected");
    let context = PushProcessContext::background();
    let mut git = FakeGit {
        outputs: VecDeque::from([
            PushGitOutput::success(b"sections\0assets\0assets\0".to_vec()),
            PushGitOutput::success(baseline_archive()),
        ]),
        ..FakeGit::default()
    };

    let frozen =
        read_deploy_baseline_with_runner(root, M0, &context, &mut git).expect("freeze baseline");
    assert_eq!(git.calls.len(), 2);
    assert_caller_stdout_contract(&git.calls[0], root, &context);
    assert_caller_stdout_contract(&git.calls[1], root, &context);
    assert_eq!(
        arguments(&git.calls[0]),
        ["ls-tree", "-z", "--name-only", M0]
    );
    assert_eq!(
        arguments(&git.calls[1]),
        [
            "archive",
            "--format=tar",
            M0,
            "--",
            "assets",
            "assets",
            "sections",
        ]
    );
    assert_eq!(
        frozen
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.mode, file.bytes.as_slice()))
            .collect::<Vec<_>>(),
        [
            ("sections/z.liquid", 0o100644, b"section bytes".as_slice()),
            ("assets/a.js", 0o100755, b"asset bytes".as_slice()),
        ]
    );
    assert!(frozen.root_sha256.is_some());
}

#[test]
fn invalid_commit_and_root_fail_before_later_children() {
    let root = Path::new("/synthetic/connected");
    let context = PushProcessContext::background();

    let mut invalid_commit = FakeGit::default();
    let error =
        read_deploy_baseline_with_runner(root, "not-a-full-commit", &context, &mut invalid_commit)
            .expect_err("full SHA required");
    assert_eq!(error.category(), "baseline-commit");
    assert!(invalid_commit.calls.is_empty());

    for roots in [b"README.md\0".to_vec(), Vec::new(), b"\0".to_vec()] {
        let mut git = FakeGit {
            outputs: VecDeque::from([PushGitOutput::success(roots)]),
            ..FakeGit::default()
        };
        let error = read_deploy_baseline_with_runner(root, M0, &context, &mut git)
            .expect_err("invalid roots must fail");
        assert_eq!(error.category(), "baseline-roots");
        assert_eq!(git.calls.len(), 1);
    }
}

#[test]
fn first_git_error_stops_archive_and_archive_error_stops_tar() {
    let root = Path::new("/synthetic/connected");
    let context = PushProcessContext::background();
    let mut roots_failure = FakeGit {
        outputs: VecDeque::from([PushGitOutput::failed(
            PushProcessError::Exit(Some(23)),
            b"tainted diagnostic".to_vec(),
        )]),
        ..FakeGit::default()
    };
    let error = read_deploy_baseline_with_runner(root, M0, &context, &mut roots_failure)
        .expect_err("roots child failure");
    assert_eq!(error.category(), "baseline-roots-process");
    assert_eq!(roots_failure.calls.len(), 1);
    assert!(!error.to_string().contains("tainted"));

    let mut archive_failure = FakeGit {
        outputs: VecDeque::from([
            PushGitOutput::success(b"assets\0".to_vec()),
            PushGitOutput::failed(
                PushProcessError::Exit(Some(29)),
                b"tainted archive diagnostic".to_vec(),
            ),
        ]),
        ..FakeGit::default()
    };
    let error = read_deploy_baseline_with_runner(root, M0, &context, &mut archive_failure)
        .expect_err("archive child failure");
    assert_eq!(error.category(), "baseline-archive-process");
    assert_eq!(archive_failure.calls.len(), 2);
    assert!(!error.to_string().contains("tainted"));
}

#[test]
fn tar_ignores_directory_and_pax_but_rejects_special_or_empty() {
    let files = read_theme_archive(&baseline_archive()).expect("accepted archive");
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].path, "sections/z.liquid");
    assert_eq!(files[1].path, "assets/a.js");

    let mut special = Vec::new();
    {
        let mut builder = Builder::new(&mut special);
        let mut header = Header::new_gnu();
        header.set_entry_type(EntryType::Symlink);
        header.set_mode(0o777);
        header.set_size(0);
        header.set_cksum();
        builder
            .append_data(&mut header, "assets/link", Cursor::new(Vec::<u8>::new()))
            .expect("special entry");
        builder.finish().expect("finish special archive");
    }
    let error = read_theme_archive(&special).expect_err("special entry must fail");
    assert_eq!(error.category(), "baseline-tar-entry");

    let mut empty = Vec::new();
    {
        let mut builder = Builder::new(&mut empty);
        let mut header = Header::new_gnu();
        header.set_entry_type(EntryType::Directory);
        header.set_mode(0o755);
        header.set_size(0);
        header.set_cksum();
        builder
            .append_data(&mut header, "assets/", Cursor::new(Vec::<u8>::new()))
            .expect("directory only");
        builder.finish().expect("finish empty archive");
    }
    let error = read_theme_archive(&empty).expect_err("no regular files");
    assert_eq!(error.category(), "baseline-tar-empty");
}

#[test]
fn baseline_git_call_arguments_are_os_strings_not_shell_text() {
    let root = PathBuf::from("/synthetic/connected path");
    let context = PushProcessContext::background();
    let mut git = FakeGit {
        outputs: VecDeque::from([
            PushGitOutput::success(b"assets\0".to_vec()),
            PushGitOutput::success(baseline_archive()),
        ]),
        ..FakeGit::default()
    };
    read_deploy_baseline_with_runner(&root, M0, &context, &mut git).expect("baseline");
    assert!(
        git.calls
            .iter()
            .flat_map(|call| call.arguments.iter())
            .all(|argument| argument != &OsString::from("git -C"))
    );
    assert_eq!(git.calls[0].root, root);
}

#[test]
fn ratchet_baseline_binds_plan_m0_not_remote_d0_or_other_lineage_refs() {
    let d0 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let plan = Plan {
        project_root: PathBuf::from("/synthetic/project"),
        store: "alpha-store".to_owned(),
        source_class: "dev".to_owned(),
        feature_slug: "default".to_owned(),
        feature_slug_source: "default-feature-slug".to_owned(),
        source_branch_gate: None,
        deploy_branch: "deploy/dev/store/default".to_owned(),
        dist_root: "/synthetic/project/dist/alpha-store".to_owned(),
        connected_root: "/synthetic/connected".to_owned(),
        connected_origin: Vec::new(),
        connected_push_urls: Vec::new(),
        theme_check_mode: ThemeCheckMode::Pre,
        theme_check_config_path: "config/theme-check.deploy.yml".to_owned(),
        requested_target: RequestedTarget {
            store: "alpha-store".to_owned(),
            store_label: "Alpha Store".to_owned(),
            shopify_store: "example.myshopify.com".to_owned(),
            source_class: "dev".to_owned(),
            expected_name: String::new(),
            target_theme_id: String::new(),
            target_theme_name: String::new(),
            expected_role: String::new(),
            expected_connected_branch: "deploy/dev/store/default".to_owned(),
        },
        target_resolution: Resolution {
            status: ResolutionStatus::Resolved,
            binding_matched: false,
            summary: "synthetic".to_owned(),
            error: None,
        },
        target: None,
        binding_matched: false,
        readback_paths: Vec::new(),
        steps: Vec::new(),
        remote_write: true,
        requires_confirm: false,
        live_write: false,
        publish_invoked: false,
        cannot_claim: Vec::new(),
        deploy_ref: M0.to_owned(),
        remote_deploy_ref: d0.to_owned(),
        connected_head_before: d0.to_owned(),
        run_id: "run-001".to_owned(),
    };
    let context = PushProcessContext::background();
    let mut git = FakeGit {
        outputs: VecDeque::from([
            PushGitOutput::success(b"assets\0".to_vec()),
            PushGitOutput::success(baseline_archive()),
        ]),
        ..FakeGit::default()
    };

    let baseline = freeze_theme_check_ratchet_baseline_with_runner(&plan, &context, &mut git)
        .expect("ratchet M0 baseline");
    assert_eq!(baseline.commit, M0);
    assert_eq!(
        arguments(&git.calls[0]),
        ["ls-tree", "-z", "--name-only", M0]
    );
    assert_eq!(arguments(&git.calls[1])[2], M0);
    assert!(
        git.calls
            .iter()
            .flat_map(|call| call.arguments.iter())
            .all(|argument| argument != d0)
    );
}
