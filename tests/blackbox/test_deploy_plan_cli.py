from __future__ import annotations

import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from cli_test_support import CompositionSandbox, composer_binary


class DeployPlanBlackBoxTests(unittest.TestCase):
    def setUp(self) -> None:
        self.sandbox = CompositionSandbox()

    def tearDown(self) -> None:
        self.sandbox.close()

    def test_json_run_materializes_local_artifact_and_registered_evidence(self) -> None:
        completed = self.sandbox.run(
            "deploy-plan",
            "--root",
            str(self.sandbox.root),
            "--store",
            "alpha-store",
            "--out",
            "dist/alpha-store",
            "--run-id",
            "python-artifact",
            "--json",
            binary=composer_binary(),
        )

        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        report = json.loads(completed.stdout)
        self.assertEqual(report["capability"], "deploy-plan")
        self.assertEqual(report["store"], "alpha-store")
        self.assertTrue(report["artifact_published"])
        self.assertFalse(report["remote_write"])
        self.assertTrue(report["overlay_evaluation"]["deliverable"])

        artifact = self.sandbox.root / "dist" / "alpha-store"
        self.assertTrue((artifact / "layout" / "theme.liquid").is_file())
        self.assertTrue((artifact / "templates" / "product.json").is_file())

        runtime = (
            self.sandbox.root
            / ".runtime"
            / "deploy-plan"
            / "alpha-store"
            / "python-artifact"
        )
        manifest = json.loads((runtime / "run-manifest.json").read_bytes())
        self.assertEqual(manifest["status"], "succeeded")
        self.assertEqual(len(manifest["artifacts"]), 2)
        for registered in manifest["artifacts"]:
            body = (runtime / registered["path"]).read_bytes()
            self.assertEqual(hashlib.sha256(body).hexdigest(), registered["sha256"])
            self.assertEqual(len(body), registered["size_bytes"])

        self.assertEqual(len(self.sandbox.git_calls()), 10)
        self.assertEqual(self.sandbox.shopify_calls(), [])


if __name__ == "__main__":
    unittest.main()
