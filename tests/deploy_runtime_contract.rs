use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use shopify_theme_composer::deploy::runtime::{
    ArtifactOptions, ArtifactRole, ContentType, EvidenceEligibility, Run, RunOptions, RunStatus,
    RuntimeClock, RuntimeInstant, Sensitivity, snapshot_content_type,
};

const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[derive(Clone)]
struct SequenceClock {
    values: Arc<Mutex<Vec<RuntimeInstant>>>,
}

impl SequenceClock {
    fn fixed(values: Vec<RuntimeInstant>) -> Self {
        Self {
            values: Arc::new(Mutex::new(values.into_iter().rev().collect())),
        }
    }
}

impl RuntimeClock for SequenceClock {
    fn now(&mut self) -> Result<RuntimeInstant, String> {
        self.values
            .lock()
            .expect("lock clock")
            .pop()
            .ok_or_else(|| "clock exhausted".to_owned())
    }
}

struct CountingClock {
    count: Arc<AtomicUsize>,
    value: RuntimeInstant,
}

impl RuntimeClock for CountingClock {
    fn now(&mut self) -> Result<RuntimeInstant, String> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(self.value)
    }
}

fn instant(seconds: i64, nanoseconds: u32) -> RuntimeInstant {
    RuntimeInstant::from_unix(seconds, nanoseconds).expect("valid test instant")
}

fn write_registry(root: &std::path::Path) {
    fs::write(
        root.join("stores-config.yaml"),
        "meta:\n  version: 1\ndefaults:\n  sourcePath: src\n  runtimePath: .runtime/theme\n  distPath: dist\nstores:\n  - id: alpha-store\n    label: Alpha Store\n    shopifyStore: example.myshopify.com\n    enabled: true\n    golden: true\n    overlayPath: stores/alpha-store\n    rolloutStatus: baseline-imported\n",
    )
    .expect("write neutral registry");
}

fn options(root: &std::path::Path) -> RunOptions {
    RunOptions {
        root: root.to_path_buf(),
        capability: "deploy-plan".to_owned(),
        store_id: "alpha-store".to_owned(),
        run_id: "run.alpha".to_owned(),
        source_commit: COMMIT.to_owned(),
        source_worktree_dirty: false,
        source_detached: false,
        remote_write: false,
    }
}

fn artifact_options(role: ArtifactRole) -> ArtifactOptions {
    ArtifactOptions {
        role,
        evidence_eligibility: EvidenceEligibility::FeatureEvidence,
        sensitivity: Sensitivity::Passed,
        content_type: ContentType::ApplicationJson,
    }
}

#[test]
fn creates_exact_initial_manifest_without_latest_alias() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 123_400_000)]);

    let run = Run::create_with_clock(options(fixture.path()), Box::new(clock))
        .expect("create deploy-plan runtime");

    assert_eq!(run.run_id(), "run.alpha");
    assert_eq!(
        run.relative_path(),
        ".runtime/deploy-plan/alpha-store/run.alpha"
    );
    assert_eq!(
        fs::read_to_string(run.manifest_path()).expect("read initial manifest"),
        concat!(
            "{\n",
            "  \"schema_version\": 1,\n",
            "  \"run_id\": \"run.alpha\",\n",
            "  \"capability\": \"deploy-plan\",\n",
            "  \"store\": \"alpha-store\",\n",
            "  \"source_commit\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\n",
            "  \"source_worktree_dirty\": false,\n",
            "  \"source_detached\": false,\n",
            "  \"created_at\": \"2026-04-29T01:01:36.1234Z\",\n",
            "  \"completed_at\": null,\n",
            "  \"status\": \"planned\",\n",
            "  \"remote_write\": false,\n",
            "  \"artifacts\": [],\n",
            "  \"cannot_claim\": [],\n",
            "  \"error\": null\n",
            "}\n"
        )
    );
    assert!(!fixture.path().join(".runtime/latest.json").exists());
    assert!(
        !fixture
            .path()
            .join(".runtime/deploy-plan/latest.json")
            .exists()
    );
}

