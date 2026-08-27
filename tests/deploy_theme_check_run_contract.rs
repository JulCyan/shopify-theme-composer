use std::path::Path;

use shopify_theme_composer::deploy::target::TargetProcessContext;
use shopify_theme_composer::deploy::theme_check::{
    FrozenThemeCheckRunRuntime, THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM, ThemeCheckError,
    ThemeCheckOutput, ThemeCheckProcessFailure, ThemeCheckProcessOutput, ThemeCheckRunError,
    ThemeCheckRunResult, run_frozen_theme_check_with_runtime,
};

#[derive(Clone, Debug, Eq, PartialEq)]
struct TextSummary(&'static str);

#[derive(Clone, Debug, Eq, PartialEq)]
struct JsonSnapshot(&'static str);

#[derive(Default)]
struct RecordingRuntime {
    events: Vec<String>,
    fail_at: Option<&'static str>,
    text: ThemeCheckProcessOutput,
    json: ThemeCheckProcessOutput,
    parsed_json_length: usize,
    verify_count: usize,
}

impl RecordingRuntime {
    fn stable() -> Self {
        Self {
            text: ThemeCheckProcessOutput::success(b"text".to_vec()),
            json: ThemeCheckProcessOutput::success(b"json".to_vec()),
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

impl FrozenThemeCheckRunRuntime<()> for RecordingRuntime {
    type TextSummary = TextSummary;
    type JsonSnapshot = JsonSnapshot;

    fn build_command(
        &mut self,
        _canonical_command: &[String],
        _snapshot: &(),
        output: ThemeCheckOutput,
    ) -> Result<Vec<String>, ThemeCheckError> {
        let label = output.as_str();
        self.events.push(format!("build:{label}"));
        self.fail(if output == ThemeCheckOutput::Text {
            "build-text"
        } else {
            "build-json"
        })?;
        Ok(vec![label.to_owned()])
    }

    fn run_text(
        &mut self,
        _context: &TargetProcessContext,
        _project_root: &Path,
        command: &[String],
    ) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
        assert_eq!(command, ["text"]);
        self.events.push("run:text".to_owned());
        Ok(self.text.clone())
    }

    fn run_json(
        &mut self,
        _context: &TargetProcessContext,
        _project_root: &Path,
        command: &[String],
    ) -> Result<ThemeCheckProcessOutput, ThemeCheckError> {
        assert_eq!(command, ["json"]);
        self.events.push("run:json".to_owned());
        Ok(self.json.clone())
    }

    fn verify_snapshot(&mut self, _snapshot: &mut ()) -> Result<(), ThemeCheckError> {
        self.verify_count += 1;
        self.events.push(format!("verify:{}", self.verify_count));
        self.fail(if self.verify_count == 1 {
            "verify-text"
        } else {
            "verify-json"
        })
    }

    fn parse_text(&mut self, _body: &[u8]) -> Result<Self::TextSummary, ThemeCheckError> {
        self.events.push("parse:text".to_owned());
        self.fail("parse-text")?;
        Ok(TextSummary("parsed-text"))
    }

    fn parse_json(&mut self, body: &[u8]) -> Result<Self::JsonSnapshot, ThemeCheckError> {
        self.events.push("parse:json".to_owned());
        self.parsed_json_length = body.len();
        self.fail("parse-json")?;
        Ok(JsonSnapshot("parsed-json"))
    }

    fn verify_consistency(
        &mut self,
        _text: &Self::TextSummary,
        _text_failure: Option<ThemeCheckProcessFailure>,
        _json: &Self::JsonSnapshot,
        _json_failure: Option<ThemeCheckProcessFailure>,
    ) -> Result<(), ThemeCheckError> {
        self.events.push("consistency".to_owned());
        self.fail("consistency")
    }
}

fn command() -> Vec<String> {
    [
        "shopify",
        "theme",
        "check",
        "--path",
        "dist/alpha-store",
        "--config",
        "config/theme-check.deploy.yml",
        "--fail-level",
        "error",
        "--no-color",
        "--output",
        "text",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn run(
    runtime: &mut RecordingRuntime,
) -> Result<ThemeCheckRunResult<TextSummary, JsonSnapshot>, ThemeCheckRunError> {
    run_frozen_theme_check_with_runtime(
        &TargetProcessContext::background(),
        Path::new("/project"),
        &command(),
        &mut (),
        runtime,
    )
}

#[test]
fn successful_run_is_strictly_text_verify_parse_json_verify_parse_consistency() {
    let mut runtime = RecordingRuntime::stable();
    let result = run(&mut runtime).expect("successful run");
    assert_eq!(result.text_summary, TextSummary("parsed-text"));
    assert_eq!(result.json_snapshot, JsonSnapshot("parsed-json"));
    assert_eq!(
        result.cannot_claim(),
        [THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM]
    );
    assert_eq!(
        runtime.events,
        [
            "build:text",
            "run:text",
            "verify:1",
            "parse:text",
            "build:json",
            "run:json",
            "verify:2",
            "parse:json",
            "consistency",
        ]
    );
}

#[test]
fn every_failure_stops_at_the_exact_observable_prefix() {
    let cases: &[(&str, &[&str], bool)] = &[
        ("build-text", &["build:text"], false),
        (
            "verify-text",
            &["build:text", "run:text", "verify:1"],
            false,
        ),
        (
            "parse-text",
            &["build:text", "run:text", "verify:1", "parse:text"],
            false,
        ),
        (
            "build-json",
            &[
                "build:text",
                "run:text",
                "verify:1",
                "parse:text",
                "build:json",
            ],
            false,
        ),
        (
            "verify-json",
            &[
                "build:text",
                "run:text",
                "verify:1",
                "parse:text",
                "build:json",
                "run:json",
                "verify:2",
            ],
            true,
        ),
        (
            "parse-json",
            &[
                "build:text",
                "run:text",
                "verify:1",
                "parse:text",
                "build:json",
                "run:json",
                "verify:2",
                "parse:json",
            ],
            true,
        ),
        (
            "consistency",
            &[
                "build:text",
                "run:text",
                "verify:1",
                "parse:text",
                "build:json",
                "run:json",
                "verify:2",
                "parse:json",
                "consistency",
            ],
            true,
        ),
    ];

    for (point, expected, json_child_started) in cases {
        let mut runtime = RecordingRuntime::stable();
        runtime.fail_at = Some(point);
        let error = run(&mut runtime).expect_err(point);
        assert_eq!(error.error.category(), *point);
        assert_eq!(error.json_child_started, *json_child_started, "{point}");
        assert_eq!(
            error.cannot_claim(),
            if *json_child_started {
                vec![THEME_CHECK_JSON_CAPTURE_CANNOT_CLAIM]
            } else {
                Vec::new()
            },
            "{point}"
        );
        assert_eq!(runtime.events, *expected, "{point}");
    }
}

#[test]
fn process_failure_precedence_allows_only_exit_one_to_reach_verification() {
    for (label, failure, expected, json_started, exit_code) in [
        (
            "text-start",
            ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Start, false),
            vec!["build:text", "run:text"],
            false,
            None,
        ),
        (
            "text-exit-23",
            ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Exit(Some(23)), true),
            vec!["build:text", "run:text"],
            false,
            Some(23),
        ),
    ] {
        let mut runtime = RecordingRuntime::stable();
        runtime.text = failure;
        let error = run(&mut runtime).expect_err(label);
        assert_eq!(error.error.category(), "text-process");
        assert_eq!(error.error.exit_code(), exit_code);
        assert_eq!(error.json_child_started, json_started);
        assert_eq!(runtime.events, expected);
    }

    let mut text_exit_one = RecordingRuntime::stable();
    text_exit_one.text = ThemeCheckProcessOutput::exited(b"text".to_vec(), 1);
    text_exit_one.json = ThemeCheckProcessOutput::exited(b"json".to_vec(), 1);
    run(&mut text_exit_one).expect("exit one belongs to parser consistency");

    let mut json_start = RecordingRuntime::stable();
    json_start.json = ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Start, false);
    let error = run(&mut json_start).expect_err("JSON start failure");
    assert_eq!(error.error.category(), "json-process");
    assert!(!error.json_child_started);

    let mut json_exit = RecordingRuntime::stable();
    json_exit.json =
        ThemeCheckProcessOutput::failed(ThemeCheckProcessFailure::Exit(Some(23)), true);
    let error = run(&mut json_exit).expect_err("JSON non-one failure");
    assert_eq!(error.error.category(), "json-process");
    assert_eq!(error.error.exit_code(), Some(23));
    assert!(error.json_child_started);
}

#[test]
fn json_capture_has_no_shared_64_mib_cap_before_parser() {
    let mut runtime = RecordingRuntime::stable();
    runtime.json = ThemeCheckProcessOutput::success(vec![b'j'; (64 << 20) + 1]);
    run(&mut runtime).expect("large JSON reaches parser");
    assert_eq!(runtime.parsed_json_length, (64 << 20) + 1);
}
