use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use shopify_theme_composer::composition::tree::{FrozenFile, FrozenTree, root_hash};
use shopify_theme_composer::deploy::lineage::LineageOutcome;
use shopify_theme_composer::deploy::plan::{
    HeadIdentityKind, Plan, PlanOptions, SourceBranchGate, SourceBranchGateStatus, StepId,
    ThemeCheckMode, build_plan_with_executable,
};
use shopify_theme_composer::deploy::push::PushProcessContext;
use shopify_theme_composer::deploy::readback::FrozenDeployBindingOptions;
use shopify_theme_composer::deploy::target::{RequestedTarget, Resolution, ResolutionStatus};
use shopify_theme_composer::deploy::theme_check::{
    SystemThemeCheckInputRuntime, ThemeCheckCandidateAuthority, ThemeCheckConfigSource,
    ThemeCheckError, ThemeCheckInputRuntime, ThemeCheckOutput,
    freeze_theme_check_inputs_with_runtime, rewrite_theme_check_command,
    verify_theme_check_inputs_stable_with_runtime,
};

const SOURCE_COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DEPLOY_COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const LINEAGE_COMMIT: &str = "cccccccccccccccccccccccccccccccccccccccc";
const ARTIFACT_COMMIT: &str = "dddddddddddddddddddddddddddddddddddddddd";

fn file(path: &str, body: &[u8], mode: u32) -> FrozenFile {
    FrozenFile {
        path: path.to_owned(),
        bytes: body.to_vec(),
        mode,
    }
}

fn tree(files: Vec<FrozenFile>) -> FrozenTree {
    let hash = root_hash(&files).expect("fixture root hash");
    FrozenTree {
        files,
        root_sha256: Some(hash),
    }
}

fn source_gate() -> SourceBranchGate {
    SourceBranchGate {
        expected_branch: "dev".to_owned(),
        current_branch: Some("dev".to_owned()),
        current_branch_matched: true,
        origin_ref: "origin/dev".to_owned(),
        head: Some(SOURCE_COMMIT.to_owned()),
        origin_head: Some(SOURCE_COMMIT.to_owned()),
        head_identity_kind: HeadIdentityKind::CanonicalPair,
        head_matches_origin: true,
        worktree_clean: true,
        ahead_count: 0,
        behind_count: 0,
        main_origin_ref: None,
        main_head: None,
        main_head_canonical: None,
        main_ancestor: None,
        status: SourceBranchGateStatus::Passed,
    }
}

fn plan(project_root: &Path, config: &str) -> Plan {
    let mut plan = build_plan_with_executable(
        PlanOptions {
            root: project_root.to_path_buf(),
            store: "alpha-store".to_owned(),
            source_class: "dev".to_owned(),
            feature_slug: "default".to_owned(),
            feature_slug_source: "default-feature-slug".to_owned(),
            deploy_branch: "deploy/dev/store/default".to_owned(),
            dist_root: PathBuf::from("dist/alpha-store"),
            connected_root: PathBuf::from("connected"),
            connected_origin: Vec::new(),
            connected_push_urls: Vec::new(),
            deploy_ref: DEPLOY_COMMIT.to_owned(),
            remote_write: false,
            requires_confirm: false,
            theme_check_mode: ThemeCheckMode::Pre,
            theme_check_config_path: config.to_owned(),
            requested_target: RequestedTarget {
                store: "alpha-store".to_owned(),
                store_label: "Alpha Store".to_owned(),
                shopify_store: "example.myshopify.com".to_owned(),
                source_class: "dev".to_owned(),
                expected_name: "Shopify Theme Composer Development - Alpha Store".to_owned(),
                target_theme_id: String::new(),
                target_theme_name: String::new(),
                expected_role: String::new(),
                expected_connected_branch: "deploy/dev/store/default".to_owned(),
            },
            target_resolution: None,
            target: None,
            source_branch_gate: Some(source_gate()),
            run_id: "run-001".to_owned(),
        },
        "/opt/bin/shopify-theme-composer",
    )
    .expect("fixture plan");
    plan.remote_write = true;
    plan.target_resolution = Resolution {
        status: ResolutionStatus::Resolved,
        binding_matched: false,
        summary: "synthetic target".to_owned(),
        error: None,
    };
    plan
}

fn theme_check_command(plan: &Plan) -> Vec<String> {
    plan.steps
        .iter()
        .find(|step| step.id == StepId::ThemeCheck)
        .expect("Theme Check step")
        .command
        .clone()
}

#[derive(Clone)]
struct FakeInputRuntime {
    calls: Vec<&'static str>,
    local_tree: FrozenTree,
    local_hashes: VecDeque<Result<String, ThemeCheckError>>,
    baseline_trees: VecDeque<Result<FrozenTree, ThemeCheckError>>,
    config_reads: VecDeque<Result<Vec<u8>, ThemeCheckError>>,
    authoritative: Result<Vec<u8>, ThemeCheckError>,
    binding_error: Option<ThemeCheckError>,
}

