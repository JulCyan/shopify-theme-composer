"""Check contributor entry points without changing the checkout or installing a CLI."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]


class Maintenance(unittest.TestCase):
    def test_managed_files(self):
        for integration in ("codex", "speckit"):
            manifest = ROOT / ".specify/integrations" / (integration + ".manifest.json")
            for name, digest in json.loads(manifest.read_text())["files"].items():
                with self.subTest(name=name):
                    file = ROOT / name
                    self.assertTrue(file.resolve().is_relative_to(ROOT))
                    self.assertEqual(hashlib.sha256(file.read_bytes()).hexdigest(), digest)
                    if file.suffix == ".sh":
                        self.assertTrue(os.access(file, os.X_OK))

    def test_next_feature(self):
        with tempfile.TemporaryDirectory(prefix="composer contribution ") as tmp:
            root = Path(tmp).resolve()
            shutil.copytree(ROOT / ".specify", root / ".specify",
                            ignore=shutil.ignore_patterns("feature.json"))
            shutil.copytree(ROOT / "specs/product", root / "specs/product")
            scripts = root / ".specify/scripts/bash"
            (root / "composer").mkdir()
            (root / "scripts").mkdir()
            guard = root / "scripts/check_feature.py"
            shutil.copyfile(ROOT / "scripts/check_feature.py",guard)
            env = {"PATH": os.environ["PATH"], "HOME": str(root)}

            def run(script, *args):
                out = subprocess.check_output([scripts / script, "--json", *args], cwd=root, env=env)
                return json.loads(out)

            result = run("create-new-feature.sh", "--short-name", "help-text", "Improve command help")
            spec = Path(result["SPEC_FILE"])
            self.assertEqual(spec.parent.parent, root / "specs")
            self.assertTrue(spec.read_text().strip())
            cmd = [sys.executable, "-B", guard, spec.parent.name]
            pointer = root / ".specify/feature.json"
            original = pointer.read_bytes()
            for base in (root, root/"composer"):
                selected = subprocess.check_output(cmd,cwd=base,env=env,text=True)
                self.assertEqual(Path(selected.strip()),spec.parent)
            with tempfile.TemporaryDirectory(prefix="foreign workspace ") as other:
                remote = Path(other).resolve()/"specs"/spec.parent.name
                remote.mkdir(parents=True)
                (remote/"spec.md").write_text("untouched")
                bad = dict(env,SPECIFY_FEATURE_DIRECTORY=str(remote))
                self.assertNotEqual(subprocess.run(cmd,cwd=root,env=bad,capture_output=True).returncode,0)
                self.assertEqual(pointer.read_bytes(),original)
                pointer.write_text(json.dumps({"feature_directory":str(remote)}))
                self.assertNotEqual(subprocess.run(cmd,cwd=root,env=env,capture_output=True).returncode,0)
                self.assertEqual(list(remote.iterdir()),[remote/"spec.md"])
                self.assertEqual((remote/"spec.md").read_text(),"untouched")
                pointer.write_bytes(original)
            self.assertNotEqual(subprocess.run(cmd[:-1]+["../other"],cwd=root,env=env,capture_output=True).returncode,0)
            spec.write_text("# 帮助说明\n\nUS1 让用户能从帮助找到只读预演方式。\n")
            plan = Path(run("setup-plan.sh")["IMPL_PLAN"])
            self.assertEqual(plan.parent, spec.parent)
            self.assertIn("Standards References", plan.read_text())
            tasks = run("setup-tasks.sh")["TASKS_TEMPLATE_CONTENT"]
            self.assertIn("AGENTS.md", tasks)
            (plan.parent / "tasks.md").write_text("- [ ] T001 [US1] 核对 composer/internal/cli/args_test.go\n")
            check = run("check-prerequisites.sh", "--require-spec", "--require-tasks", "--include-tasks")
            self.assertEqual(Path(check["FEATURE_DIR"]), spec.parent)
            self.assertIn("tasks.md", check["AVAILABLE_DOCS"])


if __name__ == "__main__":
    unittest.main()