#[test]
fn writes_sorted_artifacts_validates_bytes_and_finishes_terminal_manifest() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![
        instant(1_777_424_496, 0),
        instant(1_777_424_501, 500_000_000),
    ]);
    let mut run = Run::create_with_clock(options(fixture.path()), Box::new(clock))
        .expect("create deploy-plan runtime");

    let report = b"{\"status\":\"ready\"}\n";
    let evaluation = b"{\"deliverable\":true}\n";
    run.write_artifact(
        "reports/deploy-plan.json",
        artifact_options(ArtifactRole::Report),
        report,
    )
    .expect("write report");
    run.write_artifact(
        "evaluations/evaluation.json",
        artifact_options(ArtifactRole::Evaluation),
        evaluation,
    )
    .expect("write evaluation");

    run.validate_manifest_parity()
        .expect("validate executing manifest");
    run.validate_artifacts().expect("validate artifact bytes");
    let manifest = fs::read_to_string(run.manifest_path()).expect("read executing manifest");
    assert_eq!(manifest.matches("\"path\"").count(), 2);
    assert!(
        manifest.find("evaluations/evaluation.json") < manifest.find("reports/deploy-plan.json")
    );
    assert!(manifest.contains("\"status\": \"executing\""));
    assert!(manifest.contains(&hex_sha256(evaluation)));
    assert!(manifest.contains(&hex_sha256(report)));

    run.finish(
        RunStatus::Succeeded,
        vec![
            " first limitation ".to_owned(),
            String::new(),
            "first limitation".to_owned(),
            "second limitation".to_owned(),
        ],
        None,
    )
    .expect("finish runtime");

    let terminal = fs::read_to_string(run.manifest_path()).expect("read terminal manifest");
    assert!(terminal.contains("\"completed_at\": \"2026-04-29T01:01:41.5Z\""));
    assert!(terminal.contains("\"status\": \"succeeded\""));
    assert_eq!(terminal.matches("first limitation").count(), 1);
    assert!(terminal.contains("second limitation"));
    assert!(terminal.contains("\"error\": null"));
    assert!(
        run.write_artifact(
            "reports/late.json",
            artifact_options(ArtifactRole::Report),
            b"{}\n",
        )
        .is_err(),
        "terminal runtime must reject later mutation"
    );
}

#[test]
fn rejects_unsafe_identity_capability_and_explicit_collision_without_suffix() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());

    for (field, value) in [
        ("capability", "future-capability"),
        ("store", ".alpha-store"),
        ("run", "../run"),
    ] {
        let mut candidate = options(fixture.path());
        match field {
            "capability" => candidate.capability = value.to_owned(),
            "store" => candidate.store_id = value.to_owned(),
            "run" => candidate.run_id = value.to_owned(),
            _ => unreachable!(),
        }
        let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
        assert!(
            Run::create_with_clock(candidate, Box::new(clock)).is_err(),
            "{field}={value:?} must fail"
        );
    }

    let first = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
    Run::create_with_clock(options(fixture.path()), Box::new(first))
        .expect("create first explicit run");
    let second = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
    let error = Run::create_with_clock(options(fixture.path()), Box::new(second))
        .expect_err("explicit collision must fail");
    assert!(error.to_string().contains("collision"));
    assert!(
        !fixture
            .path()
            .join(".runtime/deploy-plan/alpha-store/run.alpha-1")
            .exists()
    );
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn generated_run_id_retries_each_decimal_collision_without_revalidating_suffix() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let parent = fixture.path().join(".runtime/deploy-plan/alpha-store");
    fs::create_dir_all(parent.join("20260429T010136Z-123400000")).expect("occupy generated base");
    fs::create_dir(parent.join("20260429T010136Z-123400000-1")).expect("occupy first suffix");

    let mut generated = options(fixture.path());
    generated.run_id.clear();
    let clock = SequenceClock::fixed(vec![
        instant(1_777_424_496, 123_400_000),
        instant(1_777_424_497, 0),
    ]);
    let run = Run::create_with_clock(generated, Box::new(clock))
        .expect("select first unoccupied decimal suffix");

    assert_eq!(run.run_id(), "20260429T010136Z-123400000-2");
    assert!(run.path().is_dir());
    assert!(
        fs::read_to_string(run.manifest_path())
            .expect("read generated manifest")
            .contains("\"run_id\": \"20260429T010136Z-123400000-2\"")
    );
}