impl FakeInputRuntime {
    fn passing(candidate: FrozenTree, config: &[u8]) -> Self {
        let root = candidate
            .root_sha256
            .clone()
            .expect("candidate fixture hash");
        Self {
            calls: Vec::new(),
            local_tree: candidate,
            local_hashes: VecDeque::from([Ok(root)]),
            baseline_trees: VecDeque::new(),
            config_reads: VecDeque::from([Ok(config.to_vec()), Ok(config.to_vec())]),
            authoritative: Ok(config.to_vec()),
            binding_error: None,
        }
    }
}

impl ThemeCheckInputRuntime for FakeInputRuntime {
    fn freeze_local_candidate(
        &mut self,
        _project_root: &Path,
        _dist_root: &Path,
    ) -> Result<FrozenTree, ThemeCheckError> {
        self.calls.push("candidate:freeze-local");
        Ok(self.local_tree.clone())
    }

    fn hash_local_candidate(
        &mut self,
        _project_root: &Path,
        _dist_root: &Path,
    ) -> Result<String, ThemeCheckError> {
        self.calls.push("candidate:hash-local");
        self.local_hashes
            .pop_front()
            .expect("configured local hash result")
    }

    fn validate_governed_candidate(
        &mut self,
        _options: &FrozenDeployBindingOptions,
    ) -> Result<(), ThemeCheckError> {
        self.calls.push("candidate:binding");
        match self.binding_error.clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn freeze_deploy_commit(
        &mut self,
        _connected_root: &Path,
        _commit: &str,
        _context: &PushProcessContext,
    ) -> Result<FrozenTree, ThemeCheckError> {
        self.calls.push("candidate:archive");
        self.baseline_trees
            .pop_front()
            .expect("configured baseline tree result")
    }

    fn read_config(&mut self, _path: &Path) -> Result<Vec<u8>, ThemeCheckError> {
        self.calls.push("config:read");
        self.config_reads
            .pop_front()
            .expect("configured config read result")
    }

    fn read_authoritative_config(
        &mut self,
        _project_root: &Path,
        _commit: &str,
        _relative_path: &str,
    ) -> Result<Vec<u8>, ThemeCheckError> {
        self.calls.push("config:authority");
        self.authoritative.clone()
    }
}

#[test]
fn canonical_plan_command_only_rewrites_snapshot_values_and_output() {
    let root = Path::new("/synthetic/project");
    let plan = plan(root, "");
    let canonical = theme_check_command(&plan);
    let theme_root = Path::new("/tmp/frozen/theme");
    let config = Path::new("/tmp/frozen/theme-check.deploy.yml");

    assert_eq!(
        rewrite_theme_check_command(
            &plan,
            &canonical,
            theme_root,
            config,
            ThemeCheckOutput::Text,
        )
        .expect("text rewrite"),
        vec![
            "shopify",
            "theme",
            "check",
            "--path",
            "/tmp/frozen/theme",
            "--config",
            "/tmp/frozen/theme-check.deploy.yml",
            "--fail-level",
            "error",
            "--no-color",
            "--output",
            "text",
        ]
    );
    let json = rewrite_theme_check_command(
        &plan,
        &canonical,
        theme_root,
        config,
        ThemeCheckOutput::Json,
    )
    .expect("JSON rewrite");
    assert_eq!(json.last().map(String::as_str), Some("json"));
    for index in 0..canonical.len() {
        if matches!(index, 4 | 6 | 11) {
            assert_ne!(json[index], canonical[index]);
        } else {
            assert_eq!(json[index], canonical[index]);
        }
    }

    for mutant in [
        {
            let mut value = canonical.clone();
            value.push("--extra".to_owned());
            value
        },
        {
            let mut value = canonical.clone();
            value.swap(7, 9);
            value
        },
        {
            let mut value = canonical.clone();
            value[11] = "json".to_owned();
            value
        },
    ] {
        assert!(
            rewrite_theme_check_command(
                &plan,
                &mutant,
                theme_root,
                config,
                ThemeCheckOutput::Text,
            )
            .is_err(),
            "noncanonical command must fail: {mutant:?}"
        );
    }
}

#[test]
fn default_and_absolute_same_config_use_local_then_git_authority() {
    let project = Path::new("/synthetic/project");
    let candidate = tree(vec![file("sections/main.liquid", b"main", 0o100644)]);
    let expected_hash = candidate.root_sha256.clone().expect("root hash");

    for explicit in [false, true] {
        let config_path = project.join("config/theme-check.deploy.yml");
        let config_flag = if explicit {
            config_path.to_str().expect("UTF-8 fixture")
        } else {
            ""
        };
        let plan = plan(project, config_flag);
        let command = theme_check_command(&plan);
        let authority = ThemeCheckCandidateAuthority::DeployArtifact {
            artifact_root_sha256: expected_hash.clone(),
        };
        let mut runtime = FakeInputRuntime::passing(candidate.clone(), b"root: .\n");

        let frozen =
            freeze_theme_check_inputs_with_runtime(&plan, &command, &authority, &mut runtime)
                .expect("freeze inputs");
        assert_eq!(frozen.config_path, config_path);
        assert_eq!(frozen.config_source, ThemeCheckConfigSource::SourceCommit);
        assert_eq!(frozen.config_source_commit.as_deref(), Some(SOURCE_COMMIT));
        assert_eq!(
            runtime.calls,
            ["candidate:freeze-local", "config:read", "config:authority"]
        );

        verify_theme_check_inputs_stable_with_runtime(&plan, &authority, &frozen, &mut runtime)
            .expect("stable inputs");
        assert_eq!(
            runtime.calls,
            [
                "candidate:freeze-local",
                "config:read",
                "config:authority",
                "candidate:hash-local",
                "config:read",
            ]
        );
    }
}

#[test]
fn different_absolute_config_is_tooling_and_candidate_drift_wins_final_precedence() {
    let project = Path::new("/synthetic/project");
    let tooling = "/synthetic/tooling/theme-check.yml";
    let plan = plan(project, tooling);
    let command = theme_check_command(&plan);
    let candidate = tree(vec![file("layout/theme.liquid", b"theme", 0o100644)]);
    let expected_hash = candidate.root_sha256.clone().expect("root hash");
    let authority = ThemeCheckCandidateAuthority::DeployArtifact {
        artifact_root_sha256: expected_hash,
    };
    let mut runtime = FakeInputRuntime::passing(candidate, b"root: .\n");
    runtime.local_hashes = VecDeque::from([Ok("f".repeat(64))]);

    let frozen = freeze_theme_check_inputs_with_runtime(&plan, &command, &authority, &mut runtime)
        .expect("freeze tooling inputs");
    assert_eq!(
        frozen.config_source,
        ThemeCheckConfigSource::ExplicitToolingPath
    );
    assert_eq!(frozen.config_source_commit, None);
    assert_eq!(runtime.calls, ["candidate:freeze-local", "config:read"]);

    let error =
        verify_theme_check_inputs_stable_with_runtime(&plan, &authority, &frozen, &mut runtime)
            .expect_err("candidate drift must fail");
    assert_eq!(error.category(), "candidate-drift");
    assert_eq!(
        runtime.calls,
        [
            "candidate:freeze-local",
            "config:read",
            "candidate:hash-local"
        ]
    );
}

#[test]
fn initial_local_config_failure_precedes_default_git_authority() {
    let project = Path::new("/synthetic/project");
    let plan = plan(project, "");
    let command = theme_check_command(&plan);
    let candidate = tree(vec![file("assets/app.js", b"app", 0o100644)]);
    let authority = ThemeCheckCandidateAuthority::DeployArtifact {
        artifact_root_sha256: candidate.root_sha256.clone().expect("root hash"),
    };
    let mut runtime = FakeInputRuntime::passing(candidate, b"root: .\n");
    runtime.config_reads = VecDeque::from([Err(ThemeCheckError::new(
        "config-read",
        "read Theme Check config",
    ))]);

    let error = freeze_theme_check_inputs_with_runtime(&plan, &command, &authority, &mut runtime)
        .expect_err("local read must fail");
    assert_eq!(error.category(), "config-read");
    assert_eq!(runtime.calls, ["candidate:freeze-local", "config:read"]);
}

#[test]
fn final_local_config_reread_failure_follows_candidate_revalidation() {
    let project = Path::new("/synthetic/project");
    let plan = plan(project, "/synthetic/tooling/theme-check.yml");
    let command = theme_check_command(&plan);
    let candidate = tree(vec![file("assets/app.js", b"app", 0o100644)]);
    let authority = ThemeCheckCandidateAuthority::DeployArtifact {
        artifact_root_sha256: candidate.root_sha256.clone().expect("root hash"),
    };
    let mut runtime = FakeInputRuntime::passing(candidate, b"root: .\n");
    runtime.config_reads = VecDeque::from([
        Ok(b"root: .\n".to_vec()),
        Err(ThemeCheckError::new(
            "config-read",
            "read Theme Check config",
        )),
    ]);

    let frozen = freeze_theme_check_inputs_with_runtime(&plan, &command, &authority, &mut runtime)
        .expect("freeze inputs before final reread failure");
    let error =
        verify_theme_check_inputs_stable_with_runtime(&plan, &authority, &frozen, &mut runtime)
            .expect_err("final config reread must fail");

    assert_eq!(error.category(), "config-read");
    assert_eq!(error.to_string(), "read Theme Check config");
    assert_eq!(
        runtime.calls,
        [
            "candidate:freeze-local",
            "config:read",
            "candidate:hash-local",
            "config:read",
        ]
    );
}

#[test]
fn governed_candidate_revalidates_binding_and_archive_before_config() {
    let project = Path::new("/synthetic/project");
    let plan = plan(project, "/synthetic/tooling/theme-check.yml");
    let command = theme_check_command(&plan);
    let governed_tree = tree(vec![file(
        "templates/product.json",
        br#"{"sections":{}}"#,
        0o100755,
    )]);
    let authority = ThemeCheckCandidateAuthority::GovernedDeployCommit {
        deploy_commit: DEPLOY_COMMIT.to_owned(),
        lineage_commit: LINEAGE_COMMIT.to_owned(),
        artifact_commit: ARTIFACT_COMMIT.to_owned(),
        outcome: LineageOutcome::Merged,
        context: PushProcessContext::background(),
    };
    let mut runtime = FakeInputRuntime::passing(governed_tree.clone(), b"root: .\n");
    runtime.baseline_trees = VecDeque::from([Ok(governed_tree.clone()), Ok(governed_tree)]);

    let frozen = freeze_theme_check_inputs_with_runtime(&plan, &command, &authority, &mut runtime)
        .expect("freeze governed inputs");
    assert_eq!(frozen.candidate.commit, DEPLOY_COMMIT);
    assert_eq!(
        runtime.calls,
        ["candidate:binding", "candidate:archive", "config:read"]
    );

    verify_theme_check_inputs_stable_with_runtime(&plan, &authority, &frozen, &mut runtime)
        .expect("stable governed inputs");
    assert_eq!(
        runtime.calls,
        [
            "candidate:binding",
            "candidate:archive",
            "config:read",
            "candidate:binding",
            "candidate:archive",
            "config:read",
        ]
    );
}

#[cfg(unix)]
#[test]
fn system_plain_config_reads_follow_symlink_and_accept_non_directory_special_file() {
    use std::fs;
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().expect("temp project");
    let project = temp.path();
    fs::create_dir_all(project.join("dist/alpha-store/assets")).expect("theme dirs");
    fs::write(project.join("dist/alpha-store/assets/app.js"), b"app").expect("theme file");
    fs::create_dir_all(project.join("tooling")).expect("tooling dir");
    let real_config = project.join("tooling/real.yml");
    let linked_config = project.join("tooling/linked.yml");
    fs::write(&real_config, b"root: .\n").expect("real config");
    symlink(&real_config, &linked_config).expect("config symlink");

    let linked = linked_config.to_str().expect("UTF-8 fixture");
    let linked_plan = plan(project, linked);
    let command = theme_check_command(&linked_plan);
    let candidate = shopify_theme_composer::composition::tree::freeze_tree(
        &project.join("dist/alpha-store"),
        shopify_theme_composer::composition::tree::TreeKind::Source,
    )
    .expect("candidate fixture");
    let authority = ThemeCheckCandidateAuthority::DeployArtifact {
        artifact_root_sha256: candidate.root_sha256.expect("candidate root"),
    };
    let mut runtime = SystemThemeCheckInputRuntime::default();
    let frozen =
        freeze_theme_check_inputs_with_runtime(&linked_plan, &command, &authority, &mut runtime)
            .expect("plain symlink read");
    assert_eq!(frozen.config_bytes, b"root: .\n");

    fs::write(&real_config, b"changed: true\n").expect("replace config bytes");
    let error = verify_theme_check_inputs_stable_with_runtime(
        &linked_plan,
        &authority,
        &frozen,
        &mut runtime,
    )
    .expect_err("plain reread must observe replacement");
    assert_eq!(error.category(), "config-drift");

    if Path::new("/dev/null").exists() {
        let special_plan = plan(project, "/dev/null");
        let special_command = theme_check_command(&special_plan);
        let candidate = shopify_theme_composer::composition::tree::freeze_tree(
            &project.join("dist/alpha-store"),
            shopify_theme_composer::composition::tree::TreeKind::Source,
        )
        .expect("candidate fixture");
        let authority = ThemeCheckCandidateAuthority::DeployArtifact {
            artifact_root_sha256: candidate.root_sha256.expect("candidate root"),
        };
        let special = freeze_theme_check_inputs_with_runtime(
            &special_plan,
            &special_command,
            &authority,
            &mut runtime,
        )
        .expect("plain reader does not impose a regular-file gate");
        assert!(special.config_bytes.is_empty());
    }
}
