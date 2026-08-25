use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use shopify_theme_composer::composition::plan::PreflightStatus;
use shopify_theme_composer::dev::{
    DevOptions, DevPlan, DevPlanInput, GoDuration, HydrationPlan, PlatformSupport,
    ProvenComposition, render_dev_plan_human, render_dev_plan_json, run_dev_boundary,
    run_prepare_phase_validation, write_dev_plan_json, write_dev_plan_json_with,
};
use shopify_theme_composer::evidence::{EvaluationEvidence, Finding, PatchEvidence, ThemeIdentity};

fn parse(arguments: &[&str]) -> Result<DevOptions, clap::Error> {
    DevOptions::try_parse_from(
        std::iter::once(OsString::from("dev")).chain(arguments.iter().map(OsString::from)),
    )
}

fn ready_evaluation(hash: &str) -> EvaluationEvidence {
    EvaluationEvidence {
        schema_version: 2,
        store: "alpha-store".to_owned(),
        purpose: "dev".to_owned(),
        manifest_schema_version: 2,
        manifest_id: "synthetic-runtime".to_owned(),
        include_mode: "all".to_owned(),
        registry_schema_version: 2,
        theme_identity: ThemeIdentity {
            name: "Synthetic Theme".to_owned(),
            author: "Synthetic Author".to_owned(),
            version: "1.0.0".to_owned(),
            source_path: "src/config/settings_schema.json".to_owned(),
            source_sha256: "38484e4b5832f2fb73b805e5feb67c2b8c94889686cb2812fbee86ab764c5ebe"
                .to_owned(),
        },
        review_intent: None,
        selected_files: Vec::new(),
        excluded_files: Vec::new(),
        scope_excluded_files: Vec::new(),
        patches: Vec::new(),
        findings: Vec::new(),
        deliverable: true,
        materialized_root_hash_algorithm: "theme-tree-sha256-v2".to_owned(),
        materialized_root_sha256: Some(hash.to_owned()),
    }
}

fn composition(hash: &str) -> ProvenComposition {
    ProvenComposition::new(PreflightStatus::Ready, true, hash, ready_evaluation(hash))
}

fn normal_options(root: &Path) -> DevOptions {
    parse(&[
        "--root",
        root.to_str().expect("UTF-8 fixture root"),
        "--store",
        "alpha-store",
        "--dry-run",
        "--json",
    ])
    .expect("parse normal fixture options")
}

fn plan_input(root: &Path, hash: &str, hydration: HydrationPlan) -> DevPlanInput {
    DevPlanInput {
        options: normal_options(root),
        shopify_store: "example.myshopify.com".to_owned(),
        runtime_root: root.join(".runtime/shopify/alpha-store"),
        environment: "dev-alpha-store".to_owned(),
        port: 9292,
        toml_path: root.join("shopify.theme.toml"),
        development_theme_command: Vec::new(),
        development_context: None,
        worktree_identity: None,
        hydration,
        composition: composition(hash),
    }
}

fn expected_fixture(name: &str, root: &Path) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/dev_contract")
            .join(name),
    )
    .expect("read tracked dev fixture")
    .replace("<ROOT>", root.to_str().expect("UTF-8 fixture root"))
}

