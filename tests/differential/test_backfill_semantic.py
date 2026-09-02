from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest


AUDIT_BASELINE = "6fae358a6dcecb51dbc77ae775e2bf3fa665b850"
BACKFILL_SOURCE_SHA256 = (
    "67eaa926dc3dae2544747d3c8e9da4c925299cc9ae707b8c23af55b1d42e161d"
)
CURSOR_TEST_SHA256 = (
    "8607594ee3cb794360c6c49274c5f0f8c028ae9eb7b5e020e87c976b887d0e27"
)
JSON_SOURCE_SHA256 = (
    "603b945a71b2116de54f62763652e40fe1cc8b35f52494530333b4d161529fca"
)
RECONCILE_SOURCE_SHA256 = (
    "3b29652bc58799c852d1b1face29c3d2457842beff3b910dea9d4a5a5588d47b"
)
REPOSITORY_ROOT = Path(__file__).resolve().parents[2]
SOURCE_ENV = "SHOPIFY_THEME_COMPOSER_GO_SOURCE"


GO_PROBE = r'''package backfillplan

import (
    "encoding/json"
    "fmt"
    "strings"
    "testing"
)

type composerSemanticCase struct {
    name string
    path string
    target []byte
    targetExists bool
    current []byte
    currentExists bool
    base []byte
    baseExists bool
    candidate []byte
}

type composerSemanticProjection struct {
    Name string `json:"name"`
    Comparison string `json:"comparison"`
    WriteAction string `json:"write_action"`
    JSONPointers []string `json:"json_pointers"`
    SemanticEqual bool `json:"semantic_equal"`
    Changed bool `json:"changed"`
    Summary string `json:"summary"`
    ErrorClass string `json:"error_class"`
    Materialized string `json:"materialized"`
}

type composerDepthProjection struct {
    Depth int `json:"depth"`
    Comparison string `json:"comparison"`
    WriteAction string `json:"write_action"`
}

func fixtureCommit(t *testing.T, root string) string {
    t.Helper()
    output, err := runGit(root, "rev-parse", "HEAD")
    if err != nil { t.Fatal(err) }
    return strings.TrimSpace(output)
}

func commitAsShopifyBot(t *testing.T, root, message string) {
    t.Helper()
    runFixtureGit(
        t,
        root,
        "-c", "user.name=" + "shopify[bot]",
        "-c", "user.email=" + "79544226+shopify[bot]@users.noreply.github.com",
        "commit", "-m", message,
    )
}

func TestComposerNeutralSemanticCases(t *testing.T) {
    header := []byte("/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n")
    localeCurrent := append(append([]byte(nil), header...), []byte(`{"general":{"title":"Base"},"local":{"kept":true}}`)...)
    hugeExponent := "1" + strings.Repeat("0", 256)
    hugePriorExponent := strings.Repeat("9", 256)
    cases := []composerSemanticCase{
        {
            name: "non_overlap", path: "templates/index.json",
            target: []byte(`{"settings":{"local":"Local","heading":"Base"}}`), targetExists: true,
            current: []byte(`{"settings":{"local":"Local","heading":"Base"}}`), currentExists: true,
            base: []byte(`{"settings":{"heading":"Base","local":"Base"}}`), baseExists: true,
            candidate: []byte(`{"settings":{"heading":"Remote","local":"Base"}}`),
        },
        {
            name: "number_noop", path: "config/settings_data.json",
            target: []byte("{\n  \"whole\": 1,\n  \"precise\": 90071992547409931234567890.000\n}\n"), targetExists: true,
            current: []byte("{\n  \"whole\": 1,\n  \"precise\": 90071992547409931234567890.000\n}\n"), currentExists: true,
            base: []byte(`{"whole":1,"precise":90071992547409931234567890}`), baseExists: true,
            candidate: []byte(`{"precise":9007199254740993123456789e1,"whole":1e0}`),
        },
        {
            name: "conflict", path: "templates/index.json",
            target: []byte(`{"general":{"title":"Local"}}`), targetExists: true,
            current: []byte(`{"general":{"title":"Local"}}`), currentExists: true,
            base: []byte(`{"general":{"title":"Base"}}`), baseExists: true,
            candidate: []byte(`{"general":{"title":"Remote"}}`),
        },
        {
            name: "missing_base", path: "templates/index.json",
            targetExists: false, currentExists: false, baseExists: false,
            candidate: []byte("{\n  \"owner\": \"deploy\"\n}\n"),
        },
        {
            name: "locale_header", path: "locales/custom.json",
            target: localeCurrent, targetExists: true,
            current: localeCurrent, currentExists: true,
            base: []byte(`{"general":{"title":"Base"}}`), baseExists: true,
            candidate: []byte(`{"general":{"title":"Remote"}}`),
        },
        {
            name: "duplicate_decoded_key", path: "templates/index.json",
            target: []byte(`{"a":1}`), targetExists: true,
            current: []byte(`{"a":1}`), currentExists: true,
            base: []byte(`{"a":1}`), baseExists: true,
            candidate: []byte(`{"a":1,"\u0061":2}`),
        },
        {
            name: "huge_exponent_noop", path: "templates/index.json",
            target: []byte(`{"value":1e` + hugeExponent + `}`), targetExists: true,
            current: []byte(`{"value":1e` + hugeExponent + `}`), currentExists: true,
            base: []byte(`{"value":1e` + hugeExponent + `}`), baseExists: true,
            candidate: []byte(`{"value":10e` + hugePriorExponent + `}`),
        },
        {
            name: "lone_surrogate", path: "templates/index.json",
            target: []byte(`{"value":"Base"}`), targetExists: true,
            current: []byte(`{"value":"Base"}`), currentExists: true,
            base: []byte(`{"value":"Base"}`), baseExists: true,
            candidate: []byte(`{"value":"\ud800"}`),
        },
        {
            name: "invalid_utf8_string", path: "templates/index.json",
            target: []byte(`{"value":"Base"}`), targetExists: true,
            current: []byte(`{"value":"Base"}`), currentExists: true,
            base: []byte(`{"value":"Base"}`), baseExists: true,
            candidate: []byte{'{', '"', 'v', 'a', 'l', 'u', 'e', '"', ':', '"', 0xff, '"', '}'},
        },
        {
            name: "line_separator", path: "templates/index.json",
            target: []byte(`{"value":"Base"}`), targetExists: true,
            current: []byte(`{"value":"Base"}`), currentExists: true,
            base: []byte(`{"value":"Base"}`), baseExists: true,
            candidate: []byte("{\"value\":\"\u2028\"}"),
        },
    }
    projected := make([]composerSemanticProjection, 0, len(cases))
    for _, item := range cases {
        summary, materialized := summarizePathWithCurrent(
            item.path,
            item.target,
            item.targetExists,
            item.current,
            item.currentExists,
            item.base,
            item.baseExists,
            item.candidate,
        )
        pointers := append([]string{}, summary.JSONPointers...)
        errorClass := ""
        if summary.Error != "" {
            errorClass = summary.Comparison
        }
        projected = append(projected, composerSemanticProjection{
            Name: item.name,
            Comparison: summary.Comparison,
            WriteAction: summary.WriteAction,
            JSONPointers: pointers,
            SemanticEqual: summary.SemanticEqual,
            Changed: summary.Changed,
            Summary: summary.Summary,
            ErrorClass: errorClass,
            Materialized: string(materialized),
        })
    }
    encoded, err := json.Marshal(projected)
    if err != nil { t.Fatalf("encode neutral semantic cases: %v", err) }
    fmt.Printf("GO_BACKFILL_SEMANTIC=%s\n", encoded)
}

func TestComposerJSONDepthBoundary(t *testing.T) {
    projected := make([]composerDepthProjection, 0, 3)
    for _, depth := range []int{10000, 10001, 10002} {
        nested := []byte(strings.Repeat("[", depth) + "0" + strings.Repeat("]", depth))
        summary, _ := summarizePathWithCurrent(
            "templates/index.json",
            nested,
            true,
            nested,
            true,
            nested,
            true,
            nested,
        )
        projected = append(projected, composerDepthProjection{
            Depth: depth,
            Comparison: summary.Comparison,
            WriteAction: summary.WriteAction,
        })
    }
    encoded, err := json.Marshal(projected)
    if err != nil { t.Fatalf("encode semantic depth boundary: %v", err) }
    fmt.Printf("GO_BACKFILL_SEMANTIC_DEPTH=%s\n", encoded)
}
'''