#[test]
fn load_reloads_registry_without_generation_clock_or_implicit_artifact_rehash() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0), instant(1_777_424_501, 0)]);
    let mut run =
        Run::create_with_clock(options(fixture.path()), Box::new(clock)).expect("create runtime");
    run.write_artifact(
        "reports/deploy-plan.json",
        artifact_options(ArtifactRole::Report),
        b"{\"status\":\"ready\"}\n",
    )
    .expect("write registered report");
    run.finish(RunStatus::Succeeded, Vec::new(), None)
        .expect("finish runtime");
    fs::write(
        run.path().join("reports/deploy-plan.json"),
        b"{\"status\":\"drifted\"}\n",
    )
    .expect("drift artifact after registration");

    let calls = Arc::new(AtomicUsize::new(0));
    let loaded = Run::load_with_clock(
        fixture.path(),
        "deploy-plan",
        "alpha-store",
        "run.alpha",
        Box::new(CountingClock {
            count: calls.clone(),
            value: instant(1_777_424_600, 0),
        }),
    )
    .expect("load must not rehash artifacts");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(loaded.status(), "succeeded");
    assert!(loaded.validate_artifacts().is_err());

    fs::write(fixture.path().join("stores-config.yaml"), "invalid: [")
        .expect("corrupt current registry");
    assert!(Run::load(fixture.path(), "deploy-plan", "alpha-store", "run.alpha").is_err());
}

#[test]
fn writer_uses_in_memory_manifest_and_only_explicit_validators_observe_drift() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0), instant(1_777_424_501, 0)]);
    let mut run =
        Run::create_with_clock(options(fixture.path()), Box::new(clock)).expect("create runtime");
    run.write_artifact(
        "reports/first.json",
        artifact_options(ArtifactRole::Report),
        b"{\"sequence\":1}\n",
    )
    .expect("write first artifact");
    fs::write(run.manifest_path(), b"not the current manifest\n").expect("replace disk manifest");
    fs::write(run.path().join("reports/first.json"), b"drift\n").expect("drift first artifact");

    run.write_artifact(
        "reports/second.json",
        artifact_options(ArtifactRole::Report),
        b"{\"sequence\":2}\n",
    )
    .expect("second writer must replace manifest from memory");
    run.finish(RunStatus::Succeeded, Vec::new(), None)
        .expect("finish must not rehash old artifact");
    run.validate_manifest_parity()
        .expect("writer restored canonical manifest bytes");
    assert!(run.validate_artifacts().is_err());
}

#[test]
fn register_artifact_hashes_an_existing_file_and_snapshot_types_are_closed() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
    let mut run =
        Run::create_with_clock(options(fixture.path()), Box::new(clock)).expect("create runtime");
    fs::create_dir_all(run.path().join("theme/layout")).expect("create artifact parent");
    fs::write(run.path().join("theme/layout/theme.liquid"), b"theme\n")
        .expect("write existing artifact");

    let record = run
        .register_artifact(
            "theme/layout/theme.liquid",
            ArtifactOptions {
                role: ArtifactRole::Snapshot,
                evidence_eligibility: EvidenceEligibility::RuntimeOnly,
                sensitivity: Sensitivity::Passed,
                content_type: ContentType::TextPlain,
            },
        )
        .expect("register existing artifact");
    assert_eq!(record.path(), "theme/layout/theme.liquid");
    assert_eq!(record.size_bytes(), 6);
    assert_eq!(record.sha256(), hex_sha256(b"theme\n"));
    assert!(
        run.register_artifact(
            "theme/layout/missing.liquid",
            ArtifactOptions {
                role: ArtifactRole::Snapshot,
                evidence_eligibility: EvidenceEligibility::RuntimeOnly,
                sensitivity: Sensitivity::Passed,
                content_type: ContentType::TextPlain,
            },
        )
        .is_err()
    );

    for (path, expected) in [
        ("report.json", ContentType::ApplicationJson),
        ("trace.JSONL", ContentType::ApplicationJsonl),
        ("notes.markdown", ContentType::TextMarkdown),
        ("theme.liquid", ContentType::TextPlain),
        ("preview.PNG", ContentType::ImagePng),
        ("photo.jpeg", ContentType::ImageJpeg),
        ("font.woff2", ContentType::ApplicationOctetStream),
    ] {
        assert_eq!(snapshot_content_type(path), expected, "{path}");
    }
}

