"""Standard-library support for process-facing composition contract tests."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
from typing import Any


REPOSITORY_ROOT = Path(__file__).resolve().parents[1]
FIXTURE_ROOT = REPOSITORY_ROOT / "tests" / "fixtures" / "minimal-project"
BINARY_NAME = "shopify-theme-composer"
_CACHED_BINARY: Path | None = None
FIXED_GIT_ENVIRONMENT = {
    "GIT_CONFIG_GLOBAL": "NUL" if os.name == "nt" else "/dev/null",
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_NO_LAZY_FETCH": "1",
    "GIT_NO_REPLACE_OBJECTS": "1",
    "GIT_TERMINAL_PROMPT": "0",
}


def composer_binary() -> Path:
    global _CACHED_BINARY
    if _CACHED_BINARY is not None:
        return _CACHED_BINARY
    override = os.environ.get("SHOPIFY_THEME_COMPOSER_TEST_BINARY")
    if override:
        candidate = Path(override)
    else:
        suffix = ".exe" if os.name == "nt" else ""
        candidate = REPOSITORY_ROOT / "target" / "debug" / f"{BINARY_NAME}{suffix}"
        subprocess.run(
            ["cargo", "build", "--bin", BINARY_NAME],
            cwd=REPOSITORY_ROOT,
            env=os.environ.copy(),
            check=True,
            timeout=180,
        )
    if not candidate.is_file():
        raise AssertionError(f"composition test binary is missing: {candidate}")
    _CACHED_BINARY = candidate.resolve()
    return _CACHED_BINARY


class CompositionSandbox:
    """A fresh neutral project plus observable fake external executables."""

    def __init__(self, *, with_git: bool = True) -> None:
        self._temporary = tempfile.TemporaryDirectory(prefix="composer-cli-")
        self.root = Path(self._temporary.name) / "project"
        shutil.copytree(FIXTURE_ROOT, self.root)
        self.bin = Path(self._temporary.name) / "bin"
        self.bin.mkdir()
        self.git_dir = Path(self._temporary.name) / "git-dir"
        self.common_dir = Path(self._temporary.name) / "git-common-dir"
        self.git_dir.mkdir()
        self.common_dir.mkdir()
        self.git_log = Path(self._temporary.name) / "git-calls.jsonl"
        self.shopify_log = Path(self._temporary.name) / "shopify-calls.jsonl"
        if with_git:
            self._write_fake_git()
        self._write_fake_shopify()

        self.environment = {
            "PATH": str(self.bin),
            "COMPOSER_FAKE_GIT_LOG": str(self.git_log),
            "COMPOSER_FAKE_GIT_ROOT": str(self.root.resolve()),
            "COMPOSER_FAKE_GIT_DIR": str(self.git_dir.resolve()),
            "COMPOSER_FAKE_GIT_COMMON_DIR": str(self.common_dir.resolve()),
            "COMPOSER_FAKE_SHOPIFY_LOG": str(self.shopify_log),
            "GIT_POISON": "must-be-removed",
            "gIt_MIXED": "must-also-be-removed",
        }

    def close(self) -> None:
        self._temporary.cleanup()

    def _write_executable(self, name: str, body: str) -> None:
        executable = self.bin / name
        executable.write_text(f"#!{sys.executable}\n{body}", encoding="utf-8")
        executable.chmod(0o755)

    def _write_fake_git(self) -> None:
        self._write_executable(
            "git",
            """import json
import os
from pathlib import Path
import sys

git_environment = {
    key: value
    for key, value in os.environ.items()
    if key.upper().startswith("GIT_")
}
with Path(os.environ["COMPOSER_FAKE_GIT_LOG"]).open("a", encoding="utf-8") as log:
    log.write(json.dumps({"argv": sys.argv[1:], "git_env": git_environment}, sort_keys=True) + "\\n")

arguments = sys.argv[1:]
if arguments[-1:] == ["--show-toplevel"]:
    value = os.environ["COMPOSER_FAKE_GIT_ROOT"]
