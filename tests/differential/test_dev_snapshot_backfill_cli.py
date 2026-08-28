from __future__ import annotations

import copy
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import composer_binary
from dev_snapshot_backfill_test_support import DevSnapshotSandbox


AUDIT_BASELINE = "6fae358a6dcecb51dbc77ae775e2bf3fa665b850"
AUDITED_ORACLE_SHA256 = (
    "6e0536a8a4f4d3d3b2baf0ab1dd94ee25b09dc33e1e34d5a19888458d5a4770b"
)
AUDITED_SOURCE_FILES = {
    "cmd/shopify-theme/main.go": (
        "bd313bfffa30a1e3606b96a4b44d42eb330682e4129c0e405f9cd44c6cf5fd12"
    ),
    "cmd/shopify-theme/main_test.go": (
        "c19913c7d8ce88ae279eedc966999ae2ec3473679b4ac61048f36d353eb77a5c"
    ),
    "internal/devbackfill/devbackfill.go": (
        "2e4901f741d8556a98945526206ef4785b8ac0079d40f435de7eede448ce03ef"
    ),
    "internal/devbackfill/devbackfill_test.go": (
        "ffeae5ccf7c145be183eb6000bde3002ac248eeec4cfa96dbb61bd2b6d3d2e32"
    ),
}
COMMON_CANNOT_CLAIM = [
    "Shopify theme pull was not executed by this command",
    "Connected deploy branch is not updated",
    "Live theme is not changed",
    "PageFly/app-owned JSON is not automatically backfilled",
]
NEUTRAL_ROLLOUT_CLAIM = "all configured store rollouts have not been completed"


