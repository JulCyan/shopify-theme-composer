from __future__ import annotations

import copy
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import (
    CompositionSandbox,
    artifact_inventory,
    assert_exact_git_contract,
    composer_binary,
)


AUDIT_BASELINE = "6fae358a6dcecb51dbc77ae775e2bf3fa665b850"


class PathNormalizationContractTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory(prefix="composer-normalization-")
        self.root = Path(self.temporary.name).resolve() / "project"
        (self.root / "src").mkdir(parents=True)
        (self.root / "stores" / "alpha-store").mkdir(parents=True)
        self.report = {
            "source_root": str(self.root / "src"),
            "store_root": str(self.root / "stores" / "alpha-store"),
        }

    def tearDown(self) -> None:
        self.temporary.cleanup()

    def test_rejects_lexical_parent_alias_instead_of_resolving_it(self) -> None:
        for field in ("source_root", "store_root"):
            with self.subTest(field=field):
                expected = Path(self.report[field])
                alias_ancestor = expected.parent / f"{field}-alias-ancestor"
                alias_ancestor.mkdir()
                report = copy.deepcopy(self.report)
                report[field] = str(alias_ancestor / ".." / expected.name)

                with self.assertRaisesRegex(
                    AssertionError, f"{field} raw path mismatch"
                ):
                    normalize_project_paths(report, self.root)

    def test_rejects_symlink_alias_instead_of_resolving_it(self) -> None:
        for field in ("source_root", "store_root"):
            with self.subTest(field=field):
                expected = Path(self.report[field])
                alias = expected.parent / f"{field}-alias"
                try:
                    alias.symlink_to(expected, target_is_directory=True)
                except (NotImplementedError, OSError) as error:
                    self.skipTest(f"directory symlink unavailable: {error}")
                report = copy.deepcopy(self.report)
                report[field] = str(alias)

                with self.assertRaisesRegex(
                    AssertionError, f"{field} raw path mismatch"
                ):
                    normalize_project_paths(report, self.root)


