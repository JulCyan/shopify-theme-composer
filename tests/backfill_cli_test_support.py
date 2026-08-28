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
CANDIDATE_BODY = b'{"remote":{"heading":"Candidate"}}\n'
NOOP_BODY = b'{"remote":{"heading":"Same"}}\n'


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

    def _initialize_repository(self) -> None:
        self.git("init", "-q", "-b", "config/alpha-store")
        self.git("config", "user.name", "Neutral Author")
        self.git("config", "user.email", "author@example.test")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "tag.gpgsign", "false")
        self.git("config", "core.hooksPath", "/dev/null")
        (self.root / ".gitignore").write_text("/.runtime/\n", encoding="utf-8")

    def _commit(self, message: str, date: str, *, bot: bool = False) -> None:
        identity = (
            ["-c", f"user.name={BOT_NAME}", "-c", f"user.email={BOT_EMAIL}"]
            if bot
            else []
        )
        self.git(
            *identity,
            "commit",
            "-qm",
            message,
            environment={"GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date},
        )

    def seed_operational_history(self) -> tuple[str, str]:
        self._initialize_repository()
        self.git("add", ".")
        self._commit("synthetic base", "2024-01-01T00:00:00Z")
        cursor = self.git("rev-parse", "HEAD")

        candidate = self.root / "templates" / "index.json"
        candidate.parent.mkdir(parents=True)
        candidate.write_bytes(CANDIDATE_BODY)
        self.git("add", "templates/index.json")
        self._commit(
            "synthetic operational JSON", "2024-01-02T00:00:00Z", bot=True
        )
        deploy = self.git("rev-parse", "HEAD")
        return cursor, deploy

    def seed_locale_operational_history(self) -> tuple[str, str]:
        self._initialize_repository()
        owner = self.root / "overlays" / "locales" / "en.default.json"
        owner.parent.mkdir(parents=True)
        owner.write_bytes(b'{"heading":"Current"}\n')
        self.git("add", ".")
        self._commit("synthetic locale base", "2024-01-01T00:00:00Z")
        cursor = self.git("rev-parse", "HEAD")

        candidate = self.root / "locales" / "en.default.json"
        candidate.parent.mkdir(parents=True)
        candidate.write_bytes(b'{"heading":"Candidate"}\n')
        self.git("add", "locales/en.default.json")
        self._commit(
            "synthetic operational locale", "2024-01-02T00:00:00Z", bot=True
        )
        deploy = self.git("rev-parse", "HEAD")
        return cursor, deploy

    def seed_multi_write_operational_history(self) -> tuple[str, str]:
        self._initialize_repository()
        self.git("add", ".")
        self._commit("synthetic multi base", "2024-01-01T00:00:00Z")
        cursor = self.git("rev-parse", "HEAD")

        template = self.root / "templates" / "index.json"
        section = self.root / "sections" / "header-group.json"
        template.parent.mkdir(parents=True)
        section.parent.mkdir(parents=True)
        template.write_bytes(CANDIDATE_BODY)
        section.write_bytes(b'{"type":"header","settings":{"enabled":true}}\n')
        section.chmod(0o755)
        self.git("add", "templates/index.json", "sections/header-group.json")
        self._commit(
            "synthetic multi operational JSON",
            "2024-01-02T00:00:00Z",
            bot=True,
        )
        return cursor, self.git("rev-parse", "HEAD")

    def seed_noop_operational_history(self) -> tuple[str, str]:
        self._initialize_repository()
        owner = self.root / "stores" / "alpha-store" / "templates" / "index.json"
        owner.parent.mkdir(parents=True, exist_ok=True)
        owner.write_bytes(NOOP_BODY)
        self.git("add", ".")
        self._commit("synthetic no-op base", "2024-01-01T00:00:00Z")
        cursor = self.git("rev-parse", "HEAD")

        candidate = self.root / "templates" / "index.json"
        candidate.parent.mkdir(parents=True)
        candidate.write_bytes(NOOP_BODY)
        self.git("add", "templates/index.json")
        self._commit("synthetic no-op candidate", "2024-01-02T00:00:00Z", bot=True)
        return cursor, self.git("rev-parse", "HEAD")

    def seed_mixed_unknown_history(self) -> tuple[str, str]:
        self._initialize_repository()
        self.git("add", ".")
        self._commit("synthetic blocker base", "2024-01-01T00:00:00Z")
        cursor = self.git("rev-parse", "HEAD")

        template = self.root / "templates" / "index.json"
        template.parent.mkdir(parents=True)
        template.write_bytes(CANDIDATE_BODY)
        self.git("add", "templates/index.json")
        self._commit("synthetic trusted JSON", "2024-01-02T00:00:00Z", bot=True)

        unknown = self.root / "config" / "settings_data.json"
        unknown.parent.mkdir(parents=True)
        unknown.write_bytes(b'{"current":{"color":"human"}}\n')
        self.git("add", "config/settings_data.json")
        self._commit("synthetic unknown JSON", "2024-01-03T00:00:00Z")
        return cursor, self.git("rev-parse", "HEAD")

    def seed_deferred_locale_history(self) -> tuple[str, str]:
        self._initialize_repository()
        self.git("add", ".")
        self._commit("synthetic deferred base", "2024-01-01T00:00:00Z")
        cursor = self.git("rev-parse", "HEAD")

        locale = self.root / "locales" / "en.default.json"
        locale.parent.mkdir(parents=True)
        locale.write_bytes(b'{"heading":"Human"}\n')
        self.git("add", "locales/en.default.json")
        self._commit("synthetic deferred locale", "2024-01-02T00:00:00Z")
        return cursor, self.git("rev-parse", "HEAD")

    def git_events(self) -> list[dict[str, Any]]:
        if not self.git_log.exists():
            return []
        return [
            json.loads(line)
            for line in self.git_log.read_text(encoding="utf-8").splitlines()
        ]
