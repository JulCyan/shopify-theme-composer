from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from typing import Any
import unittest


REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
PROJECT_FIXTURE = REPOSITORY_ROOT / "tests" / "fixtures" / "minimal-project"
GIT_FIXTURE = REPOSITORY_ROOT / "tests" / "fixtures" / "fake_backfill_cli_git.py"
BOT_NAME = "shopify[bot]"
BOT_EMAIL = "79544226+shopify[bot]@users.noreply.github.com"


class BackfillSandbox:
    def __init__(self) -> None:
        self._temporary = tempfile.TemporaryDirectory(prefix="composer-backfill-cli-")
        temporary_root = Path(self._temporary.name).resolve()
        self.root = temporary_root / "project"
        shutil.copytree(PROJECT_FIXTURE, self.root)
        self.bin = temporary_root / "bin"
        self.bin.mkdir()
        self.git_log = temporary_root / "git-events.jsonl"
        self.shopify_log = temporary_root / "shopify-events.jsonl"
        self.real_git = shutil.which("git", path="/opt/homebrew/bin:/usr/bin:/bin")
        if self.real_git is None:
            self.close()
            raise unittest.SkipTest("Git is required for the local backfill fixture")
        self._write_executable("git", GIT_FIXTURE.read_text(encoding="utf-8"))
        self._write_executable(
            "shopify",
            """from pathlib import Path
import os
Path(os.environ["BACKFILL_FAKE_SHOPIFY_LOG"]).write_text("unexpected\\n", encoding="utf-8")
raise SystemExit(97)
""",
        )
        self.environment = {
            "PATH": f"{self.bin}:/opt/homebrew/bin:/usr/bin:/bin",
            "BACKFILL_REAL_GIT": self.real_git,
            "BACKFILL_FAKE_GIT_LOG": str(self.git_log),
            "BACKFILL_FAKE_SHOPIFY_LOG": str(self.shopify_log),
            "LC_ALL": "C",
            "LANG": "C",
        }

    def close(self) -> None:
        self._temporary.cleanup()

    def _write_executable(self, name: str, body: str) -> None:
        target = self.bin / name
        target.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
        target.chmod(0o755)

    def run_cli(
        self,
        binary: Path,
        *arguments: str,
        extra_environment: dict[str, str] | None = None,
        timeout: int = 90,
    ) -> subprocess.CompletedProcess[str]:
        environment = self.environment.copy()
        if extra_environment:
            environment.update(extra_environment)
        return subprocess.run(
            [str(binary), *arguments],
            cwd=self.root,
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="strict",
            timeout=timeout,
            check=False,
        )

    def git(self, *arguments: str, environment: dict[str, str] | None = None) -> str:
        git_environment = {
            "PATH": "/opt/homebrew/bin:/usr/bin:/bin",
            "GIT_TERMINAL_PROMPT": "0",
            "GCM_INTERACTIVE": "never",
            "LC_ALL": "C",
            "LANG": "C",
        }
        if environment:
            git_environment.update(environment)
        completed = subprocess.run(
            [self.real_git, "-C", str(self.root), *arguments],
            env=git_environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="strict",
            timeout=30,
            check=False,
        )
        if completed.returncode != 0:
            raise AssertionError(f"neutral Git fixture failed: {completed.stderr}")
        return completed.stdout.strip()

    def seed_operational_history(self) -> tuple[str, str]:
        self.git("init", "-q", "-b", "config/alpha-store")
        self.git("config", "user.name", "Neutral Author")
        self.git("config", "user.email", "author@example.test")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        self.git("config", "core.hooksPath", "/dev/null")
        (self.root / ".gitignore").write_text("/.runtime/\n", encoding="utf-8")
        self.git("add", ".")
        self.git(
            "commit",
            "-qm",
            "synthetic base",
            environment={
                "GIT_AUTHOR_DATE": "2024-01-01T00:00:00Z",
                "GIT_COMMITTER_DATE": "2024-01-01T00:00:00Z",
            },
        )
        cursor = self.git("rev-parse", "HEAD")

        candidate = self.root / "templates" / "index.json"
        candidate.parent.mkdir(parents=True)
        candidate.write_bytes(b'{"remote":{"heading":"Candidate"}}\n')
        self.git("add", "templates/index.json")
        self.git(
            "-c",
            f"user.name={BOT_NAME}",
            "-c",
            f"user.email={BOT_EMAIL}",
            "commit",
            "-qm",
            "synthetic operational JSON",
            environment={
                "GIT_AUTHOR_DATE": "2024-01-02T00:00:00Z",
                "GIT_COMMITTER_DATE": "2024-01-02T00:00:00Z",
            },
        )
        deploy = self.git("rev-parse", "HEAD")
        return cursor, deploy

    def seed_locale_operational_history(self) -> tuple[str, str]:
        self.git("init", "-q", "-b", "config/alpha-store")
        self.git("config", "user.name", "Neutral Author")
        self.git("config", "user.email", "author@example.test")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        self.git("config", "core.hooksPath", "/dev/null")
        (self.root / ".gitignore").write_text("/.runtime/\n", encoding="utf-8")
        owner = self.root / "overlays" / "locales" / "en.default.json"
        owner.parent.mkdir(parents=True)
        owner.write_bytes(b'{"heading":"Current"}\n')
        self.git("add", ".")
        self.git(
            "commit",
            "-qm",
            "synthetic locale base",
            environment={
                "GIT_AUTHOR_DATE": "2024-01-01T00:00:00Z",
                "GIT_COMMITTER_DATE": "2024-01-01T00:00:00Z",
            },
        )
        cursor = self.git("rev-parse", "HEAD")

        candidate = self.root / "locales" / "en.default.json"
        candidate.parent.mkdir(parents=True)
        candidate.write_bytes(b'{"heading":"Candidate"}\n')
        self.git("add", "locales/en.default.json")
        self.git(
            "-c",
            f"user.name={BOT_NAME}",
            "-c",
            f"user.email={BOT_EMAIL}",
            "commit",
            "-qm",
            "synthetic operational locale",
            environment={
                "GIT_AUTHOR_DATE": "2024-01-02T00:00:00Z",
                "GIT_COMMITTER_DATE": "2024-01-02T00:00:00Z",
            },
        )
        deploy = self.git("rev-parse", "HEAD")
        return cursor, deploy

    def git_events(self) -> list[dict[str, Any]]:
        if not self.git_log.exists():
            return []
        return [
            json.loads(line)
            for line in self.git_log.read_text(encoding="utf-8").splitlines()
        ]