class BackfillSemanticDifferentialTest(unittest.TestCase):
    maxDiff = None

    def test_frozen_go_and_rust_semantic_cases_match(self) -> None:
        source_value = os.environ.get(SOURCE_ENV)
        if not source_value:
            self.skipTest(
                f"{SOURCE_ENV} is unset; optional exact-baseline backfill "
                "semantic differential is skipped"
            )
        source = Path(source_value).resolve()
        if not source.is_dir():
            self.fail(f"{SOURCE_ENV} must name the audited source directory")
        expected_files = {
            source / "internal" / "backfillplan" / "backfillplan.go": (
                BACKFILL_SOURCE_SHA256
            ),
            source / "internal" / "backfillplan" / "cursor_test.go": (
                CURSOR_TEST_SHA256
            ),
            source / "internal" / "shopifyjson" / "json.go": JSON_SOURCE_SHA256,
            source / "internal" / "shopifyjson" / "reconcile.go": (
                RECONCILE_SOURCE_SHA256
            ),
        }
        for path, expected_sha256 in expected_files.items():
            if not path.is_file():
                self.fail("audited semantic source locator is unavailable")
            if hashlib.sha256(path.read_bytes()).hexdigest() != expected_sha256:
                self.fail("audited semantic source locator drifted")
        if (source / ".git").exists():
            head = subprocess.run(
                ["git", "-C", str(source), "rev-parse", "HEAD"],
                check=False,
                capture_output=True,
                text=True,
            )
            if head.returncode != 0 or head.stdout.strip() != AUDIT_BASELINE:
                self.fail("audited Go source SHA drifted from the frozen baseline")
        cargo = shutil.which("cargo")
        go = shutil.which("go")
        if cargo is None or go is None:
            self.fail("cargo and go are required for the semantic differential")

        with tempfile.TemporaryDirectory(prefix="composer-backfill-semantic-diff-") as temporary:
            temporary_root = Path(temporary)
            probe = temporary_root / "semantic_probe_test.go"
            probe.write_text(GO_PROBE, encoding="utf-8")
            source_test = source / "internal" / "backfillplan" / "cursor_test.go"
            overlay = temporary_root / "overlay.json"
            overlay.write_text(
                json.dumps(
                    {"Replace": {str(source_test.resolve()): str(probe.resolve())}}
                ),
                encoding="utf-8",
            )
            environment = child_environment()
            environment.update(
                {
                    "GOCACHE": str(temporary_root / "go-cache"),
                    "GOFLAGS": "-mod=readonly",
                }
            )
            go_result = subprocess.run(
                [
                    go,
                    "test",
                    f"-overlay={overlay}",
                    "./internal/backfillplan",
                    "-run",
                    "^TestComposer(NeutralSemanticCases|JSONDepthBoundary)$",
                    "-count=1",
                    "-v",
                ],
                cwd=source,
                env=environment,
                check=False,
                capture_output=True,
                text=True,
            )
            if go_result.returncode != 0:
                self.fail(
                    "frozen Go backfill semantic probe failed: "
                    f"{safe_go_diagnostic(go_result.stdout + go_result.stderr, source, temporary_root)}"
                )
            environment["SHOPIFY_THEME_COMPOSER_BACKFILL_SEMANTIC_CHILD"] = "1"
            rust_result = subprocess.run(
                [
                    cargo,
                    "test",
                    "--test",
                    "backfill_semantic_contract",
                    "semantic_differential_child_entry",
                    "--",
                    "--exact",
                    "--nocapture",
                ],
                cwd=REPOSITORY_ROOT,
                env=environment,
                check=False,
                capture_output=True,
                text=True,
            )
            if rust_result.returncode != 0:
                self.fail("Rust backfill semantic differential probe failed")

            environment[
                "SHOPIFY_THEME_COMPOSER_SEMANTIC_JSON_DEPTH_DIFFERENTIAL"
            ] = "1"
            rust_depth_result = subprocess.run(
                [
                    cargo,
                    "test",
                    "--test",
                    "backfill_semantic_contract",
                    "semantic_json_depth_differential_child_entry",
                    "--",
                    "--exact",
                    "--nocapture",
                ],
                cwd=REPOSITORY_ROOT,
                env=environment,
                check=False,
                capture_output=True,
                text=True,
            )
            if rust_depth_result.returncode != 0:
                self.fail("Rust backfill semantic depth differential probe failed")

            go_value = json.loads(marker(go_result.stdout, "GO_BACKFILL_SEMANTIC"))
            rust_value = json.loads(marker(rust_result.stdout, "RUST_BACKFILL_SEMANTIC"))
            self.assertEqual(rust_value, go_value)
            go_depth = json.loads(
                marker(go_result.stdout, "GO_BACKFILL_SEMANTIC_DEPTH")
            )
            rust_depth = json.loads(
                marker(
                    rust_depth_result.stdout,
                    "RUST_BACKFILL_SEMANTIC_DEPTH",
                )
            )
            self.assertEqual(rust_depth, go_depth)


def child_environment() -> dict[str, str]:
    allowed = (
        "PATH",
        "HOME",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "GOPATH",
        "GOROOT",
        "GOMODCACHE",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "CARGO_TARGET_DIR",
        "CARGO_NET_OFFLINE",
        "RUSTC",
        "RUSTDOC",
    )
    return {name: value for name in allowed if (value := os.environ.get(name)) is not None}


def marker(output: str, name: str) -> str:
    matched = re.search(rf"{name}=(\[.*\])", output)
    if matched is None:
        raise AssertionError(f"{name} marker was absent")
    return matched.group(1)


def safe_go_diagnostic(output: str, source: Path, temporary_root: Path) -> str:
    lines = []
    for line in output.splitlines():
        if line.startswith("# ") or line.startswith("FAIL\t"):
            continue
        lines.append(
            line.replace(str(source), "<audited-source>").replace(
                str(temporary_root), "<temporary-root>"
            )
        )
    return " | ".join(lines[-8:]) or "no safe child diagnostic"


if __name__ == "__main__":
    unittest.main()