#[test]
fn parser_freezes_defaults_repetition_and_positional_stop() {
    let defaults = parse(&[]).expect("parse defaults");
    assert_eq!(defaults.root, PathBuf::from("."));
    assert_eq!(defaults.store, "");
    assert_eq!(defaults.out, PathBuf::new());
    assert_eq!(defaults.environment, "");
    assert_eq!(defaults.theme, "");
    assert_eq!(defaults.port, 0);
    assert_eq!(defaults.live_reload, "hot-reload");
    assert!(!defaults.worktree_dev);
    assert!(defaults.watch);
    assert_eq!(defaults.watch_interval, GoDuration::from_nanos(500_000_000));
    assert_eq!(defaults.watch_debounce, GoDuration::from_nanos(300_000_000));
    assert!(!defaults.dry_run);
    assert!(!defaults.json);
    assert_eq!(defaults.overlay_review_intent, "");

    let explicit_empty = parse(&[
        "--root=",
        "--store=",
        "--out=",
        "--environment=",
        "--theme=",
        "--live-reload=",
        "--overlay-review-intent=",
    ])
    .expect("Go string flags accept exact empty values");
    assert_eq!(explicit_empty.root, PathBuf::new());
    assert_eq!(explicit_empty.store, "");
    assert_eq!(explicit_empty.out, PathBuf::new());
    assert_eq!(explicit_empty.environment, "");
    assert_eq!(explicit_empty.theme, "");
    assert_eq!(explicit_empty.live_reload, "");
    assert_eq!(explicit_empty.overlay_review_intent, "");

    let repeated = parse(&[
        "--store",
        "alpha-store",
        "--store",
        "beta-store",
        "--port",
        "9292",
        "--port",
        "9393",
        "--environment",
        "first",
        "--environment",
        "second",
        "--live-reload",
        "off",
        "--live-reload",
        "full-page",
        "--watch=false",
        "--watch=true",
    ])
    .expect("last repeated scalar wins");
    assert_eq!(repeated.store, "beta-store");
    assert_eq!(repeated.port, 9393);
    assert_eq!(repeated.environment, "second");
    assert_eq!(repeated.live_reload, "full-page");
    assert!(repeated.watch);

    let option_looking_values = parse(&["--root", "--synthetic-root", "--store", "--json"])
        .expect("Go scalar flags consume the next token as their value");
    assert_eq!(
        option_looking_values.root,
        PathBuf::from("--synthetic-root")
    );
    assert_eq!(option_looking_values.store, "--json");
    assert!(!option_looking_values.json);

    let leading = parse(&["positional", "--store", "alpha-store", "--unknown"])
        .expect("leading positional stops parse");
    assert_eq!(leading.store, "");
    let arbitrary_program = DevOptions::try_parse_from([
        "synthetic-dev-parser",
        "positional",
        "--store",
        "alpha-store",
    ])
    .expect("program label does not affect positional stop");
    assert_eq!(arbitrary_program.store, "");

    let baseline = parse(&["--store", "alpha-store"]).expect("parse baseline");
    let trailing = parse(&["--store", "alpha-store", "positional", "--unknown-looking"])
        .expect("trailing positional and remaining tokens are ignored");
    assert_eq!(trailing, baseline);
}

#[test]
fn parser_preserves_go_boolean_and_duration_forms() {
    let booleans = parse(&[
        "--worktree-dev=false",
        "--worktree-dev=true",
        "--watch=false",
        "--dry-run=true",
        "--json=false",
    ])
    .expect("parse explicit Go bool forms");
    assert!(booleans.worktree_dev);
    assert!(!booleans.watch);
    assert!(booleans.dry_run);
    assert!(!booleans.json);

    for (raw, nanoseconds) in [
        ("0", 0),
        ("+0", 0),
        ("-0", 0),
        ("-1ns", -1),
        ("1h2m3.5s", 3_723_500_000_000),
        (".5s", 500_000_000),
        ("1.5ms", 1_500_000),
        ("1us", 1_000),
        ("1µs", 1_000),
        ("1μs", 1_000),
        ("0.00000000000000000000000000000000000000000000000001s", 0),
        ("0.3333333333333333333h", 1_200_000_000_000),
        ("0.100000000000000000000h", 360_000_000_000),
        ("0.830103483285477580700h", 2_988_372_539_827),
        ("9223372036854775807ns", i64::MAX),
        ("9223372036854775.807us", i64::MAX),
        ("9223372036s854ms775us807ns", i64::MAX),
        ("-9223372036854775808ns", i64::MIN),
        ("-9223372036854775.808us", i64::MIN),
        ("-9223372036s854ms775us808ns", i64::MIN),
        ("-2562047h47m16.854775808s", i64::MIN),
        ("9223372036854775808ns9223372036854775808ns", 0),
        ("-9223372036854775808ns9223372036854775808ns", 0),
    ] {
        let parsed = parse(&["--watch-interval", raw]).expect("parse Go duration");
        assert_eq!(
            parsed.watch_interval,
            GoDuration::from_nanos(nanoseconds),
            "{raw}"
        );
    }
    for raw in ["", "1", "1xs", "--", "9223372036854775808ns"] {
        assert!(
            parse(&["--watch-interval", raw]).is_err(),
            "accepted {raw:?}"
        );
    }
}