class CompositionDifferentialTests(unittest.TestCase):
    def setUp(self) -> None:
        oracle_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_ORACLE")
        if oracle_value is None:
            self.skipTest(
                "SHOPIFY_THEME_COMPOSER_GO_ORACLE is unset; optional exact-baseline "
                f"{AUDIT_BASELINE} differential is skipped"
            )
        self.oracle = Path(oracle_value)
        if not self.oracle.is_file() or not os.access(self.oracle, os.X_OK):
            self.fail(
                "SHOPIFY_THEME_COMPOSER_GO_ORACLE must name an executable file for audited "
                f"baseline expectation {AUDIT_BASELINE}: {self.oracle}"
            )
        self.oracle = self.oracle.resolve()
        self.rust = CompositionSandbox()
        self.reference = CompositionSandbox()

    def tearDown(self) -> None:
        if hasattr(self, "rust"):
            self.rust.close()
        if hasattr(self, "reference"):
            self.reference.close()

    def test_common_check_json_matches_after_narrow_normalization(self) -> None:
        rust = self.rust.run(
            "check",
            "--root",
            str(self.rust.root),
            "--store",
            "alpha-store",
            "--json",
            binary=composer_binary(),
        )
        reference = self.reference.run(
            "check",
            "--root",
            str(self.reference.root),
            "--store",
            "alpha-store",
            "--json",
            binary=self.oracle,
        )

        self.assertEqual(rust.returncode, reference.returncode)
        self.assertEqual(rust.stderr, reference.stderr)
        rust_report = json.loads(rust.stdout)
        reference_report = json.loads(reference.stdout)
        self.assertNotIn("repository_hygiene", rust_report)
        self.assertIn("repository_hygiene", reference_report)
        reference_report.pop("repository_hygiene")
        self.assertEqual(
            normalize_project_paths(rust_report, self.rust.root),
            normalize_project_paths(reference_report, self.reference.root),
        )
        self.assertTrue(rust.stdout.endswith("\n"))
        self.assertTrue(reference.stdout.endswith("\n"))
        assert_exact_git_contract(self, self.rust)
        assert_exact_git_contract(self, self.reference)
        self.assertEqual(self.rust.shopify_calls(), [])
        self.assertEqual(self.reference.shopify_calls(), [])

    def test_replacement_build_artifact_hash_modes_and_stream_facts_match(self) -> None:
        for sandbox in (self.rust, self.reference):
            output = sandbox.root / "dist" / "alpha-store"
            (output / "unknown-root").mkdir(parents=True)
            (output / "unknown-root" / "stale.txt").write_text("stale", encoding="utf-8")
            sibling = sandbox.root / "dist" / "beta-store"
            sibling.mkdir()
            (sibling / "keep.txt").write_text("keep", encoding="utf-8")

        arguments = (
            "build",
            "--root",
            ".",
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
        )
        rust = self.rust.run(*arguments, binary=composer_binary(), cwd=self.rust.root)
        reference = self.reference.run(*arguments, binary=self.oracle, cwd=self.reference.root)

        self.assertEqual(rust.returncode, reference.returncode)
        self.assertEqual(rust.stderr, reference.stderr)
        self.assertEqual(rust.stdout, reference.stdout)
        self.assertEqual(
            parse_build_facts(rust.stdout),
            {
                "store": "alpha-store",
                "out": "dist/alpha-store",
                "overlays": "true",
                "status": "ready",
                "deliverable": "true",
                "root_sha256": parse_build_facts(reference.stdout)["root_sha256"],
            },
        )

        rust_output = self.rust.root / "dist" / "alpha-store"
        reference_output = self.reference.root / "dist" / "alpha-store"
        rust_inventory = artifact_inventory(rust_output)
        reference_inventory = artifact_inventory(reference_output)
        self.assertEqual(rust_inventory, reference_inventory)
        self.assertEqual(
            parse_build_facts(rust.stdout)["root_sha256"],
            parse_build_facts(reference.stdout)["root_sha256"],
        )
        for sandbox, output in (
            (self.rust, rust_output),
            (self.reference, reference_output),
        ):
            self.assertFalse((output / "unknown-root").exists())
            self.assertFalse((output / "manifest.json").exists())
            self.assertFalse((output / "patches.json").exists())
            self.assertEqual(
                (sandbox.root / "dist" / "beta-store" / "keep.txt").read_text(
                    encoding="utf-8"
                ),
                "keep",
            )
            assert_exact_git_contract(self, sandbox)
            self.assertEqual(sandbox.shopify_calls(), [])


def normalize_project_paths(report: dict, project_root: Path) -> dict:
    normalized = copy.deepcopy(report)
    expected_source = str(project_root / "src")
    expected_store = str(project_root / "stores" / "alpha-store")
    if normalized["source_root"] != expected_source:
        raise AssertionError(
            "source_root raw path mismatch: "
            f"expected {expected_source!r}, got {normalized['source_root']!r}"
        )
    if normalized["store_root"] != expected_store:
        raise AssertionError(
            "store_root raw path mismatch: "
            f"expected {expected_store!r}, got {normalized['store_root']!r}"
        )
    normalized["source_root"] = "<PROJECT>/src"
    normalized["store_root"] = "<PROJECT>/stores/alpha-store"
    return normalized


BUILD_LINE = re.compile(
    r"^built theme for (?P<store>[^ ]+) at (?P<out>[^ ]+) "
    r"overlays=(?P<overlays>true|false) status=(?P<status>[^ ]+) "
    r"deliverable=(?P<deliverable>true|false) "
    r"root_sha256=(?P<root_sha256>[0-9a-f]{64})\n$"
)


def parse_build_facts(stdout: str) -> dict[str, str]:
    match = BUILD_LINE.fullmatch(stdout)
    if match is None:
        raise AssertionError(f"unexpected build summary: {stdout!r}")
    return match.groupdict()


if __name__ == "__main__":
    unittest.main()
