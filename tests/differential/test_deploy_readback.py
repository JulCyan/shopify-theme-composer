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
SOURCE_LOCATOR_SHA256 = (
    "b31f88a2a2142f172b83a525b9e42e48a92ca287de51954c48fa16713d9e023f"
)
REPOSITORY_ROOT = Path(__file__).resolve().parents[2]
SOURCE_ENV = "SHOPIFY_THEME_COMPOSER_GO_SOURCE"
INPUT_ENV = "SHOPIFY_THEME_COMPOSER_READBACK_DIFF_INPUT"

HEADER = (
    b"/* ------------------------------------------------------------\n"
    b"IMPORTANT: The contents of this file are auto-generated. */\n\t"
)

COMPARISONS = [
    (b'{"a":1,"a":2}', b'{"a":1,"a":2}'),
    (b'{"raw":"\xff"}', b'{"raw":"\xff"}'),
    (b'{"current":true}\n', HEADER + b'{"current":true}\n'),
    (b'{"a":1,"b":2}', b'{"b":2,"a":1}'),
    (b'{"a":1}', b'/* operator note */{"a":1}'),
    (b'{"a":', b'{"a":'),
    (b'{"a":1}', b'{"a":'),
    (b'{"fold":true}', HEADER + b'{"fold":true}'),
    (b'{"control":true}', HEADER + b'{"control":true}'),
    (br'{"surrogate":"\uD800"}', br'{"surrogate":"\uD800"}'),
    (b'{"a":1}{"b":2}', b'{"a":1}{"b":2}'),
]

GO_PROBE = r'''package deployreadback

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type neutralResult struct {
	OK bool `json:"ok"`
	Value string `json:"value,omitempty"`
	Category string `json:"category,omitempty"`
}

func TestComposerNeutralReadbackMatrix(t *testing.T) {
	paths := []string{
		"", ".", "./", " assets//./theme.js ",
		"blocks/../assets/theme.js", "../unsafe", "a/../../b",
		"/absolute/path", "assets/nul\x00.js", "assets/back\\slash.js",
		"\u3000sections/header.liquid\u00a0",
	}
	pathResults := make([]neutralResult, 0, len(paths))
	for _, raw := range paths {
		value, err := cleanThemePath(raw)
		pathResults = append(pathResults, neutralResult{OK: err == nil, Value: value})
	}

	root := os.Getenv("SHOPIFY_THEME_COMPOSER_READBACK_DIFF_INPUT")
	comparePaths := []string{
		"templates/duplicate.json", "templates/raw-invalid.json",
		"config/header.json", "templates/reordered.json",
		"templates/comment.json", "templates/both-invalid.json",
		"templates/pulled-invalid.json", "templates/fold.jſon",
		"templates/control.jzon", "templates/surrogate.json",
		"templates/multiple.json",
	}
	compareResults := make([]neutralResult, 0, len(comparePaths))
	for index, themePath := range comparePaths {
		expected, err := os.ReadFile(filepath.Join(root, fmt.Sprintf("expected-%d.bin", index)))
		if err != nil { t.Fatalf("read neutral expected fixture: %v", err) }
		pulled, err := os.ReadFile(filepath.Join(root, fmt.Sprintf("pulled-%d.bin", index)))
		if err != nil { t.Fatalf("read neutral pulled fixture: %v", err) }
		local := filepath.Join(t.TempDir(), "pulled")
		if err := os.WriteFile(local, pulled, 0600); err != nil {
			t.Fatalf("write neutral pulled fixture: %v", err)
		}
		err = compareExpectedBody(themePath, expected, local)
		category := "passed"
		if err != nil {
			switch message := err.Error(); {
			case strings.Contains(message, "expected input"):
				category = "expected_invalid"
			case strings.Contains(message, "pulled input"):
				category = "pulled_invalid"
			case strings.Contains(message, "content mismatch"):
				category = "mismatch"
			default:
				category = "other"
			}
		}
		compareResults = append(compareResults, neutralResult{OK: err == nil, Category: category})
	}
	durationValues := []time.Duration{
		0, 1, 1000, 1500, 1000000, 1500000,
		1000000000, 1500000000, 5000000000,
		60000000000, 90000000000, 120000000000, 3600000000000,
	}
	durations := make([]string, 0, len(durationValues))
	for _, duration := range durationValues {
		durations = append(durations, duration.String())
	}
	encoded, err := json.Marshal(struct {
		Paths []neutralResult `json:"paths"`
		Comparisons []neutralResult `json:"comparisons"`
		Durations []string `json:"durations"`
	}{pathResults, compareResults, durations})
	if err != nil { t.Fatalf("encode neutral result: %v", err) }
	fmt.Printf("GO_READBACK_MATRIX=%s\n", encoded)
}
'''