#[test]
fn parser_preserves_go_int_and_bool_grammars() {
    for (raw, expected) in [
        ("0", 0),
        ("010", 8),
        ("0o10", 8),
        ("0O10", 8),
        ("0x2450", 9_296),
        ("0X10", 16),
        ("0b10", 2),
        ("0B10", 2),
        ("1_000", 1_000),
        ("0x_10", 16),
        ("+0x10", 16),
        ("-0x1", -1),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        let parsed = parse(&["--port", raw]).expect("parse Go int");
        assert_eq!(parsed.port, expected, "{raw}");
    }
    for raw in [
        "08",
        "0x",
        "_1",
        "1__0",
        "1_",
        "0b2",
        "9223372036854775808",
        "-9223372036854775809",
    ] {
        assert!(parse(&["--port", raw]).is_err(), "accepted {raw:?}");
    }

    for (raw, expected) in [
        ("1", true),
        ("t", true),
        ("T", true),
        ("TRUE", true),
        ("true", true),
        ("True", true),
        ("0", false),
        ("f", false),
        ("F", false),
        ("FALSE", false),
        ("false", false),
        ("False", false),
    ] {
        let parsed = parse(&[
            &format!("--worktree-dev={raw}"),
            &format!("--watch={raw}"),
            &format!("--dry-run={raw}"),
            &format!("--json={raw}"),
        ])
        .expect("parse Go bool");
        assert_eq!(parsed.worktree_dev, expected, "worktree-dev={raw}");
        assert_eq!(parsed.watch, expected, "watch={raw}");
        assert_eq!(parsed.dry_run, expected, "dry-run={raw}");
        assert_eq!(parsed.json, expected, "json={raw}");
    }
    for raw in ["", "yes", "on", "TRUE "] {
        let argument = format!("--watch={raw}");
        assert!(parse(&[&argument]).is_err(), "accepted {raw:?}");
    }
}

#[test]
fn semantic_platform_and_phase_gates_are_order_observable() {
    let missing = parse(&[]).expect("parse missing store");
    assert_eq!(
        missing.validate_semantics().unwrap_err().category(),
        "dev-store-required"
    );

    let json = parse(&["--store", "alpha-store", "--json"]).expect("parse JSON guard");
    assert_eq!(
        json.validate_semantics().unwrap_err().category(),
        "dev-json-requires-dry-run"
    );

    let intent = parse(&[
        "--store",
        "alpha-store",
        "--overlay-review-intent",
        "review",
    ])
    .expect("parse intent guard");
    assert_eq!(
        intent.validate_semantics().unwrap_err().category(),
        "dev-overlay-review-intent-requires-dry-run"
    );

    let live = parse(&[
        "--store",
        "alpha-store",
        "--dry-run",
        "--live-reload",
        " invalid ",
    ])
    .expect("parse live guard");
    assert_eq!(
        live.validate_semantics().unwrap_err().category(),
        "dev-live-reload-invalid"
    );

    let whitespace_intent = parse(&[
        "--store",
        "alpha-store",
        "--dry-run",
        "--overlay-review-intent",
        " \t ",
    ])
    .expect("parse whitespace intent")
    .validate_semantics()
    .expect("composition, not CLI, owns whitespace intent rejection");
    assert_eq!(whitespace_intent.overlay_review_intent, " \t ");

    let mut unsupported_callbacks = [0_u8; 4];
    let supported_syntax = parse(&["--store", "alpha-store"]).expect("parse supported syntax");
    let error = run_dev_boundary(supported_syntax, PlatformSupport::Unsupported, |_| {
        unsupported_callbacks
            .iter_mut()
            .for_each(|count| *count += 1);
        Ok(())
    })
    .expect_err("unsupported platform fails before handoff");
    assert_eq!(error.category(), "dev-platform-unsupported");
    assert_eq!(unsupported_callbacks, [0, 0, 0, 0]);

    let valid = parse(&["--store", "alpha-store"]).expect("parse valid options");
    assert_eq!(
        run_dev_boundary(valid, PlatformSupport::Unix, |validated| {
            assert_eq!(validated.store, "alpha-store");
            Ok("handoff")
        })
        .expect("valid Unix options reach injected handoff"),
        "handoff"
    );

    let early = parse(&[
        "--store",
        "alpha-store",
        "--worktree-dev",
        "--theme",
        "synthetic-theme",
    ])
    .expect("parse early phase conflict")
    .validate_semantics()
    .expect("semantic validation");
    let mut early_trace = Vec::new();
    let error = run_prepare_phase_validation(&early, || {
        early_trace.push("materialized");
        Ok(())
    })
    .expect_err("theme conflict is pre-materialization");
    assert_eq!(error.category(), "dev-worktree-theme-conflict");
    assert!(early_trace.is_empty());

    let late = parse(&[
        "--store",
        "alpha-store",
        "--worktree-dev",
        "--environment",
        "explicit",
    ])
    .expect("parse late phase conflict")
    .validate_semantics()
    .expect("semantic validation");
    let mut late_trace = Vec::new();
    let error = run_prepare_phase_validation(&late, || {
        late_trace.push("materialized");
        Ok(())
    })
    .expect_err("environment conflict is post-materialization");
    assert_eq!(error.category(), "dev-worktree-environment-conflict");
    assert_eq!(late_trace, ["materialized"]);
}

