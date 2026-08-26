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
        self.rust = LineageSandbox(
            composer_binary(),
            artifact_namespace="Shopify-Theme-Composer-Artifact-",
            deploy_namespace="Shopify-Theme-Composer-Deploy-Lineage-",
        )
        self.go = LineageSandbox(
            oracle.resolve(),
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
        self.assertEqual(rust.returncode, go.returncode, (rust.stderr, go.stderr))
        self.assertEqual(rust.returncode, 0, rust.stderr)
        rust_report = normalize_report(self.rust.report(), self.rust)
        go_report = normalize_report(self.go.report(), self.go)
        differing_keys = sorted(
            key
            for key in rust_report.keys() | go_report.keys()
            if rust_report.get(key) != go_report.get(key)
        )
        self.assertEqual(differing_keys, [], f"differing report keys: {differing_keys}")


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
