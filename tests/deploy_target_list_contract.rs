use shopify_theme_composer::deploy::target::{
    RequestOptions, ResolutionStatus, TargetProcessContext, ThemeListProcessError, ThemeListRunner,
    new_requested_target, parse_theme_list_output, resolve_shopify_target,
    resolve_shopify_target_with_runner, resolve_theme_list_output,
    revalidate_shopify_target_with_runner,
};

fn requested_target() -> shopify_theme_composer::deploy::target::RequestedTarget {
    new_requested_target(RequestOptions {
        store: "alpha-store".to_owned(),
        store_label: "Alpha Store".to_owned(),
        shopify_store: "example.myshopify.com".to_owned(),
        source_class: "config".to_owned(),
        deploy_branch: "deploy/config/alpha-store/catalog".to_owned(),
        ops_purpose: "catalog".to_owned(),
        target_theme_id: "42".to_owned(),
        target_theme_name: String::new(),
        expected_role: "unpublished".to_owned(),
        expected_connected_branch: "deploy/config/alpha-store/catalog".to_owned(),
    })
    .expect("construct target request")
}

#[test]
fn parser_extracts_first_array_to_last_bracket_and_normalizes_every_generic_id_shape() {
    let bytes = r#"notice before JSON
[
  null,
  {},
  {"id": null},
  {"id": " 42　", "name": " Raw Name ", "role": "RawRole", "processing": true},
  {"id": 9007199254740993},
  {"id": 1.5},
  {"id": 2.5},
  {"id": 1e21},
  {"id": -0},
  {"id": true},
  {"id": [null, "raw", 0.000001, false, {"z": 2, "a": "x"}]},
  {"id": {"z": 2, "a": [true, null, "raw"]}}
]
epilogue"#
        .as_bytes();

    let themes = parse_theme_list_output(bytes).expect("parse source-compatible theme list");
    assert_eq!(themes.len(), 12);
    assert_eq!(themes[0].id, "<nil>");
    assert_eq!(themes[1].id, "<nil>");
    assert_eq!(themes[2].id, "<nil>");
    assert_eq!(themes[3].id, "42");
    assert_eq!(themes[3].name, " Raw Name ");
    assert_eq!(themes[3].role, "RawRole");
    assert!(themes[3].processing);
    assert_eq!(themes[4].id, "9007199254740992");
    assert_eq!(themes[5].id, "2");
    assert_eq!(themes[6].id, "2");
    assert_eq!(themes[7].id, "1000000000000000000000");
    assert_eq!(themes[8].id, "-0");
    assert_eq!(themes[9].id, "true");
    assert_eq!(themes[10].id, "[<nil> raw 1e-06 false map[a:x z:2]]");
    assert_eq!(themes[11].id, "map[a:[true <nil> raw] z:2]");
    assert!(themes.iter().all(|theme| {
        theme.connected_branch.is_empty()
            && theme.preview_url.is_empty()
            && theme.editor_url.is_empty()
    }));
}