#[test]
fn load_is_lenient_about_unknown_order_duplicate_entries_and_go_folded_keys() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
    let run =
        Run::create_with_clock(options(fixture.path()), Box::new(clock)).expect("create runtime");
    let manifest = fs::read_to_string(run.manifest_path())
        .expect("read manifest")
        .replace("\"status\": \"planned\"", "\"ſtatus\": \"custom-state\"")
        .replace(
            "\"artifacts\": []",
            concat!(
                "\"artifacts\": [",
                "{\"path\":\"z.json\",\"role\":\"future-role\",\"sha256\":\"z\",\"size_bytes\":-1,",
                "\"evidence_eligibility\":\"future\",\"sensitivity\":\"future\",\"content_type\":\"future/type\",\"extra\":true},",
                "{\"path\":\"z.json\",\"role\":\"report\",\"sha256\":\"z2\",\"size_bytes\":2,",
                "\"evidence_eligibility\":\"feature-evidence\",\"sensitivity\":\"passed\",\"content_type\":\"application/json\"}",
                "]"
            ),
        )
        .replace("\"error\": null", "\"unknown_manifest_key\": 1,\n  \"error\": null");
    fs::write(run.manifest_path(), manifest).expect("write lenient manifest fixture");

    let loaded = Run::load(fixture.path(), "deploy-plan", "alpha-store", "run.alpha")
        .expect("load source-compatible lenient manifest");
    assert_eq!(loaded.status(), "custom-state");
    assert_eq!(loaded.artifacts().len(), 2);
    assert_eq!(loaded.artifacts()[0].path(), "z.json");
    assert_eq!(loaded.artifacts()[1].path(), "z.json");
}

#[test]
fn load_preserves_null_noop_and_rejects_any_known_non_null_type_mismatch() {
    for replacement in [
        "\"remote_write\": false, \"remote_write\": \"wrong\"",
        "\"remote_write\": \"wrong\", \"remote_write\": false",
    ] {
        let fixture = tempfile::tempdir().expect("create fixture");
        write_registry(fixture.path());
        let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
        let run = Run::create_with_clock(options(fixture.path()), Box::new(clock))
            .expect("create runtime");
        let body = fs::read_to_string(run.manifest_path())
            .expect("read manifest")
            .replace("\"remote_write\": false", replacement);
        fs::write(run.manifest_path(), body).expect("write duplicate fixture");
        assert!(Run::load(fixture.path(), "deploy-plan", "alpha-store", "run.alpha").is_err());
    }

    for replacement in [
        "\"remote_write\": null, \"remote_write\": true",
        "\"remote_write\": true, \"remote_write\": null",
    ] {
        let fixture = tempfile::tempdir().expect("create fixture");
        write_registry(fixture.path());
        let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
        let run = Run::create_with_clock(options(fixture.path()), Box::new(clock))
            .expect("create runtime");
        let body = fs::read_to_string(run.manifest_path())
            .expect("read manifest")
            .replace("\"remote_write\": false", replacement);
        fs::write(run.manifest_path(), body).expect("write null control");
        let loaded = Run::load(fixture.path(), "deploy-plan", "alpha-store", "run.alpha")
            .expect("null must be a no-op for non-pointer bool");
        assert!(loaded.remote_write());
    }
}