class DevSnapshotBackfillCliDifferentialTests(unittest.TestCase):
    maxDiff = None

    def setUp(self) -> None:
        oracle_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_ORACLE")
        source_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_SOURCE")
        if oracle_value is None or source_value is None:
            self.skipTest("audited Go dev snapshot oracle/source are unset")
        oracle = Path(oracle_value)
        mode = oracle.lstat().st_mode if oracle.exists() else 0
        if not stat.S_ISREG(mode) or not os.access(oracle, os.X_OK):
            self.fail("audited Go dev snapshot oracle must be executable")
        if hashlib.sha256(oracle.read_bytes()).hexdigest() != AUDITED_ORACLE_SHA256:
            self.fail("audited Go dev snapshot oracle SHA-256 drifted")
        self.oracle = oracle.resolve()
        source = Path(source_value).resolve()
        for relative, expected in AUDITED_SOURCE_FILES.items():
            candidate = source / relative
            if not candidate.is_file() or hashlib.sha256(candidate.read_bytes()).hexdigest() != expected:
                self.fail("audited Go dev snapshot source locator drifted")
        if (source / ".git").exists():
            head = subprocess.run(
                ["git", "-C", str(source), "rev-parse", "HEAD"],
                capture_output=True,
                text=True,
                check=False,
            )
            if head.returncode != 0 or head.stdout.strip() != AUDIT_BASELINE:
                self.fail("audited Go dev snapshot source SHA drifted")

        self.rust = DevSnapshotSandbox()
        self.reference = DevSnapshotSandbox()
        self.rust.seed_project()
        self.reference.seed_project()

    def tearDown(self) -> None:
        if hasattr(self, "rust"):
            self.rust.close()
        if hasattr(self, "reference"):
            self.reference.close()

    def test_dry_report_runtime_and_local_git_trace_match(self) -> None:
        rust_snapshot = self.rust.seed_standard_snapshot()
        reference_snapshot = self.reference.seed_standard_snapshot()
        rust = self.rust.run_plan(composer_binary(), "dry-diff", snapshot=rust_snapshot)
        reference = self.reference.run_plan(self.oracle, "dry-diff", snapshot=reference_snapshot)
        self.assertEqual(rust.returncode, 0, rust.stderr)
        self.assertEqual(reference.returncode, 0, reference.stderr)
        self.assertEqual(
            normalize_report(json.loads(rust.stdout), self.rust.root, rust_side=True),
            normalize_report(
                json.loads(reference.stdout), self.reference.root, rust_side=False
            ),
        )
        rust_report, rust_manifest = load_runtime(self, self.rust, "dry-diff")
        reference_report, reference_manifest = load_runtime(
            self, self.reference, "dry-diff"
        )
        self.assertEqual(
            normalize_report(rust_report, self.rust.root, rust_side=True),
            normalize_report(reference_report, self.reference.root, rust_side=False),
        )
        self.assertEqual(rust_manifest, reference_manifest)
        self.assertEqual(
            normalize_git_events(self.rust.git_events(), self.rust.root),
            normalize_git_events(self.reference.git_events(), self.reference.root),
        )
        self.assertFalse(self.rust.shopify_log.exists())
        self.assertFalse(self.reference.shopify_log.exists())

    def test_apply_normalized_owner_bytes_and_modes_match(self) -> None:
        for sandbox in (self.rust, self.reference):
            sandbox.seed_standard_snapshot()
            owner = sandbox.root / "stores/alpha-store/templates/noop.json"
            owner.parent.mkdir(parents=True, exist_ok=True)
            owner.write_bytes(b'{"z":2,"a":1}\n')
            owner.chmod(0o755)
            sandbox.write_snapshot("templates/noop.json", b'{"a":1,"z":2}\n')
        rust = self.rust.run_plan(composer_binary(), "apply-diff", apply=True)
        reference = self.reference.run_plan(self.oracle, "apply-diff", apply=True)
        self.assertEqual(rust.returncode, 0, rust.stderr)
        self.assertEqual(reference.returncode, 0, reference.stderr)
        for relative in (
            "src/config/settings_schema.json",
            "stores/alpha-store/config/settings_data.json",
            "stores/alpha-store/sections/header-group.json",
            "stores/alpha-store/templates/index.json",
            "stores/alpha-store/templates/noop.json",
        ):
            rust_target = self.rust.root / relative
            reference_target = self.reference.root / relative
            self.assertEqual(rust_target.read_bytes(), reference_target.read_bytes(), relative)
            self.assertEqual(
                rust_target.stat().st_mode & 0o777,
                reference_target.stat().st_mode & 0o777,
                relative,
            )

    def test_invalid_apply_zero_report_and_failure_runtime_match(self) -> None:
        for sandbox in (self.rust, self.reference):
            sandbox.seed_standard_snapshot()
            sandbox.write_snapshot("sections/broken.json", b'{"broken":')
        rust = self.rust.run_plan(composer_binary(), "invalid-diff", apply=True)
        reference = self.reference.run_plan(self.oracle, "invalid-diff", apply=True)
        self.assertEqual(rust.returncode, 1)
        self.assertEqual(reference.returncode, 1)
        self.assertEqual(
            normalize_report(json.loads(rust.stdout), self.rust.root, rust_side=True),
            normalize_report(
                json.loads(reference.stdout), self.reference.root, rust_side=False
            ),
        )
        rust_report, rust_manifest = load_runtime(
            self, self.rust, "invalid-diff", failed=True
        )
        reference_report, reference_manifest = load_runtime(
            self, self.reference, "invalid-diff", failed=True
        )
        self.assertEqual(
            normalize_report(rust_report, self.rust.root, rust_side=True),
            normalize_report(reference_report, self.reference.root, rust_side=False),
        )
        self.assertEqual(rust_manifest, reference_manifest)

    def test_unsafe_snapshot_failure_phase_matches(self) -> None:
        rust_outside = self.rust.root / "outside"
        reference_outside = self.reference.root / "outside"
        rust_outside.mkdir()
        reference_outside.mkdir()
        rust = self.rust.run_plan(
            composer_binary(), "unsafe-diff", snapshot=rust_outside
        )
        reference = self.reference.run_plan(
            self.oracle, "unsafe-diff", snapshot=reference_outside
        )
        self.assertEqual(rust.returncode, 1)
        self.assertEqual(reference.returncode, 1)
        self.assertIn("--snapshot must match", rust.stderr)
        self.assertIn("--snapshot must match", reference.stderr)
        self.assertEqual(
            normalize_report(json.loads(rust.stdout), self.rust.root, rust_side=True),
            normalize_report(
                json.loads(reference.stdout), self.reference.root, rust_side=False
            ),
        )

    def test_missing_target_normalization_edge_bytes_match(self) -> None:
        body = (
            b'/* neutral transport note */\n'
            b'{"separator":"\xe2\x80\xa8\xe2\x80\xa9","invalid":"\xff",'
            b'"lone_high":"\\ud800","lone_low":"\\udc00",'
            b'"duplicate":1,"duplicate":2,"large":9007199254740993}\n'
        )
        for sandbox in (self.rust, self.reference):
            sandbox.write_snapshot("templates/edge.json", body, run_id="edge")
        rust = self.rust.run_plan(
            composer_binary(),
            "edge-diff",
            snapshot=self.rust.snapshot_root("edge"),
            apply=True,
        )
        reference = self.reference.run_plan(
            self.oracle,
            "edge-diff",
            snapshot=self.reference.snapshot_root("edge"),
            apply=True,
        )
        self.assertEqual(rust.returncode, 0, rust.stderr)
        self.assertEqual(reference.returncode, 0, reference.stderr)
        rust_target = self.rust.root / "stores/alpha-store/templates/edge.json"
        reference_target = (
            self.reference.root / "stores/alpha-store/templates/edge.json"
        )
        self.assertEqual(rust_target.read_bytes(), reference_target.read_bytes())
        normalized = rust_target.read_bytes()
        self.assertIn(b'"duplicate": 2', normalized)
        self.assertIn(b"9007199254740993", normalized)
        self.assertIn(b"\\u2028\\u2029", normalized)
        self.assertEqual(normalized.count(b"\xef\xbf\xbd"), 3)
        self.assertEqual(rust_target.stat().st_mode & 0o777, 0o644)

    def test_runtime_source_unavailable_claim_domains_match(self) -> None:
        rust_snapshot = self.rust.seed_standard_snapshot("claims")
        reference_snapshot = self.reference.seed_standard_snapshot("claims")
        environment = {
            "BACKFILL_FAKE_GIT_FAIL_MATCH": "rev-parse",
            "BACKFILL_FAKE_GIT_FAIL_CODE": "23",
        }
        rust = self.rust.run_plan(
            composer_binary(),
            "claims-diff",
            snapshot=rust_snapshot,
            extra_environment=environment,
        )
        reference = self.reference.run_plan(
            self.oracle,
            "claims-diff",
            snapshot=reference_snapshot,
            extra_environment=environment,
        )
        self.assertEqual(rust.returncode, 0, rust.stderr)
        self.assertEqual(reference.returncode, 0, reference.stderr)
        self.assertEqual(
            normalize_report(json.loads(rust.stdout), self.rust.root, rust_side=True),
            normalize_report(
                json.loads(reference.stdout), self.reference.root, rust_side=False
            ),
        )
        _, rust_manifest = load_runtime(self, self.rust, "claims-diff")
        _, reference_manifest = load_runtime(
            self, self.reference, "claims-diff"
        )
        self.assertEqual(rust_manifest, reference_manifest)


