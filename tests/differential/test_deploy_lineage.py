from __future__ import annotations

import copy
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import (
    FIXTURE_ROOT,
    artifact_inventory,
    artifact_root_sha256,
    composer_binary,
)


AUDIT_BASELINE = "6fae358a6dcecb51dbc77ae775e2bf3fa665b850"
AUDITED_ORACLE_SHA256 = (
    "6e0536a8a4f4d3d3b2baf0ab1dd94ee25b09dc33e1e34d5a19888458d5a4770b"
)
STORE = "alpha-store"
RUN_ID = "lineage-differential"
BRANCH = "deploy/dev/alpha-store"
FIXED_EPOCH = "1700000000"
TAINTED_IDENTITY = "synthetic-tainted-identity"
REMOTE_STATE_LIMITATION = "Shopify remote state was not read back by this local run"
RUNTIME_PATH_LIMITATION = (
    "runtime path preflight does not bind subsequent directory creation or mutation "
    "to the validated root"
)
LINEAGE_TEMP_CLEANUP_LIMITATION = (
    "lineage temporary-index cleanup outcome is not observable"
)
LINEAGE_ROLLBACK_LIMITATION = (
    "lineage failure does not prove local Git state was rolled back"
)


class LineageSandbox:
    def __init__(
        self,
        binary: Path,
        *,
        artifact_namespace: str,
        deploy_namespace: str,
    ) -> None:
        self.temporary = tempfile.TemporaryDirectory(prefix="composer-lineage-diff-")
        self.base = Path(self.temporary.name).resolve()
        self.root = self.base / "project"
        shutil.copytree(FIXTURE_ROOT, self.root)
        (self.root / ".gitignore").write_text(".runtime/\ndist/\n", encoding="utf-8")
        self.binary = binary
        self.environment = os.environ.copy()
        self.environment.update(
            {
                "GIT_AUTHOR_DATE": f"@{FIXED_EPOCH} +0000",
                "GIT_COMMITTER_DATE": f"@{FIXED_EPOCH} +0000",
            }
        )
        self.git_event_log: Path | None = None
        self._git(self.root, "init", "-b", "dev")
        self._configure(self.root, "Neutral Source", "source@example.invalid")
        self._git(self.root, "add", ".")
        self._git_input(
            self.root,
            b"chore: synthetic source\n",
            "commit",
            "--no-gpg-sign",
            "-F",
            "-",
        )
        self.source_commit = self._git(self.root, "rev-parse", "HEAD")
        producer = self._run(
            "deploy-plan",
            "--root",
            str(self.root),
            "--store",
            STORE,
            "--out",
            "dist/alpha-store",
            "--run-id",
            RUN_ID,
            "--json",
        )
        if producer.returncode != 0:
            raise AssertionError(f"deploy-plan producer failed: {producer.stderr}")
        self.dist = self.root / "dist" / STORE
        self.connected = self.base / "connected"
        shutil.copytree(self.dist, self.connected)
        (self.connected / "layout" / "theme.liquid").write_bytes(
            b"synthetic older connected theme\n"
        )
        old_hash = artifact_root_sha256(artifact_inventory(self.connected))
        self._git(self.connected, "init", "-b", BRANCH)
        self._configure(
            self.connected,
            "Neutral Integrator",
            "integrator@example.invalid",
        )
        self._git(self.connected, "add", ".")
        self._git_input(
            self.connected,
            b"chore: synthetic connected base\n",
            "commit",
            "--no-gpg-sign",
            "-F",
            "-",
        )
        base = self._git(self.connected, "rev-parse", "HEAD")
        tree = self._git(self.connected, "rev-parse", "HEAD^{tree}")
        artifact = self._git_input(
            self.connected,
            artifact_message(
                STORE,
                self.source_commit,
                old_hash,
                artifact_namespace,
            ).encode(),
            "commit-tree",
            tree,
        )
        self.parent = self._git_input(
            self.connected,
            deploy_message(
                STORE,
                BRANCH,
                artifact,
                old_hash,
                self.source_commit,
                deploy_namespace,
            ).encode(),
            "commit-tree",
            tree,
            "-p",
            base,
            "-p",
            artifact,
        )
        self._git(
            self.connected,
            "update-ref",
            f"refs/heads/{BRANCH}",
            self.parent,
        )
        if self._git(self.connected, "status", "--porcelain"):
            raise AssertionError("synthetic connected worktree is dirty")

    def close(self) -> None:
        self.temporary.cleanup()

    def run_lineage(self) -> subprocess.CompletedProcess[str]:
        return self._run(
            "deploy-lineage-merge",
            "--root",
            str(self.root),
            "--store",
            STORE,
            "--dist",
            str(self.dist),
            "--connected-root",
            str(self.connected),
            "--expected-branch",
            BRANCH,
            "--artifact-evidence",
            f".runtime/deploy-plan/{STORE}/{RUN_ID}/reports/deploy-plan.json",
            "--expected-parent",
            self.parent,
            "--run-id",
            RUN_ID,
            "--json",
        )

    def install_tainted_git(self, stage: str) -> None:
        allowed = {
            "rev-list",
            "ls-tree",
            "hash-object",
            "artifact-write-tree",
            "native-candidate",
            "native-merge",
        }
        if stage not in allowed:
            raise AssertionError("unsupported tainted Git stage")
        real_git = shutil.which("git", path=self.environment.get("PATH"))
        if real_git is None:
            raise AssertionError("Git is unavailable for tainted differential")
        binary_root = self.base / "tainted-bin"
        binary_root.mkdir(exist_ok=True)
        wrapper = binary_root / "git"
        self.git_event_log = self.base / "tainted-git-events.jsonl"
        counter = self.base / "tainted-git-counter.json"
        wrapper.write_text(
            r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

TAINT = os.environ["COMPOSER_TAINT_VALUE"]

arguments = sys.argv[1:]
if arguments[:2] == ["--no-replace-objects", "-C"]:
    command = arguments[3:]
elif len(arguments) > 1 and arguments[0] == "--no-replace-objects" and arguments[1].startswith("--git-dir="):
    command = arguments[2:]
elif arguments and arguments[0] == "-C":
    command = arguments[2:]
else:
    command = arguments

counter_path = Path(os.environ["COMPOSER_TAINT_COUNTER"])
if counter_path.exists():
    counters = json.loads(counter_path.read_text(encoding="ascii"))
else:
    counters = {"sequence": 0, "matches": 0}
counters["sequence"] += 1

stage = os.environ["COMPOSER_TAINT_STAGE"]
match = False
target_occurrence = 1
if stage == "rev-list":
    match = command[:2] == ["rev-list", "--first-parent"]
elif stage == "ls-tree":
    match = command[:4] == ["ls-tree", "-r", "-z", "--full-tree"]
elif stage == "hash-object":
    match = command[:3] == ["hash-object", "-w", "--stdin"]
elif stage == "artifact-write-tree":
    match = command == ["write-tree"]
elif stage == "native-candidate":
    match = command == ["write-tree"]
    target_occurrence = 2
elif stage == "native-merge":
    match = command == ["rev-parse", "HEAD"]
    target_occurrence = 4
if match:
    counters["matches"] += 1
inject = match and counters["matches"] == target_occurrence
counter_path.write_text(json.dumps(counters, sort_keys=True), encoding="ascii")

event = {
    "command": command[0] if command else "<empty>",
    "injected": inject,
    "sequence": counters["sequence"],
    "tainted_argv": any(TAINT in value for value in command),
}
with Path(os.environ["COMPOSER_TAINT_EVENT_LOG"]).open("a", encoding="utf-8") as log:
    log.write(json.dumps(event, sort_keys=True, separators=(",", ":")) + "\n")

if inject:
    if stage == "ls-tree":
        os.write(1, ("100644 blob " + TAINT + "\tlayout/theme.liquid\0").encode())
    else:
        os.write(1, (TAINT + "\n").encode())
    raise SystemExit(0)
os.execv(os.environ["COMPOSER_REAL_GIT"], [os.environ["COMPOSER_REAL_GIT"], *arguments])
''',
            encoding="utf-8",
        )
        wrapper.chmod(0o700)
        self.environment.update(
            {
                "PATH": str(binary_root) + os.pathsep + self.environment["PATH"],
                "COMPOSER_REAL_GIT": real_git,
                "COMPOSER_TAINT_STAGE": stage,
                "COMPOSER_TAINT_COUNTER": str(counter),
                "COMPOSER_TAINT_EVENT_LOG": str(self.git_event_log),
                "COMPOSER_TAINT_VALUE": TAINTED_IDENTITY,
            }
        )

    def tainted_git_events(self) -> list[dict[str, object]]:
        if self.git_event_log is None or not self.git_event_log.exists():
            return []
        return [
            json.loads(line)
            for line in self.git_event_log.read_text(encoding="utf-8").splitlines()
            if line
        ]

    def report(self) -> dict[str, object]:
        path = (
            self.root
            / ".runtime"
            / "deploy-lineage"
            / STORE
            / RUN_ID
            / "reports"
            / "deploy-lineage.json"
        )
        return json.loads(path.read_text(encoding="utf-8"))

    def runtime_manifest(self) -> dict[str, object]:
        path = (
            self.root
            / ".runtime"
            / "deploy-lineage"
            / STORE
            / RUN_ID
            / "run-manifest.json"
        )
        return json.loads(path.read_text(encoding="utf-8"))

    def _configure(self, root: Path, name: str, email: str) -> None:
        self._git(root, "config", "user.name", name)
        self._git(root, "config", "user.email", email)

    def _run(self, *arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [str(self.binary), *arguments],
            cwd=self.root,
            env=self.environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="strict",
            timeout=60,
            check=False,
        )

    def _git(self, root: Path, *arguments: str) -> str:
        completed = subprocess.run(
            ["git", "-C", str(root), *arguments],
            env=self.environment,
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
            raise AssertionError(f"fixture Git failed: {arguments!r}")
        return completed.stdout.strip()

    def _git_input(self, root: Path, body: bytes, *arguments: str) -> str:
        completed = subprocess.run(
            ["git", "-C", str(root), *arguments],
            env=self.environment,
            input=body,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=30,
            check=False,
        )
        if completed.returncode != 0:
            raise AssertionError(f"fixture Git failed: {arguments!r}")
        return completed.stdout.decode("utf-8", errors="strict").strip()


class DeployLineageDifferentialTests(unittest.TestCase):
    def setUp(self) -> None:
        oracle_value = os.environ.get("SHOPIFY_THEME_COMPOSER_GO_ORACLE")
        if oracle_value is None:
            self.skipTest(
                "SHOPIFY_THEME_COMPOSER_GO_ORACLE is unset; optional exact-baseline "
                f"{AUDIT_BASELINE} lineage differential is skipped"
            )
        oracle = Path(oracle_value)
        mode = oracle.lstat().st_mode if oracle.exists() else 0
        if not stat.S_ISREG(mode) or not os.access(oracle, os.X_OK):
            self.fail("SHOPIFY_THEME_COMPOSER_GO_ORACLE must be an executable regular file")
        actual = hashlib.sha256(oracle.read_bytes()).hexdigest()
        if actual != AUDITED_ORACLE_SHA256:
            self.fail("SHOPIFY_THEME_COMPOSER_GO_ORACLE SHA-256 drifted")
        go_artifact_namespace = os.environ.get(
            "SHOPIFY_THEME_COMPOSER_GO_ARTIFACT_NAMESPACE"
        )
        go_deploy_namespace = os.environ.get(
            "SHOPIFY_THEME_COMPOSER_GO_DEPLOY_NAMESPACE"
        )
        if not go_artifact_namespace or not go_deploy_namespace:
            self.skipTest(
                "source lineage namespaces were not supplied through the isolated audit "
                "environment"
            )
        self.oracle = oracle.resolve()
        self.go_artifact_namespace = go_artifact_namespace
        self.go_deploy_namespace = go_deploy_namespace
        self.rust = LineageSandbox(
            composer_binary(),
            artifact_namespace="Shopify-Theme-Composer-Artifact-",
            deploy_namespace="Shopify-Theme-Composer-Deploy-Lineage-",
        )
        self.go = LineageSandbox(
            self.oracle,
            artifact_namespace=go_artifact_namespace,
            deploy_namespace=go_deploy_namespace,
        )

    def tearDown(self) -> None:
        if hasattr(self, "rust"):
            self.rust.close()
        if hasattr(self, "go"):
            self.go.close()

    def test_governed_lineage_report_and_commit_identities_match(self) -> None:
        rust = self.rust.run_lineage()
        go = self.go.run_lineage()
        if rust.returncode != go.returncode or rust.returncode != 0:
            self.fail("governed lineage differential did not complete successfully")
        rust_report = normalize_report(self.rust.report(), self.rust)
        go_report = normalize_report(self.go.report(), self.go)
        differing_keys = sorted(
            key
            for key in rust_report.keys() | go_report.keys()
            if rust_report.get(key) != go_report.get(key)
        )
        self.assertEqual(differing_keys, [], f"differing report keys: {differing_keys}")

    def test_tainted_identity_stops_before_cross_child_argv(self) -> None:
        cases = {
            "rev-list": (16, 17, 128, 16, "show", []),
            "ls-tree": (9, 10, 128, 9, "cat-file", []),
            "hash-object": (
                36,
                37,
                129,
                36,
                "update-index",
                [LINEAGE_TEMP_CLEANUP_LIMITATION, LINEAGE_ROLLBACK_LIMITATION],
            ),
            "artifact-write-tree": (
                45,
                46,
                128,
                44,
                "commit-tree",
                [LINEAGE_TEMP_CLEANUP_LIMITATION, LINEAGE_ROLLBACK_LIMITATION],
            ),
            "native-candidate": (
                77,
                78,
                128,
                77,
                "ls-tree",
                [LINEAGE_TEMP_CLEANUP_LIMITATION, LINEAGE_ROLLBACK_LIMITATION],
            ),
            "native-merge": (
                85,
                86,
                128,
                85,
                "show",
                [LINEAGE_TEMP_CLEANUP_LIMITATION, LINEAGE_ROLLBACK_LIMITATION],
            ),
        }
        for stage, (
            rust_count,
            go_count,
            go_exit,
            injection_call,
            consumer_command,
            expected_runtime_tail,
        ) in cases.items():
            with self.subTest(stage=stage):
                rust_sandbox = LineageSandbox(
                    composer_binary(),
                    artifact_namespace="Shopify-Theme-Composer-Artifact-",
                    deploy_namespace="Shopify-Theme-Composer-Deploy-Lineage-",
                )
                go_sandbox = LineageSandbox(
                    self.oracle,
                    artifact_namespace=self.go_artifact_namespace,
                    deploy_namespace=self.go_deploy_namespace,
                )
                try:
                    rust_sandbox.install_tainted_git(stage)
                    go_sandbox.install_tainted_git(stage)
                    rust = rust_sandbox.run_lineage()
                    go = go_sandbox.run_lineage()
                    self.assertEqual(rust.returncode, 1)
                    self.assertEqual(go.returncode, go_exit)

                    rust_events = rust_sandbox.tainted_git_events()
                    go_events = go_sandbox.tainted_git_events()
                    self.assertEqual(len(rust_events), rust_count)
                    self.assertEqual(len(go_events), go_count)
                    self.assertEqual(
                        [event["sequence"] for event in rust_events],
                        list(range(1, rust_count + 1)),
                    )
                    self.assertEqual(
                        [event["sequence"] for event in go_events],
                        list(range(1, go_count + 1)),
                    )
                    self.assertEqual(rust_events, go_events[:rust_count])
                    self.assertEqual(
                        sum(bool(event["injected"]) for event in rust_events),
                        1,
                    )
                    self.assertTrue(rust_events[injection_call - 1]["injected"])
                    self.assertFalse(
                        any(bool(event["tainted_argv"]) for event in rust_events)
                    )
                    self.assertEqual(
                        sum(bool(event["tainted_argv"]) for event in go_events),
                        1,
                    )
                    self.assertTrue(go_events[-1]["tainted_argv"])
                    self.assertEqual(go_events[-1]["command"], consumer_command)
                    assert_tainted_identity_absent_from_rust_outputs(
                        rust,
                        rust_sandbox.root / ".runtime",
                    )
                    rust_manifest = rust_sandbox.runtime_manifest()
                    self.assertEqual(rust_manifest.get("status"), "failed")
                    self.assertEqual(
                        rust_manifest.get("cannot_claim"),
                        [
                            REMOTE_STATE_LIMITATION,
                            RUNTIME_PATH_LIMITATION,
                            *expected_runtime_tail,
                        ],
                    )
                finally:
                    rust_sandbox.close()
                    go_sandbox.close()


def assert_tainted_identity_absent_from_rust_outputs(
    completed: subprocess.CompletedProcess[str],
    runtime_root: Path,
) -> None:
    if TAINTED_IDENTITY in completed.stdout or TAINTED_IDENTITY in completed.stderr:
        raise AssertionError("Rust tainted identity reached a user-visible process stream")
    if not runtime_root.exists():
        return
    tainted = TAINTED_IDENTITY.encode("utf-8")
    for path in runtime_root.rglob("*"):
        if path.is_symlink() or not path.is_file():
            continue
        if tainted in path.read_bytes():
            raise AssertionError("Rust tainted identity reached runtime evidence")


def normalize_report(
    report: dict[str, object], sandbox: LineageSandbox
) -> dict[str, object]:
    normalized = copy.deepcopy(report)
    normalized["stage"] = "<product-stage>"
    normalized["dist_root"] = "<dist-root>"
    normalized["connected_root"] = "<connected-root>"
    artifact_commit = normalized.get("artifact_commit")
    deploy_commit = normalized.get("deploy_commit")
    for field in ("parent_commit", "readback_base"):
        normalized[field] = "<initial-deploy>"
    for field in ("lineage_commit", "deploy_commit"):
        normalized[field] = "<deploy-commit>"
    normalized["artifact_commit"] = "<artifact-commit>"
    claims = normalized.get("cannot_claim")
    if isinstance(claims, list):
        normalized["cannot_claim"] = [
            f"<cannot-claim-{index}>" for index, _claim in enumerate(claims)
        ]
    command = normalized.get("merge_command")
    if isinstance(command, list) and len(command) >= 3:
        command[2] = "<connected-root>"
        command[:] = [
            "<artifact-commit>"
            if value == artifact_commit
            else "<product-merge-message>"
            if isinstance(value, str) and "\n" in value
            else value
            for value in command
        ]
    if deploy_commit is None:
        raise AssertionError("lineage report omitted deploy commit")
    return normalized


def artifact_message(
    store: str,
    source: str,
    root_hash: str,
    namespace: str,
) -> str:
    return (
        f"build(artifact): materialize {store} theme\n\n"
        f"{namespace}Lineage-Version: 1\n"
        f"{namespace}Store: {store}\n"
        f"{namespace}Source: {source}\n"
        f"{namespace}Root-SHA256: {root_hash}\n"
    )


def deploy_message(
    store: str,
    branch: str,
    artifact: str,
    root_hash: str,
    source: str,
    namespace: str,
) -> str:
    return (
        f"chore(deploy): merge {store} artifact lineage\n\n"
        f"{namespace}Version: 1\n"
        f"{namespace}Store: {store}\n"
        f"{namespace}Branch: {branch}\n"
        f"{namespace}Artifact: {artifact}\n"
        f"{namespace}Artifact-Root-SHA256: {root_hash}\n"
        f"{namespace}Source: {source}\n"
        f"{namespace}Bootstrap: false\n"
    )


if __name__ == "__main__":
    unittest.main()
