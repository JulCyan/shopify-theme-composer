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
REPOSITORY_ROOT = Path(__file__).resolve().parents[2]
SOURCE_ENV = "SHOPIFY_THEME_COMPOSER_GO_SOURCE"
ROOT_ENV = "SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_ROOT"
CURSOR_ENV = "SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_CURSOR"
DEPLOY_ENV = "SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_DEPLOY"

SHOPIFY_BOT_NAME = "shopify[bot]"
SHOPIFY_BOT_EMAIL = "79544226+shopify[bot]@users.noreply.github.com"

GO_PROBE = r'''package backfillplan

import (
    "context"
    "encoding/json"
    "fmt"
    "os"
    "strings"
    "testing"
)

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

func TestComposerNeutralCursorWindow(t *testing.T) {
    window, err := analyzeCursorWindow(
        context.Background(),
        os.Getenv("SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_ROOT"),
        "alpha-store",
        os.Getenv("SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_CURSOR"),
        os.Getenv("SHOPIFY_THEME_COMPOSER_BACKFILL_DIFF_DEPLOY"),
    )
    if err != nil { t.Fatalf("analyze neutral cursor window: %v", err) }
    projected := struct {
        OperationalPaths []string `json:"operational_paths"`
        ArtifactExcludedPaths []string `json:"artifact_excluded_paths"`
        DeferredPaths []string `json:"deferred_paths"`
        BaseByPath map[string]string `json:"base_by_path"`
        DeferredReasonByPath map[string]string `json:"deferred_reason_by_path"`
        Provenance []PathProvenance `json:"provenance"`
    }{
        window.OperationalPaths,
        window.ArtifactExcludedPaths,
        window.DeferredPaths,
        window.BaseByPath,
        window.DeferredReasonByPath,
        window.Provenance,
    }
    encoded, err := json.Marshal(projected)
    if err != nil { t.Fatalf("encode neutral cursor window: %v", err) }
    fmt.Printf("GO_BACKFILL_CURSOR=%s\n", encoded)
}
'''


class BackfillCursorDifferentialTest(unittest.TestCase):
    maxDiff = None

    def test_frozen_go_and_rust_cursor_windows_match(self) -> None:
        source_value = os.environ.get(SOURCE_ENV)
        if not source_value:
            self.skipTest(
                f"{SOURCE_ENV} is unset; optional exact-baseline backfill cursor "
                "differential is skipped"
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
        }
        for path, expected_sha256 in expected_files.items():
            if not path.is_file():
                self.fail("audited backfill source locator is unavailable")
            if hashlib.sha256(path.read_bytes()).hexdigest() != expected_sha256:
                self.fail("audited backfill source locator drifted")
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
        git = shutil.which("git")
        if cargo is None or go is None or git is None:
            self.fail("cargo, go, and git are required for the cursor differential")

        with tempfile.TemporaryDirectory(prefix="composer-backfill-cursor-diff-") as temporary:
            temporary_root = Path(temporary)
            repository = temporary_root / "repository"
            repository.mkdir()
            self.run_git(git, repository, "init", "-q", "-b", "source")
            self.run_git(
                git, repository, "config", "user.name", "Neutral Operator"
            )
            self.run_git(
                git,
                repository,
                "config",
                "user.email",
                "operator@example.invalid",
            )
            self.run_git(git, repository, "config", "commit.gpgsign", "false")
            (repository / "templates").mkdir()
            (repository / "assets").mkdir()
            (repository / "templates" / "index.json").write_text(
                '{"sections":{},"order":[]}\n', encoding="utf-8"
            )
            self.run_git(git, repository, "add", "-A")
            self.run_git(git, repository, "commit", "-q", "-m", "neutral base")
            cursor = self.run_git(git, repository, "rev-parse", "HEAD")

            (repository / "templates" / "index.json").write_text(
                '{"sections":{"main":{}},"order":["main"]}\n',
                encoding="utf-8",
            )
            self.run_git(git, repository, "add", "-A")
            bot_environment = {
                "GIT_AUTHOR_NAME": SHOPIFY_BOT_NAME,
                "GIT_AUTHOR_EMAIL": SHOPIFY_BOT_EMAIL,
                "GIT_COMMITTER_NAME": SHOPIFY_BOT_NAME,
                "GIT_COMMITTER_EMAIL": SHOPIFY_BOT_EMAIL,
            }
            self.run_git(
                git,
                repository,
                "commit",
                "-q",
                "-m",
                "neutral operational template change",
                extra_environment=bot_environment,
            )
            (repository / "assets" / "theme.js").write_text(
                "console.log('neutral');\n", encoding="utf-8"
            )
            self.run_git(git, repository, "add", "-A")
            self.run_git(
                git,
                repository,
                "commit",
                "-q",
                "-m",
                "neutral untrusted code change",
            )
            deploy = self.run_git(git, repository, "rev-parse", "HEAD")

            probe = temporary_root / "cursor_probe_test.go"
            probe.write_text(GO_PROBE, encoding="utf-8")
            source_test = source / "internal" / "backfillplan" / "cursor_test.go"
            overlay = temporary_root / "overlay.json"
            overlay.write_text(
                json.dumps({"Replace": {str(source_test.resolve()): str(probe.resolve())}}),
                encoding="utf-8",
            )
            environment = os.environ.copy()
            environment.update(
                {
                    ROOT_ENV: str(repository),
                    CURSOR_ENV: cursor,
                    DEPLOY_ENV: deploy,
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
                    "^TestComposerNeutralCursorWindow$",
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
                diagnostic = safe_go_diagnostic(
                    go_result.stdout + "\n" + go_result.stderr,
                    source,
                    temporary_root,
                )
                self.fail(
                    "frozen Go backfill cursor differential probe failed: "
                    f"{diagnostic}"
                )
            rust_result = subprocess.run(
                [
                    cargo,
                    "test",
                    "--test",
                    "backfill_cursor_contract",
                    "cursor_differential_child_entry",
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
                self.fail("Rust backfill cursor differential probe failed")

            go_window = marker(go_result.stdout, "GO_BACKFILL_CURSOR")
            rust_window = marker(rust_result.stdout, "RUST_BACKFILL_CURSOR")
            go_value = json.loads(go_window)
            normalize_internal_window_collections(go_value)
            self.assertEqual(json.loads(rust_window), go_value)

    def run_git(
        self,
        executable: str,
        root: Path,
        *arguments: str,
        extra_environment: dict[str, str] | None = None,
    ) -> str:
        environment = os.environ.copy()
        environment["GIT_CONFIG_NOSYSTEM"] = "1"
        if extra_environment:
            environment.update(extra_environment)
        completed = subprocess.run(
            [executable, "-C", str(root), *arguments],
            env=environment,
            check=False,
            capture_output=True,
            text=True,
        )
        if completed.returncode != 0:
            self.fail("neutral Git fixture command failed")
        return completed.stdout.strip()


def marker(output: str, name: str) -> str:
    matched = re.search(rf"{name}=(\{{.*\}})", output)
    if matched is None:
        raise AssertionError(f"{name} marker was absent")
    return matched.group(1)


def normalize_internal_window_collections(value: dict[str, object]) -> None:
    for field in (
        "operational_paths",
        "artifact_excluded_paths",
        "deferred_paths",
        "provenance",
    ):
        if value.get(field) is None:
            value[field] = []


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