#[test]
fn manifest_writer_uses_go_html_escaping_and_unicode_15_space_normalization() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0), instant(1_777_424_501, 0)]);
    let mut run =
        Run::create_with_clock(options(fixture.path()), Box::new(clock)).expect("create runtime");
    run.finish(
        RunStatus::Failed,
        vec![
            "\u{205f}<unsafe>\u{2028}&\u{2029}value\u{205f}".to_owned(),
            "<unsafe>\u{2028}&\u{2029}value".to_owned(),
        ],
        Some("\u{3000}synthetic failure\u{3000}".to_owned()),
    )
    .expect("finish failed runtime");

    let body = fs::read_to_string(run.manifest_path()).expect("read escaped manifest");
    assert!(body.contains("\\u003cunsafe\\u003e\\u2028\\u0026\\u2029value"));
    assert_eq!(body.matches("unsafe").count(), 1);
    assert!(body.contains("\"error\": \"synthetic failure\""));
    assert_eq!(
        run.cannot_claim(),
        Some(["<unsafe>\u{2028}&\u{2029}value".to_owned()].as_slice())
    );
    assert_eq!(run.error(), Some("synthetic failure"));
}

#[test]
fn manifest_loader_replaces_invalid_utf8_and_unpaired_surrogates() {
    let fixture = tempfile::tempdir().expect("create fixture");
    write_registry(fixture.path());
    let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
    let run =
        Run::create_with_clock(options(fixture.path()), Box::new(clock)).expect("create runtime");
    let mut body = fs::read(run.manifest_path()).expect("read manifest bytes");
    let commit_offset = body
        .windows(COMMIT.len())
        .position(|window| window == COMMIT.as_bytes())
        .expect("find source commit");
    body[commit_offset] = 0xff;
    body[commit_offset + 1] = 0xfe;
    let error = b"\"error\": null";
    let error_offset = body
        .windows(error.len())
        .position(|window| window == error)
        .expect("find error field");
    body.splice(
        error_offset..error_offset + error.len(),
        b"\"error\": \"\\uD800\\u0061\\uDC00\"".iter().copied(),
    );
    fs::write(run.manifest_path(), body).expect("write replacement fixture");

    let loaded = Run::load(fixture.path(), "deploy-plan", "alpha-store", "run.alpha")
        .expect("load replacement-compatible manifest");
    assert!(loaded.source_commit().starts_with("��"));
    assert_eq!(loaded.error(), Some("�a�"));
}

#[test]
fn every_known_manifest_value_class_rejects_bad_duplicate_in_either_direction() {
    for (needle, bad_then_good, good_then_bad) in [
        (
            "\"source_commit\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
            "\"source_commit\": 7, \"source_commit\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"",
            "\"source_commit\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", \"source_commit\": 7",
        ),
        (
            "\"schema_version\": 1",
            "\"schema_version\": \"bad\", \"schema_version\": 1",
            "\"schema_version\": 1, \"schema_version\": \"bad\"",
        ),
        (
            "\"artifacts\": []",
            "\"artifacts\": {}, \"artifacts\": []",
            "\"artifacts\": [], \"artifacts\": {}",
        ),
        (
            "\"created_at\": \"2026-04-29T01:01:36Z\"",
            "\"created_at\": {}, \"created_at\": \"2026-04-29T01:01:36Z\"",
            "\"created_at\": \"2026-04-29T01:01:36Z\", \"created_at\": {}",
        ),
    ] {
        for replacement in [bad_then_good, good_then_bad] {
            let fixture = tempfile::tempdir().expect("create fixture");
            write_registry(fixture.path());
            let clock = SequenceClock::fixed(vec![instant(1_777_424_496, 0)]);
            let run = Run::create_with_clock(options(fixture.path()), Box::new(clock))
                .expect("create runtime");
            let body = fs::read_to_string(run.manifest_path())
                .expect("read manifest")
                .replace(needle, replacement);
            assert_ne!(body, fs::read_to_string(run.manifest_path()).unwrap());
            fs::write(run.manifest_path(), body).expect("write type mismatch fixture");
            assert!(Run::load(fixture.path(), "deploy-plan", "alpha-store", "run.alpha").is_err());
        }
    }
}