def normalize_report(
    report: dict[str, object], root: Path, *, rust_side: bool
) -> dict[str, object]:
    normalized = copy.deepcopy(report)
    normalized.pop("evidence_finalize", None)
    for key, value in list(normalized.items()):
        if isinstance(value, str):
            normalized[key] = value.replace(str(root), "<ROOT>")
    if normalized.get("stage"):
        if rust_side and normalized["stage"] != "Shopify Theme Composer local dev JSON backfill plan":
            raise AssertionError("Rust dev snapshot stage drifted")
        normalized["stage"] = "<product-stage>"
    claims = normalized.get("cannot_claim")
    if claims is not None:
        if not isinstance(claims, list) or claims[:4] != COMMON_CANNOT_CLAIM or len(claims) != 5:
            raise AssertionError("dev snapshot Cannot Claim shape drifted")
        if rust_side and claims[4] != NEUTRAL_ROLLOUT_CLAIM:
            raise AssertionError("Rust neutral rollout limitation drifted")
        claims[4] = "<fixed-rollout-limitation>"
    for bucket in ("accepted_paths", "rejected_paths"):
        values = normalized.get(bucket)
        if isinstance(values, list):
            for decision in values:
                if isinstance(decision, dict) and isinstance(decision.get("reason"), str):
                    decision["reason"] = decision["reason"].replace(str(root), "<ROOT>")
    return normalized


def load_runtime(
    case: unittest.TestCase,
    sandbox: DevSnapshotSandbox,
    run_id: str,
    *,
    failed: bool = False,
) -> tuple[dict[str, object], dict[str, object]]:
    runtime = sandbox.root / ".runtime/dev-json-backfill/alpha-store" / run_id
    report_bytes = (runtime / "reports/dev-json-backfill.json").read_bytes()
    manifest = json.loads((runtime / "run-manifest.json").read_bytes())
    case.assertEqual(manifest["status"], "failed" if failed else "succeeded")
    case.assertEqual(manifest["artifacts"][0]["sha256"], hashlib.sha256(report_bytes).hexdigest())
    normalized = copy.deepcopy(manifest)
    normalized["created_at"] = "<timestamp>"
    normalized["completed_at"] = "<timestamp>"
    normalized["artifacts"][0]["sha256"] = "<report-sha256>"
    normalized["artifacts"][0]["size_bytes"] = "<report-size>"
    if failed:
        case.assertIn("cannot apply", normalized["error"] if "error" in normalized else "")
        normalized["error"] = "<safe-operation-error>"
    return json.loads(report_bytes), normalized


def normalize_git_events(events: list[dict[str, object]], root: Path) -> list[dict[str, object]]:
    normalized = copy.deepcopy(events)
    for event in normalized:
        event["cwd"] = str(event["cwd"]).replace(str(root), "<ROOT>")
        event["argv"] = [str(value).replace(str(root), "<ROOT>") for value in event["argv"]]
        if {"fetch", "pull", "push", "clone", "remote"}.intersection(event["argv"]):
            raise AssertionError("dev snapshot invoked Git remote behavior")
    return normalized


if __name__ == "__main__":
    unittest.main()
