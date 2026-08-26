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
INPUT_ENV = "SHOPIFY_THEME_COMPOSER_TARGET_DIFF_INPUT"

MATRIX = """notice before JSON
[
  {"id": null},
  {"id": " 42　"},
  {"id": 9007199254740993},
  {"id": 1.5},
  {"id": 2.5},
  {"id": 1e21},
  {"id": -0},
  {"id": true},
  {"id": [null, "raw", 0.000001, false, {"z": 2, "a": "x"}]},
  {"id": {"z": 2, "a": [true, null, "raw"]}},
  {"ID": "first", "id": " second ", "name": "before", "NAME": null,
   "processing": true, "proceſſing": null}
]
epilogue""".encode()

REPLACEMENT = (
    b'prefix [{"id":"7","name":"'
    + bytes([0xF0, 0x9F, 0x92])
    + b'\\ud800tail"}] suffix'
)

INVALID = [
    b'[{"name":7,"NAME":"valid"}]',
    '[{"processing":true,"proceſſing":0}]'.encode(),
    b'[{"id":1e400}]',
]

GO_PROBE = r'''package deployreadback

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"testing"
)

func TestComposerNeutralTargetMatrix(t *testing.T) {
	root := os.Getenv("SHOPIFY_THEME_COMPOSER_TARGET_DIFF_INPUT")
	read := func(name string) []byte {
		value, err := os.ReadFile(filepath.Join(root, name))
		if err != nil { t.Fatalf("read neutral input: %v", err) }
		return value
	}
	rows, err := ParseThemeListOutput(read("matrix.bin"))
	if err != nil { t.Fatalf("parse neutral matrix: %v", err) }
	replacement, err := ParseThemeListOutput(read("replacement.bin"))
	if err != nil { t.Fatalf("parse replacement matrix: %v", err) }
	invalid := make([]bool, 0, 3)
	for index := 0; index < 3; index++ {
		_, err := ParseThemeListOutput(read(fmt.Sprintf("invalid-%d.bin", index)))
		invalid = append(invalid, err != nil)
	}
	encoded, err := json.Marshal(struct {
		Rows []Theme `json:"rows"`
		Replacement []Theme `json:"replacement"`
		Invalid []bool `json:"invalid"`
	}{rows, replacement, invalid})
	if err != nil { t.Fatalf("encode neutral result: %v", err) }
	fmt.Printf("GO_TARGET_MATRIX=%s\n", encoded)
}
'''


class DeployTargetDifferentialTest(unittest.TestCase):
    def test_frozen_go_and_rust_target_matrices_match(self) -> None:
        source_value = os.environ.get(SOURCE_ENV)
        if not source_value:
            self.skipTest(
                f"{SOURCE_ENV} is unset; optional exact-baseline target differential is skipped"
            )
        source = Path(source_value).resolve()
        if not source.is_dir():
            self.fail(f"{SOURCE_ENV} must name the audited source directory")
        source_file = source / "internal" / "deployreadback" / "readback.go"
        if not source_file.is_file() or (
            hashlib.sha256(source_file.read_bytes()).hexdigest()
            != SOURCE_LOCATOR_SHA256
        ):
            self.fail("audited Go target source locator drifted from the frozen baseline")
        if (source / ".git").exists():
            head = subprocess.run(
                ["git", "-C", str(source), "rev-parse", "HEAD"],
                check=False,
                capture_output=True,
                text=True,
            )
            if head.returncode != 0 or head.stdout.strip() != AUDIT_BASELINE:
                self.fail("audited Go source SHA drifted from the frozen target baseline")
        cargo = shutil.which("cargo")
        go = shutil.which("go")
        if cargo is None or go is None:
            self.fail("cargo and go are required for the target differential")

        with tempfile.TemporaryDirectory(prefix="composer-target-diff-") as temporary:
            root = Path(temporary)
            (root / "matrix.bin").write_bytes(MATRIX)
            (root / "replacement.bin").write_bytes(REPLACEMENT)
            for index, value in enumerate(INVALID):
                (root / f"invalid-{index}.bin").write_bytes(value)
            probe = root / "target_probe_test.go"
            probe.write_text(GO_PROBE, encoding="utf-8")
            source_test = (
                source / "internal" / "deployreadback" / "readback_test.go"
            ).resolve()
            if not source_test.is_file():
                self.fail("audited target source locator is unavailable")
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
                    "^TestComposerNeutralTargetMatrix$",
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
                self.fail("frozen Go target differential probe failed")
            rust_result = subprocess.run(
                [
                    cargo,
                    "test",
                    "--test",
                    "deploy_target_list_contract",
                    "target_differential_child_entry",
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
                self.fail("Rust target differential probe failed")

            go_matrix = marker(go_result.stdout, "GO_TARGET_MATRIX")
            rust_matrix = marker(rust_result.stdout, "RUST_TARGET_MATRIX")
            self.assertEqual(json.loads(rust_matrix), json.loads(go_matrix))


def marker(output: str, name: str) -> str:
    matched = re.search(rf"{name}=(\{{.*\}})", output)
    if matched is None:
        raise AssertionError(f"{name} marker was absent")
    return matched.group(1)


if __name__ == "__main__":
    unittest.main()
