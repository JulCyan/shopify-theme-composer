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
from dataclasses import dataclass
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
SINGLE_PATCH_VENDOR_BYTES = b'{"layer":"neutral-vendor"}\n'
SINGLE_PATCH_REVIEWED_BYTES = b'{"layer":"reviewed-overlay"}\n'
SINGLE_PATCH_DRIFT_BYTES = b'{"layer":"current-local-review"}\n'


@dataclass(frozen=True)
class SinglePatchFixture:
    patch_id: str
    path: str
    revision: str
    vendor_blob_id: str
    payload_object_id: str
    vendor_bytes: bytes
    reviewed_payload_bytes: bytes
    current_overlay_bytes: bytes
    top_evidence_path: str
    nested_evidence_path: str

    def expected_object_git_argv(self, common_dir: Path) -> list[list[str]]:
        prefix = ["--no-replace-objects", f"--git-dir={common_dir}"]
        return [
            [*prefix, "cat-file", "-t", self.revision],
            [
                *prefix,
                "ls-tree",
                "-z",
                "--full-tree",
                self.revision,
                "--",
                f"src/{self.path}",
            ],
            [*prefix, "cat-file", "blob", self.vendor_blob_id],
            [*prefix, "cat-file", "-t", self.payload_object_id],
            [*prefix, "cat-file", "blob", self.payload_object_id],
        ]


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
        temporary_root = Path(self._temporary.name).resolve()
        self.root = temporary_root / "project"
        shutil.copytree(FIXTURE_ROOT, self.root)
        self.bin = temporary_root / "bin"
        self.bin.mkdir()
        self.git_dir = temporary_root / "git-dir"
        self.common_dir = temporary_root / "git-common-dir"
        self.git_dir.mkdir()
        self.common_dir.mkdir()
        self.git_log = temporary_root / "git-calls.jsonl"
        self.shopify_log = temporary_root / "shopify-calls.jsonl"
        if with_git:
            self._write_fake_git()
        self._write_fake_shopify()

        self.environment = {
            "PATH": str(self.bin),
            "COMPOSER_FAKE_GIT_LOG": str(self.git_log),
            "COMPOSER_FAKE_GIT_ROOT": str(self.root),
            "COMPOSER_FAKE_GIT_DIR": str(self.git_dir),
            "COMPOSER_FAKE_GIT_COMMON_DIR": str(self.common_dir),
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
    log.write(json.dumps({"argv": sys.argv[1:], "cwd": os.getcwd(), "git_env": git_environment}, sort_keys=True) + "\\n")

arguments = sys.argv[1:]
if arguments[-2:] == ["rev-parse", "HEAD"]:
    output = ("a" * 40 + "\\n").encode()
elif arguments[-2:] == ["status", "--porcelain"]:
    output = b""
elif arguments[-3:] == ["symbolic-ref", "--quiet", "HEAD"]:
    output = b"refs/heads/dev\\n"
elif arguments[-1:] == ["--show-toplevel"]:
    output = (os.environ["COMPOSER_FAKE_GIT_ROOT"] + "\\n").encode()
elif arguments[-1:] == ["--absolute-git-dir"]:
    output = (os.environ["COMPOSER_FAKE_GIT_DIR"] + "\\n").encode()
elif arguments[-2:] == ["--path-format=absolute", "--git-common-dir"]:
    output = (os.environ["COMPOSER_FAKE_GIT_COMMON_DIR"] + "\\n").encode()
elif arguments[-1:] == ["--show-object-format=storage"]:
    output = b"sha1\\n"
else:
    prefix = ["--no-replace-objects", "--git-dir=" + os.environ["COMPOSER_FAKE_GIT_COMMON_DIR"]]
    revision = os.environ.get("COMPOSER_FAKE_GIT_REVISION")
    vendor_blob = os.environ.get("COMPOSER_FAKE_GIT_VENDOR_BLOB")
    payload_blob = os.environ.get("COMPOSER_FAKE_GIT_PAYLOAD_BLOB")
    tree_path = os.environ.get("COMPOSER_FAKE_GIT_TREE_PATH")
    if revision and arguments == prefix + ["cat-file", "-t", revision]:
        output = b"commit\\n"
    elif revision and arguments == prefix + ["ls-tree", "-z", "--full-tree", revision, "--", tree_path]:
        output = ("100644 blob " + vendor_blob + "\\t" + tree_path).encode() + b"\\0"
    elif vendor_blob and arguments == prefix + ["cat-file", "blob", vendor_blob]:
        output = bytes.fromhex(os.environ["COMPOSER_FAKE_GIT_VENDOR_BYTES_HEX"])
    elif payload_blob and arguments == prefix + ["cat-file", "-t", payload_blob]:
        output = b"blob\\n"
    elif payload_blob and arguments == prefix + ["cat-file", "blob", payload_blob]:
        output = bytes.fromhex(os.environ["COMPOSER_FAKE_GIT_PAYLOAD_BYTES_HEX"])
    else:
        print("unexpected fake Git argv", file=sys.stderr)
        raise SystemExit(91)
sys.stdout.buffer.write(output)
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
    log.write(json.dumps({
        "argv": sys.argv[1:],
        "cwd": os.getcwd(),
        "agent_info": os.environ.get("SHOPIFY_CLI_AGENT_INFO"),
        "agent_ids": os.environ.get("SHOPIFY_CLI_AGENT_IDS"),
    }, sort_keys=True) + "\\n")

scenario = os.environ.get("COMPOSER_FAKE_SHOPIFY_SCENARIO")
arguments = sys.argv[1:]
family = arguments[1] if len(arguments) > 1 else ""
if not scenario:
    print("unexpected Shopify invocation", file=sys.stderr)
    raise SystemExit(97)

if family == "pull":
    runtime = Path(arguments[arguments.index("--path") + 1])
    (runtime / "assets").mkdir(parents=True, exist_ok=True)
    (runtime / "assets" / "pulled.txt").write_text("pulled-partial\\n", encoding="utf-8")
    print("fake-pull-stdout")
    print("fake-pull-stderr", file=sys.stderr)
    raise SystemExit(17 if scenario == "pull-fail-17" else 0)
if family == "list":
    print("fake-list-stderr", file=sys.stderr)
    if scenario == "list-fail-18":
        print("list-captured-hidden", end="")
        raise SystemExit(18)
    if scenario == "unique-absent":
        sys.stdout.write("[]")
    else:
        sys.stdout.write(json.dumps([{
            "id": "004242",
            "name": "Development (012345-alpha-host)",
            "role": "development",
            "captured_marker": "list-captured-hidden",
        }], separators=(",", ":")))
    raise SystemExit(0)
if family == "push":
    print("fake-push-stderr", file=sys.stderr)
    sys.stdout.write(json.dumps({
        "theme": {
            "id": 424242,
            "role": "development",
            "captured_marker": "push-captured-hidden",
        }
    }, separators=(",", ":")))
    raise SystemExit(19 if scenario == "unique-absent" else 0)
if family == "dev":
    print("fake-dev-stdout")
    print("fake-dev-stderr", file=sys.stderr)
    raise SystemExit(23 if scenario == "dev-exit-23" else 0)
if family == "delete":
    print("automatic delete is forbidden", file=sys.stderr)
    raise SystemExit(91)
raise SystemExit(92)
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

    def install_unique_dev_contract_inputs(self) -> None:
        registry = (self.root / "stores-config.yaml").read_text(encoding="utf-8")
        (self.root / "stores-config.yaml").write_text(
            registry.replace("runtimePath: .runtime/theme", "runtimePath: .runtime/shopify"),
            encoding="utf-8",
        )
        (self.root / "src" / "config" / "settings_schema.json").write_bytes(
            b'[{"name":"theme_info","theme_name":"Synthetic Theme",'
            b'"theme_author":"Synthetic Author","theme_version":"1.0.0"}]'
        )
        (self.root / "src" / "layout" / "theme.liquid").write_bytes(
            b"managed-theme\n"
        )
        (
            self.root / "stores" / "alpha-store" / "templates" / "product.json"
        ).write_bytes(b'{"store":"alpha"}')
        (self.root / "overlays" / "manifest.json").write_bytes(
            b'{"version":2,"id":"synthetic-runtime","includeMode":"all",'
            b'"includes":[],"excludes":[],"stores":[],"allStores":true}'
        )
        (self.root / "overlays" / "snippets" / "fixture.liquid").unlink()

    def seed_v2_worktree_state(self) -> Path:
        state_path = self.root / ".runtime" / "shopify" / "worktree-dev.json"
        state_path.parent.mkdir(parents=True, exist_ok=True)
        state_path.write_bytes(
            b'{\n'
            b'  "version": 2,\n'
            b'  "id": "0123456789abcdef0123456789abcdef",\n'
            b'  "development_context": "Development (012345-alpha-host)"\n'
            b'}\n'
        )
        return state_path

    def install_single_patch(
        self,
        *,
        current_overlay_bytes: bytes | None = None,
    ) -> SinglePatchFixture:
        patch_id = "neutral-layout-review"
        path = "templates/neutral-review.json"
        revision = "1" * 40
        vendor_blob_id = "2" * 40
        payload_object_id = "3" * 40
        source_path = self.root / "src" / path
        source_path.parent.mkdir(parents=True, exist_ok=True)
        source_path.write_bytes(SINGLE_PATCH_VENDOR_BYTES)
        source_path.chmod(0o644)
        vendor_bytes = source_path.read_bytes()
        reviewed_payload_bytes = SINGLE_PATCH_REVIEWED_BYTES
        current_overlay_bytes = (
            reviewed_payload_bytes
            if current_overlay_bytes is None
            else current_overlay_bytes
        )
        overlay_path = self.root / "overlays" / path
        overlay_path.parent.mkdir(parents=True, exist_ok=True)
        overlay_path.write_bytes(current_overlay_bytes)
        overlay_path.chmod(0o755)

        nested_evidence_path = "specs/theme-composition/neutral-validation.txt"
        nested_bytes = b"synthetic validation passed\n"
        nested_path = self.root / nested_evidence_path
        nested_path.parent.mkdir(parents=True, exist_ok=True)
        nested_path.write_bytes(nested_bytes)
        nested_sha256 = hashlib.sha256(nested_bytes).hexdigest()

        vendor_sha256 = hashlib.sha256(vendor_bytes).hexdigest()
        payload_sha256 = hashlib.sha256(reviewed_payload_bytes).hexdigest()
        review_artifact = {
            "schemaVersion": 2,
            "patchId": patch_id,
            "result": "approved",
            "reviewedVendorHashes": {path: vendor_sha256},
            "reviewedPayloadLocators": {
                path: {"kind": "git-blob", "objectId": payload_object_id}
            },
            "reviewedPayloadHashes": {path: payload_sha256},
            "validations": [
                {
                    "kind": "test",
                    "evidence": {
                        "path": nested_evidence_path,
                        "sha256": nested_sha256,
                    },
                    "result": "pass",
                }
            ],
            "reviewer": "Neutral Reviewer",
            "reviewedAt": "2024-02-29T12:34:56Z",
        }
        review_bytes = (
            json.dumps(review_artifact, separators=(",", ":"), sort_keys=True) + "\n"
        ).encode("utf-8")
        top_evidence_path = "ops/theme-composition/neutral-review.json"
        top_path = self.root / top_evidence_path
        top_path.parent.mkdir(parents=True, exist_ok=True)
        top_path.write_bytes(review_bytes)

        registry = {
            "version": 2,
            "patches": [
                {
                    "id": patch_id,
                    "declaredState": "active",
                    "placement": "overlay-replacement",
                    "scope": {"stores": [], "allStores": True},
                    "reason": "Preserve a neutral reviewed local adjustment",
                    "risk": "low",
                    "changes": [
                        {
                            "path": path,
                            "oldVendor": {
                                "locator": {
                                    "kind": "git-object",
                                    "revision": revision,
                                    "treePath": f"src/{path}",
                                },
                                "sha256": vendor_sha256,
                            },
                            "currentPatched": {
                                "locator": {
                                    "kind": "git-blob",
                                    "objectId": payload_object_id,
                                },
                                "sha256": payload_sha256,
                            },
                        }
                    ],
                    "validationEvidence": [
                        {
                            "path": top_evidence_path,
                            "sha256": hashlib.sha256(review_bytes).hexdigest(),
                        }
                    ],
                    "exitCondition": "Remove after the neutral adjustment is upstream",
                }
            ],
        }
        (self.root / "overlays" / "patches.json").write_text(
            json.dumps(registry, separators=(",", ":"), sort_keys=True) + "\n",
            encoding="utf-8",
        )
        self.environment.update(
            {
                "COMPOSER_FAKE_GIT_REVISION": revision,
                "COMPOSER_FAKE_GIT_VENDOR_BLOB": vendor_blob_id,
                "COMPOSER_FAKE_GIT_PAYLOAD_BLOB": payload_object_id,
                "COMPOSER_FAKE_GIT_TREE_PATH": f"src/{path}",
                "COMPOSER_FAKE_GIT_VENDOR_BYTES_HEX": vendor_bytes.hex(),
                "COMPOSER_FAKE_GIT_PAYLOAD_BYTES_HEX": reviewed_payload_bytes.hex(),
            }
        )

        return SinglePatchFixture(
            patch_id=patch_id,
            path=path,
            revision=revision,
            vendor_blob_id=vendor_blob_id,
            payload_object_id=payload_object_id,
            vendor_bytes=vendor_bytes,
            reviewed_payload_bytes=reviewed_payload_bytes,
            current_overlay_bytes=current_overlay_bytes,
            top_evidence_path=top_evidence_path,
            nested_evidence_path=nested_evidence_path,
        )

    def expected_git_argv(self) -> list[list[str]]:
        canonical_root = str(self.root)
        canonical_common = str(self.common_dir)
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


def assert_exact_git_contract(
    test_case: Any,
    sandbox: CompositionSandbox,
    fixture: SinglePatchFixture | None = None,
) -> None:
    calls = sandbox.git_calls()
    expected = sandbox.expected_git_argv()
    if fixture is not None:
        expected.extend(fixture.expected_object_git_argv(sandbox.common_dir))
    test_case.assertEqual([call["argv"] for call in calls], expected)
    for call in calls:
        test_case.assertEqual(call["cwd"], str(sandbox.root))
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