class DeployReadbackDifferentialTest(unittest.TestCase):
    def test_frozen_go_and_rust_path_and_byte_matrices_match(self) -> None:
        source_value = os.environ.get(SOURCE_ENV)
        if not source_value:
            self.skipTest(
                f"{SOURCE_ENV} is unset; optional exact-baseline readback differential is skipped"
            )
        source = Path(source_value).resolve()
        if not source.is_dir():
            self.fail(f"{SOURCE_ENV} must name the audited source directory")
        source_file = source / "internal" / "deployreadback" / "readback.go"
        if not source_file.is_file() or (
            hashlib.sha256(source_file.read_bytes()).hexdigest()
            != SOURCE_LOCATOR_SHA256
        ):
            self.fail("audited Go readback source locator drifted from the frozen baseline")
        if (source / ".git").exists():
            head = subprocess.run(
                ["git", "-C", str(source), "rev-parse", "HEAD"],
                check=False,
                capture_output=True,
                text=True,
            )
            if head.returncode != 0 or head.stdout.strip() != AUDIT_BASELINE:
                self.fail("audited Go source SHA drifted from the frozen readback baseline")
        cargo = shutil.which("cargo")
        go = shutil.which("go")
        if cargo is None or go is None:
            self.fail("cargo and go are required for the readback differential")

        with tempfile.TemporaryDirectory(prefix="composer-readback-diff-") as temporary:
            root = Path(temporary)
            for index, (expected, pulled) in enumerate(COMPARISONS):
                (root / f"expected-{index}.bin").write_bytes(expected)
                (root / f"pulled-{index}.bin").write_bytes(pulled)
            probe = root / "readback_probe_test.go"
            probe.write_text(GO_PROBE, encoding="utf-8")
            source_test = (
                source / "internal" / "deployreadback" / "readback_test.go"
            ).resolve()
            if not source_test.is_file():
                self.fail("audited readback test locator is unavailable")
            overlay = root / "overlay.json"
            overlay.write_text(
                json.dumps({"Replace": {str(source_test): str(probe.resolve())}}),
                encoding="utf-8",
            )
            environment = os.environ.copy()
            environment[INPUT_ENV] = str(root)
            go_result = subprocess.run(
                [
                    go,
                    "test",
                    f"-overlay={overlay}",
                    "./internal/deployreadback",
                    "-run",
                    "^TestComposerNeutralReadbackMatrix$",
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
                self.fail("frozen Go readback differential probe failed")
            rust_result = subprocess.run(
                [
                    cargo,
                    "test",
                    "--test",
                    "deploy_readback_contract",
                    "readback_differential_child_entry",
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
                self.fail("Rust readback differential probe failed")

            go_matrix = marker(go_result.stdout, "GO_READBACK_MATRIX")
            rust_matrix = marker(rust_result.stdout, "RUST_READBACK_MATRIX")
            self.assertEqual(json.loads(rust_matrix), json.loads(go_matrix))


def marker(output: str, name: str) -> str:
    matched = re.search(rf"{name}=(\{{.*\}})", output)
    if matched is None:
        raise AssertionError(f"{name} marker was absent")
    return matched.group(1)


if __name__ == "__main__":
    unittest.main()
