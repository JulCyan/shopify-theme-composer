"""Public package boundary accepts project inputs and rejects unreviewed binary assets."""
import sys
import hashlib
import os
import subprocess
import tempfile
from unittest.mock import patch
from pathlib import Path
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[2] / "scripts"))
import public_source
from public_source import allowed, git


class PackageBoundary(unittest.TestCase):
    def test_rejects_unapproved_payloads(self):
        for name in ["examples/vendor-theme/assets/store.js", "docs/archive.zip",
                     "tests/testdata/id_rsa", "scripts/private.der", "docs/.env.local"]:
            with self.subTest(name=name):
                self.assertFalse(allowed(name))

    def test_git_is_bound_to_tool_repository(self):
        expected = Path(__file__).resolve().parents[2]
        if not (expected / ".git").exists():
            self.skipTest("checkout-only routing check")
        with tempfile.TemporaryDirectory(prefix="composer-source-routing-") as tmp:
            subprocess.run(["git", "init", "-q", tmp], check=True)
            with patch.dict(os.environ, {"GIT_DIR": str(Path(tmp) / ".git"),
                                         "GIT_WORK_TREE": tmp}):
                actual = Path(git("rev-parse", "--show-toplevel").decode().strip())
                self.assertEqual(actual.resolve(), expected.resolve())

    def test_local_state_and_unreviewed_specs_are_not_source(self):
        for name in [".specify/feature.json", ".specify/workflows/runs/local.json",
                     ".specify/memory/draft.md", ".agents/skills/local/SKILL.md",
                     "specs/product/validation/raw.md", "specs/demo/spec.md"]:
            with self.subTest(name=name):
                self.assertFalse(public_source.source_path(name))

    def test_known_inputs(self):
        for name in ["composer/tests/testdata/minimal-theme/layout/theme.liquid", "composer/internal/theme/theme.go",
                     ".specify/.gitignore", "composer/tests/e2e/testdata/shopify", "licenses/spec-kit/LICENSE",
                     "composer.yaml", "overlays/manifest.json", "composer/internal/starter/folio.zip"]:
            with self.subTest(name=name):
                self.assertTrue(allowed(name))

    def test_public_starter_scope(self):
        self.assertFalse(allowed("composer/internal/starter/dawn.zip"))
        self.assertEqual(public_source.STARTER, "composer/internal/starter/folio.zip")


class SourceExport(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="composer export ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.repo = self.root / "repo"
        self.out = self.root / "new project"
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        target = patch.object(public_source, "REPOSITORY", self.repo)
        target.start()
        self.addCleanup(target.stop)
        git("config", "user.name", "Fixture")
        git("config", "user.email", "fixture@example.com")
        self.files = ["README.md", "LICENSE", "SECURITY.md", "composer/go.mod", ".gitignore",
                      "docs/usage.md", public_source.STARTER, "theme/layout/theme.liquid",
                      ".github/workflows/verify.yml",
                      "composer/tests/e2e/testdata/shopify"]
        self.files += ["AGENTS.md", "composer/AGENTS.md", "specs/product/spec.md",
                       "composer/benchmarks/fixtures.py", "docs/standards/index.md"]
        extra = ["integrations/spec-kit/general/preset.yml", "licenses/spec-kit/LICENSE",
                 "scripts/sync.py", "scripts/check_feature.py", "docs/maintenance.md",
                 "tests/template/maintainer.py", "tests/template/presets.py", "tests/template/sync.py",
                 ".agents/skills/speckit-implement/SKILL.md",
                 ".specify/init-options.json", ".specify/scripts/bash/setup-plan.sh",
                 ".specify/templates/overrides/plan-template.md",
                 ".specify/memory/constitution.md"]
        for name in self.files + extra + ["specs/example/tasks.md", "specs/example/validation/log.jsonl",
                                  "specs/product/validation/session.md"]:
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"" if name == ".gitignore" else b"fixture\x00\n")
        (self.repo / "composer/tests/e2e/testdata/shopify").chmod(0o755)
        for key,value in (
            ("STARTER_SHA256", hashlib.sha256((self.repo / public_source.STARTER).read_bytes()).hexdigest()),
            ("SAMPLE_SHA256", public_source.sample_digest([("theme/layout/theme.liquid", 0o644,
                                                  (self.repo / "theme/layout/theme.liquid").read_bytes())]))):
            pin = patch.object(public_source, key, value)
            pin.start()
            self.addCleanup(pin.stop)
        git("add", ".")
        git("commit", "-qm", "test(source): 保存独立目录样本")
        self.revision = git("rev-parse", "HEAD").decode().strip()

    def test_uses_only_pinned_files_with_original_modes(self):
        (self.repo / "README.md").write_bytes(b"later")
        git("commit", "-qam", "test(source): 修改最新文件")
        (self.repo / "README.md").write_bytes(b"working copy")
        (self.repo / "untracked").touch()
        public_source.export_source(self.revision, self.out)
        files = {p.relative_to(self.out).as_posix() for p in self.out.rglob("*") if p.is_file()}
        self.assertEqual(files, set(self.files))
        self.assertFalse((self.out / ".git").exists())
        self.assertEqual((self.out / "README.md").read_bytes(), b"fixture\x00\n")
        self.assertEqual((self.out / "composer/tests/e2e/testdata/shopify").stat().st_mode & 0o777, 0o755)

    def test_blocks_downstream_samples_and_changed_starter(self):
        for name in ["theme/layout/theme.liquid", public_source.STARTER]:
            item = self.repo / name
            original = item.read_bytes()
            item.write_bytes(b"downstream")
            git("commit", "-qam", "test(source): 修改受保护样本")
            with self.assertRaisesRegex(ValueError, "unreviewed"):
                public_source.export_source("HEAD", self.out)
            self.assertFalse(self.out.exists())
            item.write_bytes(original)

    def test_never_replaces_existing_or_symlinked_output(self):
        self.out.mkdir()
        link = self.root / "alias"
        link.symlink_to(self.out, target_is_directory=True)
        for dest in (self.out, link, link / "child", self.root / ".." / self.root.name / "other"):
            with self.subTest(dest=dest), self.assertRaises((FileExistsError, ValueError)):
                public_source.export_source("HEAD", dest)
        self.assertEqual(list(self.out.iterdir()), [])

    def test_checks_reachable_history_before_creating_output(self):
        (self.repo / "docs/unknown.zip").write_bytes(b"unapproved")
        git("add", "docs/unknown.zip")
        git("commit", "-qm", "test(source): 加入未审阅类型")
        git("rm", "docs/unknown.zip")
        git("commit", "-qm", "test(source): 移除当前文件")
        with self.assertRaisesRegex(ValueError, "unapproved public path"):
            public_source.export_source("HEAD", self.out)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