elif arguments[-1:] == ["--absolute-git-dir"]:
    value = os.environ["COMPOSER_FAKE_GIT_DIR"]
elif arguments[-2:] == ["--path-format=absolute", "--git-common-dir"]:
    value = os.environ["COMPOSER_FAKE_GIT_COMMON_DIR"]
elif arguments[-1:] == ["--show-object-format=storage"]:
    value = "sha1"
else:
    print("unexpected fake Git argv", file=sys.stderr)
    raise SystemExit(91)
sys.stdout.write(value + "\\n")
""",
        )

    def _write_fake_shopify(self) -> None:
        self._write_executable(
            "shopify",
            """import json
import os
from pathlib import Path
import sys

with Path(os.environ["COMPOSER_FAKE_SHOPIFY_LOG"]).open("a", encoding="utf-8") as log:
    log.write(json.dumps({"argv": sys.argv[1:]}) + "\\n")
print("unexpected Shopify invocation", file=sys.stderr)
raise SystemExit(97)
""",
        )

    def run(
        self,
        *arguments: str,
        binary: Path | None = None,
        combined: bool = False,
        cwd: Path | None = None,
    ) -> subprocess.CompletedProcess[str]:
        stderr: int = subprocess.STDOUT if combined else subprocess.PIPE
        return subprocess.run(
            [str(binary or composer_binary()), *arguments],
            cwd=cwd or self.root,
            env=self.environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=stderr,
            text=True,
            encoding="utf-8",
            errors="strict",
            timeout=30,
            check=False,
        )

    def git_calls(self) -> list[dict[str, Any]]:
        return _json_lines(self.git_log)

    def shopify_calls(self) -> list[dict[str, Any]]:
        return _json_lines(self.shopify_log)

    def clear_calls(self) -> None:
        self.git_log.unlink(missing_ok=True)
        self.shopify_log.unlink(missing_ok=True)

    def expected_git_argv(self) -> list[list[str]]:
        canonical_root = str(self.root.resolve())
        canonical_common = str(self.common_dir.resolve())
        return [
            ["--no-replace-objects", "-C", canonical_root, "rev-parse", "--show-toplevel"],
            ["--no-replace-objects", "-C", canonical_root, "rev-parse", "--absolute-git-dir"],
            [
                "--no-replace-objects",
                "-C",
                canonical_root,
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
            ],
            [
                "--no-replace-objects",
                f"--git-dir={canonical_common}",
                "rev-parse",
                "--show-object-format=storage",
            ],
        ]


def _json_lines(path: Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def assert_exact_git_contract(test_case: Any, sandbox: CompositionSandbox) -> None:
    calls = sandbox.git_calls()
    test_case.assertEqual([call["argv"] for call in calls], sandbox.expected_git_argv())
    for call in calls:
        test_case.assertEqual(call["git_env"], FIXED_GIT_ENVIRONMENT)


def artifact_inventory(root: Path) -> list[dict[str, Any]]:
    inventory: list[dict[str, Any]] = []
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root).as_posix()
        metadata = path.lstat()
        if stat.S_ISLNK(metadata.st_mode):
            raise AssertionError(f"artifact contains symlink: {relative}")
        if path.is_dir():
            continue
        if not path.is_file():
            raise AssertionError(f"artifact contains non-regular entry: {relative}")
        mode = "0100755" if metadata.st_mode & 0o111 else "0100644"
        inventory.append({"path": relative, "bytes": path.read_bytes(), "mode": mode})
    return inventory


def artifact_root_sha256(inventory: list[dict[str, Any]]) -> str:
    stream = hashlib.sha256()
    stream.update(b"theme-tree-sha256-v2\n")
    for entry in sorted(inventory, key=lambda item: item["path"].encode("utf-8")):
        stream.update(entry["path"].encode("utf-8"))
        stream.update(b"\0")
        stream.update(entry["mode"].lstrip("0").encode("ascii"))
        stream.update(b"\0")
        stream.update(hashlib.sha256(entry["bytes"]).hexdigest().encode("ascii"))
        stream.update(b"\n")
    return stream.hexdigest()