#[test]
fn normal_port_resolution_is_frozen_without_unique_probe() {
    for (raw, expected) in [("0", 9292), ("1", 1), ("65535", 65535)] {
        let options = parse(&["--store", "alpha-store", "--port", raw])
            .expect("parse port")
            .validate_semantics()
            .expect("validate semantics");
        assert_eq!(
            options.normal_port().expect("resolve normal port"),
            expected
        );
    }
    for raw in ["-1", "65536"] {
        let options = parse(&["--store", "alpha-store", "--port", raw])
            .expect("parse signed port")
            .validate_semantics()
            .expect("validate semantics");
        assert_eq!(
            options.normal_port().unwrap_err().category(),
            "dev-port-invalid"
        );
    }
}

#[test]
fn three_plan_fixtures_are_byte_exact_and_nonlegacy() {
    let fixture = tempfile::tempdir().expect("create fixture root");
    let root = fixture.path();
    let missing_hash = "b2ed751b2d04e900ccffd250e0d78d76f767e7b180a872217669aa79a8d0af28";
    let existing_hash = "801fa193252733ca3a79c155bec2e858c78a144e5948fb9fd1c3e8b31cc13d2f";

    let missing = DevPlan::from_input(plan_input(
        root,
        missing_hash,
        HydrationPlan::required(
            "example.myshopify.com",
            root.join(".runtime/shopify/alpha-store"),
            false,
        ),
    ));
    let missing_json = render_dev_plan_json(&missing).expect("serialize missing plan");
    assert_eq!(
        missing_json,
        expected_fixture("plan_missing_runtime.json", root)
    );
    let mut written_json = Vec::new();
    write_dev_plan_json(&missing, &mut written_json).expect("buffer then write missing plan");
    assert_eq!(written_json, missing_json.as_bytes());

    let existing = DevPlan::from_input(plan_input(
        root,
        existing_hash,
        HydrationPlan::not_required(),
    ));
    let existing_json = render_dev_plan_json(&existing).expect("serialize existing plan");
    assert_eq!(
        existing_json,
        expected_fixture("plan_existing_runtime.json", root)
    );

    let mut unique_input = plan_input(
        root,
        missing_hash,
        HydrationPlan::required(
            "example.myshopify.com",
            root.join(".runtime/shopify/alpha-store"),
            false,
        ),
    );
    unique_input.options.worktree_dev = true;
    unique_input.environment = "dev-alpha-store-wt-0123456789ab".to_owned();
    unique_input.port = 49321;
    unique_input.development_context = Some("Development (012345-alpha-host)".to_owned());
    unique_input.worktree_identity = Some("0123456789abcdef".to_owned());
    unique_input.development_theme_command = vec![
        "theme",
        "push",
        "--environment",
        "dev-alpha-store-wt-0123456789ab",
        "--path",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain(std::iter::once(
        root.join(".runtime/shopify/alpha-store")
            .display()
            .to_string(),
    ))
    .chain(
        [
            "--development",
            "--development-context",
            "Development (012345-alpha-host)",
            "--nodelete",
            "--json",
            "--no-color",
        ]
        .into_iter()
        .map(str::to_owned),
    )
    .collect();
    let unique_plan = DevPlan::from_input(unique_input);
    let unique_json = render_dev_plan_json(&unique_plan).expect("serialize unique plan");
    assert_eq!(
        unique_json,
        expected_fixture("plan_unique_worktree.json", root)
    );
    let unique_human = render_dev_plan_human(&unique_plan);
    let hydration_line = unique_human
        .find("runtime hydration:")
        .expect("unique hydration line");
    let development_line = unique_human
        .find("development theme:")
        .expect("unique development line");
    let command_line = unique_human.find("command:").expect("unique command line");
    assert!(hydration_line < development_line && development_line < command_line);

    for json in [&missing_json, &existing_json, &unique_json] {
        assert!(json.ends_with('\n'));
        assert!(!json.ends_with("\n\n"));
        for forbidden in ["theme_name", "slot", "lease_path", "legacy_slot"] {
            assert!(!json.contains(&format!("\"{forbidden}\"")));
        }
        for absent in ["\"watch\"", "watch_interval", "watch_debounce"] {
            assert!(!json.contains(absent));
        }
    }
}

#[test]
fn plan_json_preserves_go_html_and_line_separator_escaping() {
    let root = Path::new("/synthetic/project&<edge>\u{2028}\u{2029}");
    let hash = "b2ed751b2d04e900ccffd250e0d78d76f767e7b180a872217669aa79a8d0af28";
    let plan = DevPlan::from_input(plan_input(
        root,
        hash,
        HydrationPlan::required(
            "example.myshopify.com",
            root.join(".runtime/shopify/alpha-store"),
            false,
        ),
    ));

    let actual = render_dev_plan_json(&plan).expect("serialize escaped plan");
    let raw_root = root.to_str().expect("UTF-8 synthetic root");
    let escaped_root = r"/synthetic/project\u0026\u003cedge\u003e\u2028\u2029";
    let expected =
        expected_fixture("plan_missing_runtime.json", root).replace(raw_root, escaped_root);

    assert_eq!(actual, expected);
}

#[test]
fn nonempty_theme_has_exact_field_order_and_command_position() {
    let fixture = tempfile::tempdir().expect("create fixture root");
    let root = fixture.path();
    let hash = "b2ed751b2d04e900ccffd250e0d78d76f767e7b180a872217669aa79a8d0af28";
    let mut input = plan_input(
        root,
        hash,
        HydrationPlan::required(
            "example.myshopify.com",
            root.join(".runtime/shopify/alpha-store"),
            false,
        ),
    );
    input.options.theme = "synthetic-theme".to_owned();

    let actual =
        render_dev_plan_json(&DevPlan::from_input(input)).expect("serialize explicit theme plan");
    let expected = expected_fixture("plan_missing_runtime.json", root)
        .replacen(
            "  \"environment\": \"dev-alpha-store\",\n  \"port\": 9292,",
            "  \"environment\": \"dev-alpha-store\",\n  \"theme\": \"synthetic-theme\",\n  \"port\": 9292,",
            1,
        )
        .replacen(
            "    \"dev-alpha-store\",\n    \"--path\",",
            "    \"dev-alpha-store\",\n    \"--theme\",\n    \"synthetic-theme\",\n    \"--path\",",
            1,
        )
        .replacen(
            "  \"theme_role\": \"development\",",
            "  \"theme_role\": \"explicit\",",
            1,
        );

    assert_eq!(actual, expected);
}

#[test]
fn watch_timing_and_intent_cannot_rewrite_proven_composition() {
    let fixture = tempfile::tempdir().expect("create fixture root");
    let root = fixture.path();
    let hash = "b2ed751b2d04e900ccffd250e0d78d76f767e7b180a872217669aa79a8d0af28";
    let hydration = || {
        HydrationPlan::required(
            "example.myshopify.com",
            root.join(".runtime/shopify/alpha-store"),
            false,
        )
    };
    let baseline = DevPlan::from_input(plan_input(root, hash, hydration()));

    let mut varied_input = plan_input(root, hash, hydration());
    varied_input.options.watch = false;
    varied_input.options.watch_interval = GoDuration::from_nanos(9_000_000_000);
    varied_input.options.watch_debounce = GoDuration::from_nanos(-1);
    varied_input.options.overlay_review_intent = "local intent must not decide status".to_owned();
    let varied = DevPlan::from_input(varied_input);
    assert_eq!(
        render_dev_plan_json(&varied).expect("serialize varied plan"),
        render_dev_plan_json(&baseline).expect("serialize baseline plan")
    );
    assert!(varied.runtime_json_sync());

    let mut review_evaluation = ready_evaluation(hash);
    review_evaluation.review_intent = Some("approved local review".to_owned());
    review_evaluation.deliverable = false;
    let mut review_input = plan_input(root, hash, HydrationPlan::not_required());
    review_input.options.overlay_review_intent.clear();
    review_input.composition = ProvenComposition::new(
        PreflightStatus::ReviewOnly,
        false,
        hash,
        review_evaluation.clone(),
    );
    let review_plan = DevPlan::from_input(review_input);
    assert_eq!(review_plan.overlay_status(), "review-only");
    assert!(!review_plan.deliverable());
    assert_eq!(review_plan.overlay_evaluation(), &review_evaluation);
}

#[test]
fn exact_human_order_and_buffered_failure_are_frozen() {
    let fixture = tempfile::tempdir().expect("create fixture root");
    let root = fixture.path();
    let hash = "b2ed751b2d04e900ccffd250e0d78d76f767e7b180a872217669aa79a8d0af28";
    let plan = DevPlan::from_input(plan_input(
        root,
        hash,
        HydrationPlan::required(
            "example.myshopify.com",
            root.join(".runtime/shopify/alpha-store"),
            false,
        ),
    ));
    assert_eq!(
        render_dev_plan_human(&plan),
        expected_fixture("dry_run_missing.txt", root)
    );

    let mut bytes = Vec::new();
    let error = write_dev_plan_json_with(&plan, &mut bytes, |_| {
        Err("injected serialization failure".to_owned())
    })
    .expect_err("serialization failure is reported before output");
    assert!(error.to_string().contains("injected serialization failure"));
    assert!(bytes.is_empty());
}

#[test]
fn overlay_evaluation_keeps_array_and_map_order_from_composition() {
    let fixture = tempfile::tempdir().expect("create fixture root");
    let root = fixture.path();
    let hash = "b2ed751b2d04e900ccffd250e0d78d76f767e7b180a872217669aa79a8d0af28";
    let mut evaluation = ready_evaluation(hash);
    evaluation.selected_files = vec!["templates/z.json".to_owned(), "templates/a.json".to_owned()];
    evaluation.patches = vec![PatchEvidence {
        patch_id: "synthetic-patch".to_owned(),
        declared_state: "active".to_owned(),
        placement: Some("overlay-replacement".to_owned()),
        effective_state: Some("ready".to_owned()),
        applicable: true,
        selected: true,
        materialized: true,
        reviewed_vendor_hashes: BTreeMap::from([
            ("templates/a.json".to_owned(), "a".repeat(64)),
            ("templates/z.json".to_owned(), "b".repeat(64)),
        ]),
        current_vendor_hashes: BTreeMap::new(),
        reviewed_payload_hashes: BTreeMap::new(),
        current_payload_hashes: BTreeMap::new(),
        findings: vec![Finding {
            severity: "warning".to_owned(),
            code: "z-first".to_owned(),
            path: String::new(),
            message: "preserve producer order".to_owned(),
        }],
    }];
    let mut input = plan_input(root, hash, HydrationPlan::not_required());
    input.composition =
        ProvenComposition::new(PreflightStatus::Ready, true, hash, evaluation.clone());
    let plan = DevPlan::from_input(input);

    assert_eq!(plan.overlay_evaluation(), &evaluation);
    let json = render_dev_plan_json(&plan).expect("serialize ordered evaluation");
    assert!(
        json.find("templates/z.json").expect("z path")
            < json.find("templates/a.json").expect("a path")
    );
}
