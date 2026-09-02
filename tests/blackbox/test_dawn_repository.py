from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import (
    FIXED_GIT_ENVIRONMENT,
    REPOSITORY_ROOT,
    artifact_inventory,
    artifact_root_sha256,
    composer_binary,
)


DAWN_RUNTIME_ROOTS = (
    "assets",
    "config",
    "layout",
    "locales",
    "sections",
    "snippets",
    "templates",
)
DAWN_SETTINGS_SCHEMA_SHA256 = (
    "8baed77417df669cf6c75eb73db53d1a8fc8bd551f7a2653e2cbb9cba4b01387"
)
ALPHA_ARTIFACT_ROOT_SHA256 = (
    "9b46124b9c7c762980585990efeaf6944ddac1a02e65c7c8dc39f546d8db214b"
)
BETA_ARTIFACT_ROOT_SHA256 = (
    "95eac891a1b2c0fe300e736ca42a69369fd07106f2c274cfa2caf0c22fa0f75f"
)
OVERLAY_BYTES = b"/* Neutral additive overlay for repository validation. */\n"
ALPHA_STORE_SHA256 = (
    "436c27c492d85a752273458f19561b389901144d5a89feac2f0edaa674cf00e9"
)


class DawnRepositoryBlackBoxTests(unittest.TestCase):
    def test_repository_dawn_check_build_and_rebuild_are_deterministic(self) -> None:
        identity_path = REPOSITORY_ROOT / "src" / "config" / "settings_schema.json"
        self.assertTrue(identity_path.is_file(), "repository Dawn source is missing")

        with tempfile.TemporaryDirectory(prefix="composer-dawn-repository-") as raw_root:
            project = Path(raw_root).resolve() / "project"
            project.mkdir()
            self._install_repository_fixture(project)

            checked = self._run_composer(
                project,
                "check",
                "--root",
                str(project),
                "--store",
                "alpha-store",
                "--json",
            )
            self.assertEqual(checked.returncode, 0, checked.stderr)
            self.assertEqual(checked.stderr, "")
            evidence = json.loads(checked.stdout)
            self.assertEqual(
                evidence["theme_identity"],
                {
                    "name": "Dawn",
                    "author": "Shopify",
                    "version": "16.0.0",
                    "sourcePath": "src/config/settings_schema.json",
                    "sourceSha256": DAWN_SETTINGS_SCHEMA_SHA256,
                },
            )
            self.assertEqual(evidence["store_status"], "baseline-imported")
            self.assertEqual(evidence["overlay_governance"]["status"], "ready")
            self.assertTrue(
                evidence["overlay_governance"]["materialization_allowed"]
            )
            evaluation = evidence["overlay_governance"]["evaluation"]
            self.assertEqual(evaluation["manifestId"], "dawn-reference-overlay")
            self.assertEqual(
                evaluation["selectedFiles"], ["assets/composer-reference.css"]
            )
            self.assertEqual(evaluation["findings"], [])

            output = project / "dist" / "alpha-store"
            first = self._build(project, output)
            first_inventory = artifact_inventory(output)
            self.assertEqual(len(first_inventory), 347)
            by_path = {entry["path"]: entry for entry in first_inventory}
            self.assertEqual(
                by_path["assets/composer-reference.css"]["bytes"], OVERLAY_BYTES
            )
            self.assertEqual(
                self._sha256(by_path["templates/page.alpha-store.json"]["bytes"]),
                ALPHA_STORE_SHA256,
            )
            self.assertIn("layout/theme.liquid", by_path)
            self.assertIn("templates/index.json", by_path)
            self.assertEqual(
                artifact_root_sha256(first_inventory), ALPHA_ARTIFACT_ROOT_SHA256
            )
            self.assertEqual(self._reported_hash(first.stdout), ALPHA_ARTIFACT_ROOT_SHA256)

            stale = output / "assets" / "stale-validation.txt"
            stale.write_text("must be deleted\n", encoding="utf-8")
            second = self._build(project, output)
            second_inventory = artifact_inventory(output)
            self.assertFalse(stale.exists())
            self.assertEqual(second_inventory, first_inventory)
            self.assertEqual(
                self._reported_hash(second.stdout), ALPHA_ARTIFACT_ROOT_SHA256
            )

            beta_output = project / "dist" / "beta-store"
            beta = self._build(project, beta_output, store="beta-store")
            beta_inventory = artifact_inventory(beta_output)
            beta_by_path = {entry["path"]: entry for entry in beta_inventory}
            self.assertEqual(len(beta_inventory), 347)
            self.assertNotIn("templates/page.alpha-store.json", beta_by_path)
            self.assertEqual(
                self._sha256(beta_by_path["templates/page.beta-store.json"]["bytes"]),
                ALPHA_STORE_SHA256,
            )
            self.assertEqual(
                artifact_root_sha256(beta_inventory), BETA_ARTIFACT_ROOT_SHA256
            )
            self.assertEqual(
                self._reported_hash(beta.stdout, store="beta-store"),
                BETA_ARTIFACT_ROOT_SHA256,
            )

    def test_repository_dawn_dev_dry_run_plans_both_stores_without_shopify_process(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory(prefix="composer-dawn-dev-plan-") as raw_root:
            temporary = Path(raw_root).resolve()
            project = temporary / "project"
            project.mkdir()
            self._install_repository_fixture(project)

            fake_bin = temporary / "bin"
            fake_bin.mkdir()
            shopify_sentinel = temporary / "shopify-invoked"
            fake_shopify = fake_bin / "shopify"
            fake_shopify.write_text(
                f"#!{sys.executable}\n"
                "from pathlib import Path\n"
                "import os\n"
                'Path(os.environ["COMPOSER_SHOPIFY_SENTINEL"]).write_text("invoked")\n'
                "raise SystemExit(97)\n",
                encoding="utf-8",
            )
            fake_shopify.chmod(0o755)
            environment = {
                key: value
                for key, value in os.environ.items()
                if not key.startswith("SHOPIFY_")
            }
            environment["PATH"] = f'{fake_bin}{os.pathsep}{environment["PATH"]}'
            environment["COMPOSER_SHOPIFY_SENTINEL"] = str(shopify_sentinel)

            plans: dict[str, dict[str, object]] = {}
            for store, expected_hash in (
                ("alpha-store", ALPHA_ARTIFACT_ROOT_SHA256),
                ("beta-store", BETA_ARTIFACT_ROOT_SHA256),
            ):
                with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
                    listener.bind(("127.0.0.1", 0))
                    port = listener.getsockname()[1]
                completed = self._run_composer(
                    project,
                    "dev",
                    "--root",
                    str(project),
                    "--store",
                    store,
                    "--worktree-dev",
                    "--watch=false",
                    "--port",
                    str(port),
                    "--dry-run",
                    "--json",
                    environment=environment,
                )

                self.assertEqual(completed.returncode, 0, completed.stderr)
                self.assertEqual(completed.stderr, "")
                self.assertFalse(shopify_sentinel.exists())
                plan = json.loads(completed.stdout)
                plans[store] = plan
                self.assertEqual(plan["store"], store)
                self.assertFalse(plan["remote_write"])
                self.assertFalse(plan["runtime_hydration_remote_read"])
                self.assertTrue(plan["worktree_dev"])
                self.assertEqual(plan["theme_role"], "development")
                self.assertEqual(plan["materialized_root_sha256"], expected_hash)
                self.assertEqual(plan["overlay_status"], "ready")
                self.assertEqual(plan["overlay_evaluation"]["findings"], [])
                self.assertEqual(plan["command"][0:2], ["theme", "dev"])
                self.assertEqual(
                    plan["development_theme_command"][0:2], ["theme", "push"]
                )
                planned_arguments = [
                    argument
                    for command in (
                        plan["command"],
                        plan["development_theme_command"],
                        plan["runtime_hydration_command"],
                    )
                    for argument in command
                ]
                self.assertNotIn("--live", planned_arguments)
                self.assertNotIn("--allow-live", planned_arguments)
                self.assertNotIn("--publish", planned_arguments)
                self.assertNotIn("delete", planned_arguments)
                self.assertFalse(
                    (project / ".runtime" / "shopify" / store).exists()
                )

            self.assertNotEqual(
                plans["alpha-store"]["materialized_root_sha256"],
                plans["beta-store"]["materialized_root_sha256"],
            )
            self.assertTrue(
                (project / ".runtime" / "shopify" / "worktree-dev.json").is_file()
            )

    def _build(
        self, project: Path, output: Path, *, store: str = "alpha-store"
    ) -> subprocess.CompletedProcess[str]:
        completed = self._run_composer(
            project,
            "build",
            "--root",
            str(project),
            "--store",
            store,
            "--out",
            str(output),
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        return completed

    def _run_composer(
        self,
        project: Path,
        *arguments: str,
        environment: dict[str, str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [str(composer_binary()), *arguments],
            cwd=project,
            env=environment or os.environ.copy(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="strict",
            timeout=60,
            check=False,
        )

    def _install_repository_fixture(self, project: Path) -> None:
        for runtime_root in DAWN_RUNTIME_ROOTS:
            shutil.copytree(
                REPOSITORY_ROOT / "src" / runtime_root,
                project / "src" / runtime_root,
            )
        shutil.copytree(REPOSITORY_ROOT / "overlays", project / "overlays")
        shutil.copytree(REPOSITORY_ROOT / "stores", project / "stores")
        shutil.copy2(
            REPOSITORY_ROOT / "stores-config.yaml",
            project / "stores-config.yaml",
        )
        self._commit_fixture(project)

    def _commit_fixture(self, project: Path) -> None:
        environment = os.environ.copy()
        environment.update(FIXED_GIT_ENVIRONMENT)
        commands = (
            ("git", "init", "--initial-branch=main"),
            ("git", "add", "."),
            (
                "git",
                "-c",
                "user.name=Neutral Tester",
                "-c",
                "user.email=neutral@example.invalid",
                "commit",
                "-m",
                "test: freeze Dawn fixture",
            ),
        )
        for command in commands:
            subprocess.run(
                command,
                cwd=project,
                env=environment,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=30,
                check=True,
            )

    def _reported_hash(self, stdout: str, *, store: str = "alpha-store") -> str:
        match = re.fullmatch(
            rf"built theme for {re.escape(store)} at .+ overlays=true status=ready "
            r"deliverable=true root_sha256=([0-9a-f]{64})\n",
            stdout,
        )
        self.assertIsNotNone(match, stdout)
        return match.group(1)

    @staticmethod
    def _sha256(content: bytes) -> str:
        return hashlib.sha256(content).hexdigest()


if __name__ == "__main__":
    unittest.main()