#[test]
fn parser_preserves_go_replacement_key_fold_duplicate_and_null_noop_semantics() {
    let mut bytes = r#"prefix [{"ID":"first","id":" second ","name":"before","NAME":null,"role":null,"ROLE":"raw-role","processing":true,"proceſſing":null,"unknown":{"bad":true}},{"id":"7","name":""#
        .as_bytes()
        .to_vec();
    bytes.extend_from_slice(&[0xf0, 0x9f, 0x92]);
    bytes.extend_from_slice(br#"\ud800tail","role":null}] suffix"#);

    let themes = parse_theme_list_output(&bytes).expect("parse replacement matrix");
    assert_eq!(themes[0].id, "second");
    assert_eq!(themes[0].name, "before");
    assert_eq!(themes[0].role, "raw-role");
    assert!(themes[0].processing);
    assert_eq!(themes[1].name, "����tail");
    assert_eq!(themes[1].role, "");
}

#[test]
fn any_nonnull_wrong_known_scalar_type_fails_regardless_of_duplicate_order() {
    for payload in [
        r#"[{"name":7,"NAME":"valid"}]"#,
        r#"[{"name":"valid","NAME":7}]"#,
        r#"[{"role":false,"ROLE":"valid"}]"#,
        r#"[{"role":"valid","ROLE":false}]"#,
        r#"[{"processing":0,"proceſſing":true}]"#,
        r#"[{"processing":true,"proceſſing":0}]"#,
    ] {
        assert!(
            parse_theme_list_output(payload.as_bytes()).is_err(),
            "payload must fail: {payload}"
        );
    }

    for payload in [
        b"no array".as_slice(),
        br#"prefix [{"id":1e400}] suffix"#,
        br#"prefix [17] suffix"#,
        br#"prefix [{"id":"42"}] suffix ]"#,
    ] {
        assert!(parse_theme_list_output(payload).is_err());
    }
}

#[test]
fn list_output_resolution_has_error_only_for_decode_and_preserves_normal_gate_errors() {
    let request = requested_target();
    let tainted = "synthetic-credential-value";
    let invalid = format!("prefix [{tainted}");
    let (resolution, target) = resolve_theme_list_output(&request, invalid.as_bytes());
    assert_eq!(resolution.status, ResolutionStatus::Error);
    assert!(!resolution.binding_matched);
    assert_eq!(resolution.summary, "parse shopify theme list failed");
    let error = resolution.error.expect("decode error string");
    assert!(error.contains("target-list-decode-invalid"));
    assert!(error.contains("verify Shopify CLI JSON"));
    assert!(!error.contains(tainted));
    assert!(target.is_none());

    for (payload, expected) in [
        (r#"[{"id":"7"}]"#, ResolutionStatus::TargetMissing),
        (r#"[{"id":"42"},{"id":"42"}]"#, ResolutionStatus::Ambiguous),
        (
            r#"[{"id":"42","role":"unpublished","processing":true}]"#,
            ResolutionStatus::Error,
        ),
    ] {
        let (resolution, target) = resolve_theme_list_output(&request, payload.as_bytes());
        assert_eq!(resolution.status, expected);
        assert!(resolution.error.is_none());
        assert!(target.is_none());
    }
}

enum FakeResult {
    Output(Vec<u8>),
    Failure(ThemeListProcessError),
}

struct FakeRunner {
    calls: Vec<String>,
    result: Option<FakeResult>,
}

impl ThemeListRunner for FakeRunner {
    fn run_theme_list(
        &mut self,
        _context: &TargetProcessContext,
        shopify_store: &str,
    ) -> Result<Vec<u8>, ThemeListProcessError> {
        self.calls.push(shopify_store.to_owned());
        match self.result.take().expect("one fake result") {
            FakeResult::Output(output) => Ok(output),
            FakeResult::Failure(error) => Err(error),
        }
    }
}

#[test]
fn blank_store_stops_before_runner_and_process_failures_are_closed_and_taint_free() {
    let context = TargetProcessContext::background();
    let mut blank = requested_target();
    blank.shopify_store = "\u{205f}\u{3000}".to_owned();
    let mut runner = FakeRunner {
        calls: Vec::new(),
        result: None,
    };
    let (resolution, target) = resolve_shopify_target_with_runner(&blank, &context, &mut runner);
    assert_eq!(resolution.status, ResolutionStatus::Error);
    assert_eq!(resolution.summary, "shopify store is required");
    assert!(resolution.error.is_none());
    assert!(target.is_none());
    assert!(runner.calls.is_empty());

    for (failure, expected_fragment) in [
        (ThemeListProcessError::Start, "shopify-cli-start-failed"),
        (
            ThemeListProcessError::Exit(Some(23)),
            "Shopify CLI exited with status 23",
        ),
        (
            ThemeListProcessError::Exit(None),
            "without a positive exit status",
        ),
        (ThemeListProcessError::Cancelled, "shopify-cli-cancelled"),
        (ThemeListProcessError::Wait, "shopify-cli-wait-failed"),
        (ThemeListProcessError::Capture, "shopify-cli-capture-failed"),
    ] {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            result: Some(FakeResult::Failure(failure)),
        };
        let (resolution, target) =
            resolve_shopify_target_with_runner(&requested_target(), &context, &mut runner);
        assert_eq!(resolution.status, ResolutionStatus::CliUnavailable);
        assert_eq!(resolution.summary, "shopify theme list failed");
        let error = resolution.error.expect("safe process error");
        assert!(error.contains(expected_fragment), "{error}");
        assert!(!error.contains("synthetic-credential-value"));
        assert_eq!(runner.calls, ["example.myshopify.com"]);
        assert!(target.is_none());
    }
}

#[test]
fn successful_runner_output_flows_to_selector_without_structured_process_fields() {
    let mut runner = FakeRunner {
        calls: Vec::new(),
        result: Some(FakeResult::Output(
            br#"notice [{"id":"42","name":"Preview","role":"unpublished"}] done"#.to_vec(),
        )),
    };
    let (resolution, target) = resolve_shopify_target_with_runner(
        &requested_target(),
        &TargetProcessContext::background(),
        &mut runner,
    );
    assert_eq!(resolution.status, ResolutionStatus::Resolved);
    assert!(resolution.error.is_none());
    assert!(!resolution.binding_matched);
    assert_eq!(target.expect("resolved target").theme_id, "42");
    assert_eq!(runner.calls, ["example.myshopify.com"]);
    assert_eq!(
        serde_json::to_string(&resolution).expect("serialize closed resolution"),
        concat!(
            "{\"status\":\"resolved\",\"binding_matched\":false,",
            "\"summary\":\"target resolved from Shopify theme list; ",
            "connected branch declared from request\"}"
        )
    );
}

#[test]
fn push_preflight_revalidation_ignores_name_but_rejects_id_role_or_declared_branch_drift() {
    let request = requested_target();
    let (_, frozen) = resolve_theme_list_output(
        &request,
        br#"[{"id":"42","name":"Frozen Name","role":"unpublished"}]"#,
    );
    let frozen = frozen.expect("freeze initial target");

    let mut renamed = FakeRunner {
        calls: Vec::new(),
        result: Some(FakeResult::Output(
            br#"[{"id":"42","name":"Renamed Theme","role":"unpublished"}]"#.to_vec(),
        )),
    };
    revalidate_shopify_target_with_runner(
        &request,
        &frozen,
        &TargetProcessContext::background(),
        &mut renamed,
    )
    .expect("theme name is not part of push-preflight identity");

    let cases = [
        (
            frozen.clone(),
            br#"[{"id":"43","name":"Renamed Theme","role":"unpublished"}]"#.as_slice(),
        ),
        (
            frozen.clone(),
            br#"[{"id":"42","name":"Renamed Theme","role":"development"}]"#.as_slice(),
        ),
        (
            {
                let mut drifted = frozen.clone();
                drifted.connected_branch = "deploy/config/store/other".to_owned();
                drifted
            },
            br#"[{"id":"42","name":"Renamed Theme","role":"unpublished"}]"#.as_slice(),
        ),
    ];
    for (frozen, output) in cases {
        let mut runner = FakeRunner {
            calls: Vec::new(),
            result: Some(FakeResult::Output(output.to_vec())),
        };
        let error = revalidate_shopify_target_with_runner(
            &request,
            &frozen,
            &TargetProcessContext::background(),
            &mut runner,
        )
        .expect_err("target drift must stop before push");
        assert!(error.to_string().contains("Shopify target"));
        assert_eq!(runner.calls, ["example.myshopify.com"]);
    }
}

#[test]
fn target_differential_child_entry() {
    let Some(root) = std::env::var_os("SHOPIFY_THEME_COMPOSER_TARGET_DIFF_INPUT") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let rows = parse_theme_list_output(
        &std::fs::read(root.join("matrix.bin")).expect("read target differential matrix"),
    )
    .expect("parse target differential matrix");
    let replacement = parse_theme_list_output(
        &std::fs::read(root.join("replacement.bin")).expect("read target replacement matrix"),
    )
    .expect("parse target replacement matrix");
    let invalid = (0..3)
        .map(|index| {
            parse_theme_list_output(
                &std::fs::read(root.join(format!("invalid-{index}.bin")))
                    .expect("read invalid target differential case"),
            )
            .is_err()
        })
        .collect::<Vec<_>>();
    let project = |theme: &shopify_theme_composer::deploy::target::Theme| {
        serde_json::json!({
            "ID": theme.id,
            "Name": theme.name,
            "Role": theme.role,
            "Processing": theme.processing,
        })
    };
    let output = serde_json::json!({
        "rows": rows.iter().map(project).collect::<Vec<_>>(),
        "replacement": replacement.iter().map(project).collect::<Vec<_>>(),
        "invalid": invalid,
    });
    println!(
        "RUST_TARGET_MATRIX={}",
        serde_json::to_string(&output).expect("encode Rust target differential result")
    );
}

#[cfg(unix)]
mod system_process_contract {
    use std::fs;
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;
    use std::process::{Child, Command, Output, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::{TargetProcessContext, requested_target, resolve_shopify_target};

    const CHILD_MODE: &str = "SHOPIFY_THEME_COMPOSER_TARGET_PROCESS_CHILD";
    const CHILD_MODE_VALUE: &str = "deploy-target-list-v1";
    const PARENT_SENTINEL: &str = "SHOPIFY_THEME_COMPOSER_TEST_INHERITANCE_SENTINEL";

    struct Fixture {
        _temporary: tempfile::TempDir,
        bin: PathBuf,
        empty_bin: PathBuf,
        caller_cwd: PathBuf,
        log: PathBuf,
        result: PathBuf,
        ready: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temporary = tempfile::tempdir().expect("create target process fixture");
            let bin = temporary.path().join("bin");
            let empty_bin = temporary.path().join("empty-bin");
            let caller_cwd = temporary.path().join("caller cwd");
            fs::create_dir(&bin).expect("create fake executable directory");
            fs::create_dir(&empty_bin).expect("create empty executable directory");
            fs::create_dir(&caller_cwd).expect("create caller cwd");
            let caller_cwd = caller_cwd.canonicalize().expect("canonicalize caller cwd");
            let executable = bin.join("shopify");
            fs::write(
                &executable,
                r#"#!/bin/sh
{
  printf 'CWD\t%s\n' "$PWD"
  for arg in "$@"; do printf 'ARG\t%s\n' "$arg"; done
  printf 'ENV\t%s\t%s\t%s\n' \
    "$SHOPIFY_THEME_COMPOSER_TEST_INHERITANCE_SENTINEL" \
    "$SHOPIFY_CLI_AGENT_INFO" "$SHOPIFY_CLI_AGENT_IDS"
  if IFS= read -r input; then
    printf 'STDIN\t%s\n' "$input"
  else
    printf 'STDIN\t<eof>\n'
  fi
} > "$FAKE_TARGET_LOG"
case "$FAKE_TARGET_SCENARIO" in
  success)
    printf 'notice:'
    printf '[{"id":"42","name":"Preview","role":"unpublished"}]' >&2
    printf ':done'
    exit 0
    ;;
  nonzero)
    printf 'synthetic-credential-value' >&1
    printf 'synthetic-credential-value' >&2
    exit 23
    ;;
  cancel)
    printf ready > "$FAKE_TARGET_READY"
    while :; do :; done
    ;;
  *) exit 91 ;;
esac
"#,
            )
            .expect("write fake Shopify executable");
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
                .expect("make fake Shopify executable runnable");
            Self {
                bin,
                empty_bin,
                caller_cwd,
                log: temporary.path().join("process.log"),
                result: temporary.path().join("result.json"),
                ready: temporary.path().join("ready"),
                _temporary: temporary,
            }
        }

        fn run(&self, scenario: &str) -> Output {
            let path = if scenario == "missing" {
                &self.empty_bin
            } else {
                &self.bin
            };
            let mut command = Command::new(
                std::env::current_exe().expect("resolve target integration test binary"),
            );
            command
                .arg("system_process_contract::target_process_child_entry")
                .arg("--exact")
                .arg("--nocapture")
                .arg("--test-threads=1")
                .current_dir(&self.caller_cwd)
                .env(CHILD_MODE, CHILD_MODE_VALUE)
                .env("FAKE_TARGET_SCENARIO", scenario)
                .env("FAKE_TARGET_LOG", &self.log)
                .env("FAKE_TARGET_RESULT", &self.result)
                .env("FAKE_TARGET_READY", &self.ready)
                .env(PARENT_SENTINEL, "inherited-parent")
                .env("SHOPIFY_CLI_AGENT_INFO", "poison-info")
                .env("SHOPIFY_CLI_AGENT_IDS", "poison-ids")
                .env("PATH", path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = command.spawn().expect("start isolated target process test");
            child
                .stdin
                .take()
                .expect("isolated target child stdin")
                .write_all(b"caller-stdin-must-not-reach-shopify\n")
                .expect("write caller stdin sentinel");
            wait_with_timeout(child, Duration::from_secs(5))
        }
    }

    fn wait_with_timeout(mut child: Child, timeout: Duration) -> Output {
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    return child
                        .wait_with_output()
                        .expect("collect isolated target process output");
                }
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("isolated target process test exceeded its test-owned deadline");
                }
            }
        }
    }

    fn expected_info() -> String {
        format!(
            "n:shopify-theme-composer|v:{}|p:none|m:none",
            env!("CARGO_PKG_VERSION")
        )
    }

    fn assert_child_success(output: &Output) {
        assert!(
            output.status.success(),
            "isolated target test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !output
                .stdout
                .windows(26)
                .any(|value| { value == b"synthetic-credential-value" })
        );
        assert!(
            !output
                .stderr
                .windows(26)
                .any(|value| { value == b"synthetic-credential-value" })
        );
    }

    #[test]
    fn target_process_child_entry() {
        if std::env::var(CHILD_MODE).as_deref() != Ok(CHILD_MODE_VALUE) {
            return;
        }
        let scenario = std::env::var("FAKE_TARGET_SCENARIO").expect("target child scenario");
        let context = TargetProcessContext::background();
        if scenario == "cancel-before" {
            context.cancel();
        } else if scenario == "cancel" {
            let cancellation = context.clone();
            let ready =
                PathBuf::from(std::env::var_os("FAKE_TARGET_READY").expect("target ready path"));
            thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !ready.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                cancellation.cancel();
            });
        }
        let (resolution, target) = resolve_shopify_target(&requested_target(), &context);
        let result = json!({"resolution": resolution, "target": target});
        fs::write(
            std::env::var_os("FAKE_TARGET_RESULT").expect("target result path"),
            serde_json::to_vec(&result).expect("encode target process result"),
        )
        .expect("write target process result");
    }

    #[test]
    fn system_runner_preserves_exact_process_policy_and_combined_stream_order() {
        let fixture = Fixture::new();
        let output = fixture.run("success");
        assert_child_success(&output);
        let record = fs::read_to_string(&fixture.log).expect("read fake process record");
        assert_eq!(
            record,
            format!(
                concat!(
                    "CWD\t{}\n",
                    "ARG\ttheme\nARG\tlist\nARG\t--store\n",
                    "ARG\texample.myshopify.com\nARG\t--json\n",
                    "ENV\tinherited-parent\t{}\t",
                    "s:shopify-theme-composer|r:deploy-execution\n",
                    "STDIN\t<eof>\n"
                ),
                fixture.caller_cwd.display(),
                expected_info()
            )
        );
        let result: serde_json::Value =
            serde_json::from_slice(&fs::read(&fixture.result).expect("read target success result"))
                .expect("decode target success result");
        assert_eq!(result["resolution"]["status"], "resolved");
        assert_eq!(result["target"]["theme_id"], "42");
    }

    #[test]
    fn system_runner_closes_start_nonzero_and_caller_cancel_without_tainted_output() {
        for (scenario, expected) in [
            ("missing", "shopify-cli-start-failed"),
            ("cancel-before", "shopify-cli-cancelled"),
            ("nonzero", "status 23"),
            ("cancel", "shopify-cli-cancelled"),
        ] {
            let fixture = Fixture::new();
            let output = fixture.run(scenario);
            assert_child_success(&output);
            let result = fs::read_to_string(&fixture.result).expect("read failure result");
            assert!(result.contains("cli-unavailable"), "{scenario}: {result}");
            assert!(result.contains(expected), "{scenario}: {result}");
            assert!(!result.contains("synthetic-credential-value"));
            if matches!(scenario, "missing" | "cancel-before") {
                assert!(!fixture.log.exists(), "{scenario} must stop before spawn");
            }
        }
    }
}
