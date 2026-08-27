use std::path::PathBuf;

use serde::Serialize;
use shopify_theme_composer::deploy::encoding::{RuntimeTrace, encode_with_runtime};
use shopify_theme_composer::deploy::plan::{
    HeadIdentityKind, INITIAL_CANNOT_CLAIM, PlanOptions, SourceBranchGate, SourceBranchGateStatus,
    StepId, ThemeCheckMode, build_plan_with_executable, format_command, readback_command,
};
use shopify_theme_composer::deploy::target::{
    RequestedTarget, Resolution, ResolutionStatus, Target,
};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn requested_target() -> RequestedTarget {
    RequestedTarget {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: "dev".to_owned(),
        expected_name: "Shopify Theme Composer Development - Alpha Store".to_owned(),
        target_theme_id: String::new(),
        target_theme_name: String::new(),
        expected_role: String::new(),
        expected_connected_branch: "deploy/dev/store/default".to_owned(),
    }
}

fn passed_gate() -> SourceBranchGate {
    SourceBranchGate {
        expected_branch: "dev".to_owned(),
        current_branch: Some("dev".to_owned()),
        current_branch_matched: true,
        origin_ref: "origin/dev".to_owned(),
        head: Some(SHA_A.to_owned()),
        origin_head: Some(SHA_A.to_owned()),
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

fn base_options(mode: ThemeCheckMode) -> PlanOptions {
    PlanOptions {
        root: PathBuf::from("/project/./theme/.."),
        store: "alpha-store".to_owned(),
        source_class: "dev".to_owned(),
        feature_slug: "default".to_owned(),
        feature_slug_source: "default-feature-slug".to_owned(),
        deploy_branch: "deploy/dev/store/default".to_owned(),
        dist_root: PathBuf::new(),
        connected_root: PathBuf::new(),
        connected_origin: b"credential-bearing-fetch-url".to_vec(),
        connected_push_urls: vec![b"credential-bearing-push-url".to_vec()],
        deploy_ref: String::new(),
        remote_write: false,
        requires_confirm: false,
        theme_check_mode: mode,
        theme_check_config_path: String::new(),
        requested_target: requested_target(),
        target_resolution: None,
        target: None,
        source_branch_gate: Some(passed_gate()),
        run_id: "run-001".to_owned(),
    }
}

#[test]
fn three_theme_check_modes_have_exact_order_flags_and_summaries() {
    let cases = [
        (
            ThemeCheckMode::None,
            vec![
                StepId::DeployBranchSync,
                StepId::Artifact,
                StepId::ArtifactLineageMerge,
                StepId::Push,
                StepId::Readback,
            ],
        ),
        (
            ThemeCheckMode::Pre,
            vec![
                StepId::DeployBranchSync,
                StepId::Artifact,
                StepId::ArtifactLineageMerge,
                StepId::ThemeCheck,
                StepId::Push,
                StepId::Readback,
            ],
        ),
        (
            ThemeCheckMode::Post,
            vec![
                StepId::DeployBranchSync,
                StepId::Artifact,
                StepId::ArtifactLineageMerge,
                StepId::Push,
                StepId::Readback,
                StepId::ThemeCheck,
            ],
        ),
    ];

    for (mode, expected_ids) in cases {
        let plan =
            build_plan_with_executable(base_options(mode), "/opt/bin/shopify-theme-composer")
                .expect("plan");
        assert_eq!(
            plan.steps.iter().map(|step| step.id).collect::<Vec<_>>(),
            expected_ids
        );
        assert_eq!(
            plan.steps
                .iter()
                .filter(|step| step.remote_write)
                .map(|step| step.id)
                .collect::<Vec<_>>(),
            vec![StepId::Push]
        );
        assert!(plan.steps.iter().all(|step| step.required));
    }

    let pre = build_plan_with_executable(
        base_options(ThemeCheckMode::Pre),
        "/opt/bin/shopify-theme-composer",
    )
    .expect("pre plan");
    assert_eq!(
        pre.steps
            .iter()
            .map(|step| step.summary.as_str())
            .collect::<Vec<_>>(),
        vec![
            "Synchronize the connected deploy branch with native git pull",
            "Materialize and validate the deploy-ready Shopify theme artifact",
            "Create the governed artifact commit and native two-parent deploy merge",
            "Run Shopify Theme Check against the exact governed deploy candidate before push",
            "Push the exact governed deploy merge SHA with a non-force refspec",
            "Pull scoped Shopify theme paths and compare exact governed bytes",
        ]
    );
}

#[test]
fn commands_are_structured_and_readback_theme_precedence_is_exact() {
    let executable = "/opt/bin/shopify-theme-composer";
    let plan =
        build_plan_with_executable(base_options(ThemeCheckMode::Pre), executable).expect("plan");
    assert_eq!(
        plan.steps[0].command,
        vec![
            "git",
            "-C",
            "<connected-root>",
            "pull",
            "--no-rebase",
            "--no-edit",
            "origin",
            "deploy/dev/store/default",
        ]
    );
    assert_eq!(plan.steps[1].command[0], executable);
    assert_eq!(plan.steps[1].command[1], "deploy-plan");
    assert_eq!(plan.steps[2].command[0], executable);
    assert_eq!(plan.steps[2].command[1], "deploy-lineage-merge");
    assert_eq!(
        plan.steps[3].command,
        vec![
            "shopify",
            "theme",
            "check",
            "--path",
            "/project/dist/alpha-store",
            "--config",
            "config/theme-check.deploy.yml",
            "--fail-level",
            "error",
            "--no-color",
            "--output",
            "text",
        ]
    );
    assert_eq!(
        plan.steps[4].command,
        vec![
            "git",
            "-C",
            "<connected-root>",
            "push",
            "origin",
            "<deploy-merge-sha>:refs/heads/deploy/dev/store/default",
        ]
    );
    assert_eq!(
        plan.steps[5].command,
        vec![
            "shopify",
            "theme",
            "pull",
            "--store",
            "example.myshopify.com",
            "--theme",
            "<resolved-target-theme-id>",
            "--only",
            "<deploy-merge-readback-paths>",
            "--path",
            "<temp-readback>",
            "--force",
        ]
    );

    let mut variants = Vec::new();
    let mut resolved = plan.clone();
    resolved.target = Some(Target {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        theme_id: "1001".to_owned(),
        theme_name: "Resolved".to_owned(),
        expected_name: String::new(),
        role: "unpublished".to_owned(),
        connected_branch: "deploy/dev/store/default".to_owned(),
        binding_matched: false,
        preview_url: String::new(),
        editor_url: String::new(),
    });
    resolved.requested_target.target_theme_id = "requested-id".to_owned();
    resolved.requested_target.target_theme_name = "requested-name".to_owned();
    variants.push((resolved, "1001"));

    let mut requested_id = plan.clone();
    requested_id.requested_target.target_theme_id = "requested-id".to_owned();
    requested_id.requested_target.target_theme_name = "requested-name".to_owned();
    variants.push((requested_id, "requested-id"));

    let mut requested_name = plan.clone();
    requested_name.requested_target.target_theme_name = "requested-name".to_owned();
    variants.push((requested_name, "requested-name"));
    variants.push((plan.clone(), "<resolved-target-theme-id>"));

    for (variant, expected_theme) in variants {
        let command = readback_command(
            &variant,
            &[
                "templates/product.json".to_owned(),
                "assets/app.js".to_owned(),
            ],
        );
        assert_eq!(command[6], expected_theme);
        assert_eq!(
            &command[7..],
            [
                "--only",
                "templates/product.json",
                "--only",
                "assets/app.js",
                "--path",
                "<temp-readback>",
                "--force",
            ]
        );
    }
}

#[test]
fn dry_plan_defaults_paths_resolution_claims_and_json_boundary() {
    let mut options = base_options(ThemeCheckMode::None);
    options.requested_target.store_label = "Alpha <Store> & \u{2028}".to_owned();
    let plan =
        build_plan_with_executable(options, "/opt/bin/shopify-theme-composer").expect("plan");

    assert_eq!(plan.project_root, PathBuf::from("/project"));
    assert_eq!(plan.dist_root, "/project/dist/alpha-store");
    assert_eq!(plan.connected_root, "<connected-root>");
    assert_eq!(plan.deploy_ref, "origin/deploy/dev/store/default");
    assert_eq!(plan.remote_deploy_ref, "origin/deploy/dev/store/default");
    assert_eq!(plan.target_resolution.status, ResolutionStatus::Error);
    assert_eq!(
        plan.target_resolution.summary,
        "target resolution not executed in dry-run"
    );
    assert!(!plan.target_resolution.binding_matched);
    assert!(plan.target.is_none());
    assert!(!plan.binding_matched);
    assert!(!plan.remote_write);
    assert!(!plan.requires_confirm);
    assert!(!plan.live_write);
    assert!(!plan.publish_invoked);
    assert_eq!(plan.cannot_claim, INITIAL_CANNOT_CLAIM);

    let json = plan.to_json().expect("json");
    assert!(json.ends_with('\n'));
    assert!(!json.ends_with("\n\n"));
    assert!(json.contains("Alpha \\u003cStore\\u003e \\u0026 \\u2028"));
    assert!(!json.contains("project_root"));
    assert!(!json.contains("credential-bearing-fetch-url"));
    assert!(!json.contains("credential-bearing-push-url"));
    assert!(!json.contains("\"target\":"));
    assert!(!json.contains("readback_paths"));
    assert!(!json.contains("connected_head_before"));

    let debug = format!("{plan:?}");
    assert!(!debug.contains("credential-bearing-fetch-url"));
    assert!(!debug.contains("credential-bearing-push-url"));
    assert!(debug.contains("connected_origin: \"<redacted>\""));

    let ordered_keys = [
        "\"store\"",
        "\"source_class\"",
        "\"feature_slug\"",
        "\"feature_slug_source\"",
        "\"source_branch_gate\"",
        "\"deploy_branch\"",
        "\"dist_root\"",
        "\"connected_root\"",
        "\"theme_check_mode\"",
        "\"theme_check_config_path\"",
        "\"requested_target\"",
        "\"target_resolution\"",
        "\"binding_matched\"",
        "\"steps\"",
        "\"remote_write\"",
        "\"requires_confirm\"",
        "\"live_write\"",
        "\"publish_invoked\"",
        "\"cannot_claim\"",
        "\"deploy_ref\"",
        "\"remote_deploy_ref\"",
        "\"run_id\"",
    ];
    let positions = ordered_keys
        .iter()
        .map(|key| json.find(key).expect(key))
        .collect::<Vec<_>>();
    assert!(positions.windows(2).all(|window| window[0] < window[1]));
}

#[test]
fn pure_dry_plan_matches_the_reviewed_neutral_fixture_byte_for_byte() {
    let plan = build_plan_with_executable(
        base_options(ThemeCheckMode::None),
        "/opt/bin/shopify-theme-composer",
    )
    .expect("plan");
    assert_eq!(
        plan.to_json().expect("JSON"),
        include_str!("fixtures/deploy_contract/pure_plan_dev_dry.json")
    );
}

#[test]
fn live_and_frozen_ref_gates_preserve_source_behavior() {
    let mut live = base_options(ThemeCheckMode::None);
    live.remote_write = true;
    live.requires_confirm = true;
    live.deploy_ref = SHA_A.to_owned();
    live.target_resolution = Some(Resolution {
        status: ResolutionStatus::Resolved,
        binding_matched: false,
        summary: "target resolved from Shopify theme list".to_owned(),
        error: None,
    });
    live.target = Some(Target {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        theme_id: "1001".to_owned(),
        theme_name: "Live".to_owned(),
        expected_name: String::new(),
        role: " LIVE ".to_owned(),
        connected_branch: "deploy/dev/store/default".to_owned(),
        binding_matched: false,
        preview_url: String::new(),
        editor_url: String::new(),
    });

    assert!(
        build_plan_with_executable(live.clone(), "/opt/bin/shopify-theme-composer")
            .expect_err("dev cannot target Live")
            .to_string()
            .contains("dev source cannot target Live")
    );
    live.source_class = "main".to_owned();
    live.feature_slug_source = "default-feature-slug".to_owned();
    live.source_branch_gate = Some(SourceBranchGate {
        expected_branch: "main".to_owned(),
        current_branch: Some("main".to_owned()),
        origin_ref: "origin/main".to_owned(),
        ..passed_gate()
    });
    assert!(
        build_plan_with_executable(live.clone(), "/opt/bin/shopify-theme-composer")
            .expect_err("Live requires pre")
            .to_string()
            .contains("requires --theme-check-mode pre")
    );
    live.theme_check_mode = ThemeCheckMode::Pre;
    let plan = build_plan_with_executable(live, "/opt/bin/shopify-theme-composer")
        .expect("valid Live plan");
    assert!(plan.live_write);
    assert!(plan.remote_write);
    assert!(plan.requires_confirm);
    assert!(!plan.publish_invoked);
    assert_eq!(plan.cannot_claim, INITIAL_CANNOT_CLAIM.map(str::to_owned));
    assert!(
        plan.steps
            .iter()
            .flat_map(|step| &step.command)
            .all(|argument| argument != "publish")
    );

    let mut unfrozen = base_options(ThemeCheckMode::None);
    unfrozen.remote_write = true;
    assert!(
        build_plan_with_executable(unfrozen, "/opt/bin/shopify-theme-composer")
            .expect_err("remote execution needs frozen ref")
            .to_string()
            .contains("frozen connected deploy head")
    );
}

#[test]
fn absolute_dist_and_connected_paths_preserve_dot_segments_but_relative_paths_clean() {
    let mut absolute = base_options(ThemeCheckMode::None);
    absolute.dist_root = PathBuf::from("/artifact/./dist/../theme");
    absolute.connected_root = PathBuf::from("/connected/./tree/../work");
    let absolute = build_plan_with_executable(absolute, "/opt/bin/shopify-theme-composer")
        .expect("absolute plan");
    assert_eq!(absolute.dist_root, "/artifact/./dist/../theme");
    assert_eq!(absolute.connected_root, "/connected/./tree/../work");

    let mut relative = base_options(ThemeCheckMode::None);
    relative.dist_root = PathBuf::from("output/./dist/../theme");
    relative.connected_root = PathBuf::from("work/./tree/../connected");
    let relative = build_plan_with_executable(relative, "/opt/bin/shopify-theme-composer")
        .expect("relative plan");
    assert_eq!(relative.dist_root, "/project/output/theme");
    assert_eq!(relative.connected_root, "/project/work/connected");
}

#[test]
fn ordinary_plan_accepts_equal_noncanonical_memory_identity_only_as_safe_projection() {
    let mut options = base_options(ThemeCheckMode::None);
    let gate = options.source_branch_gate.as_mut().expect("gate");
    gate.head = None;
    gate.origin_head = None;
    gate.head_identity_kind = HeadIdentityKind::NoncanonicalPair;
    gate.head_matches_origin = true;

    let plan = build_plan_with_executable(options, "/opt/bin/shopify-theme-composer")
        .expect("source-compatible dev plan");

    let json = plan.to_json().expect("plan JSON");
    assert!(json.contains("\"head_identity_kind\": \"noncanonical-pair\""));
    assert!(!json.contains("\"head\""));
    assert!(!json.contains("\"origin_head\""));
}

#[derive(Serialize)]
struct GenericBody {
    z: String,
    run_id: String,
    big: u64,
    small: f64,
    large: f64,
    map: std::collections::HashMap<String, u64>,
}

#[test]
fn runtime_trace_merge_is_last_wins_map_sorted_and_binary64() {
    let body = GenericBody {
        z: "<body>&".to_owned(),
        run_id: "body-run".to_owned(),
        big: 9_007_199_254_740_993,
        small: 0.000_000_1,
        large: 1_000_000_000_000_000_000_000.0,
        map: [("z".to_owned(), 1), ("a".to_owned(), 2)]
            .into_iter()
            .collect(),
    };
    let trace = RuntimeTrace {
        capability: "deploy".to_owned(),
        store: "alpha-store".to_owned(),
        run_id: "trace-run".to_owned(),
        run_root: ".runtime/deploy/alpha-store/trace-run".to_owned(),
        manifest_path: ".runtime/deploy/alpha-store/trace-run/manifest.json".to_owned(),
        report_path: ".runtime/deploy/alpha-store/trace-run/reports/deploy.json".to_owned(),
    };

    assert_eq!(
        encode_with_runtime(&body, &trace).expect("merged JSON"),
        concat!(
            "{\n",
            "  \"big\": 9007199254740992,\n",
            "  \"capability\": \"deploy\",\n",
            "  \"large\": 1e+21,\n",
            "  \"manifest_path\": \".runtime/deploy/alpha-store/trace-run/manifest.json\",\n",
            "  \"map\": {\n",
            "    \"a\": 2,\n",
            "    \"z\": 1\n",
            "  },\n",
            "  \"report_path\": \".runtime/deploy/alpha-store/trace-run/reports/deploy.json\",\n",
            "  \"run_id\": \"trace-run\",\n",
            "  \"run_root\": \".runtime/deploy/alpha-store/trace-run\",\n",
            "  \"small\": 1e-7,\n",
            "  \"store\": \"alpha-store\",\n",
            "  \"z\": \"\\u003cbody\\u003e\\u0026\"\n",
            "}\n",
        )
    );
}

#[test]
fn command_display_quotes_without_changing_structured_arguments() {
    let arguments = vec![
        "shopify-theme-composer".to_owned(),
        "deploy-plan".to_owned(),
        "a b;$(ignored)".to_owned(),
        "x'y".to_owned(),
        "safe:/value".to_owned(),
        String::new(),
    ];
    assert_eq!(
        format_command(&arguments),
        "shopify-theme-composer deploy-plan 'a b;$(ignored)' 'x'\\''y' safe:/value ''"
    );
    assert_eq!(arguments[2], "a b;$(ignored)");
}
