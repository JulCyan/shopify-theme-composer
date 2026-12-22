"""Exercise a two-branch repository in a disposable local fixture."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
import public_source as src
from sync import compare


class Branches(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="branch sync ")
        self.addCleanup(tmp.cleanup)
        self.repo = Path(tmp.name).resolve() / "repo"
        self.out = self.repo.parent / "review.patch"
        subprocess.run(["git", "init", "-q", "-b", "main", self.repo], check=True)
        for key, value in (
            ("REPOSITORY", self.repo),
            ("STARTER_SHA256", hashlib.sha256(b"sample").hexdigest()),
            ("SAMPLE_SHA256", src.sample_digest([])),
        ):
            mocked = patch.object(src, key, value)
            mocked.start()
            self.addCleanup(mocked.stop)
        src.git("config", "user.name", "Fixture")
        src.git("config", "user.email", "fixture@example.com")
        self.write(src.STARTER, b"sample")
        self.write("README.md", b"original\n")
        self.write("docs/old.md", b"old\n")
        self.commit()
        src.git("switch", "-qc", "maintainer")
        self.write("specs/001-test/plan.md", b"maintenance only")
        self.write("scripts/sync.py", b"maintenance only")
        self.commit()

    def write(self, name, content):
        path = self.repo / name
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_bytes(content)
        return path

    def commit(self):
        src.git("add", "-A")
        src.git("commit", "-qm", "test(sync): 记录合成变更")

    def test_round_trip(self):
        self.assertEqual(compare("main", "maintainer"), 0)
        self.write("docs/a b.md", b"new\n")
        self.write("scripts/sample.py", b"#!/usr/bin/env python3\n").chmod(0o755)
        (self.repo / "docs/old.md").unlink()
        self.commit()
        src.git("switch", "-q", "main")
        self.write("README.md", b"upstream contribution\n")
        self.commit()
        src.git("switch", "-q", "maintainer")
        with self.assertRaisesRegex(ValueError, "接收当前主线"):
            compare("main", "maintainer", self.out)
        self.assertFalse(self.out.exists())
        src.git("merge", "--no-edit", "main")
        self.assertEqual(compare("main", "maintainer"), 1)
        self.assertEqual(compare("main", "maintainer", self.out), 0)
        with self.assertRaises(FileExistsError):
            compare("main", "maintainer", self.out)
        src.git("switch", "-qc", "candidate", "main")
        src.git("apply", "--check", "--index", str(self.out))
        src.git("apply", "--index", str(self.out))
        self.commit()
        self.assertEqual(compare("candidate", "maintainer", self.out), 0)
        self.assertEqual((self.repo / "README.md").read_bytes(), b"upstream contribution\n")
        self.assertFalse((self.repo / "specs/001-test/plan.md").exists())
        self.assertFalse((self.repo / "docs/old.md").exists())
        self.assertTrue((self.repo / "scripts/sample.py").stat().st_mode & 0o100)
        self.assertEqual(src.git("rev-list", "--count", "main..candidate").strip(), b"1")

    def test_reviewed_sample_upgrade_compares_against_previous_version(self):
        self.write("theme/templates/index.json", b"{}")
        self.commit()
        with self.assertRaisesRegex(ValueError, "unreviewed sample"):
            compare("main", "maintainer", self.out)
        self.assertFalse(self.out.exists())
        current = src.sample_digest([("theme/templates/index.json", 0o644, b"{}")])
        with patch.object(src, "SAMPLE_SHA256", current):
            self.assertEqual(compare("main", "maintainer", self.out), 0)
            self.assertIn(b"theme/templates/index.json", self.out.read_bytes())
            src.git("switch", "-qc", "candidate", "main")
            src.git("apply", "--index", str(self.out))
            self.commit()
            self.assertEqual(compare("candidate", "maintainer"), 0)

    def test_same_line_conflict_stops_sync(self):
        self.write("README.md", b"maintenance version\n")
        self.commit()
        src.git("switch", "-q", "main")
        self.write("README.md", b"community version\n")
        self.commit()
        src.git("switch", "-q", "maintainer")
        with self.assertRaises(subprocess.CalledProcessError):
            src.git("merge", "--no-edit", "main")
        self.assertIn(b"README.md", src.git("ls-files", "-u"))
        with self.assertRaisesRegex(ValueError, "未提交"):
            compare("main", "maintainer", self.out)
        self.assertFalse(self.out.exists())
        self.write("README.md", b"community version\nmaintenance version\n")
        self.commit()
        self.assertEqual(compare("main", "maintainer", self.out), 0)
        self.assertIn(b"+maintenance version", self.out.read_bytes())

    def test_cleanup_commit_cannot_hide_maintenance_history(self):
        src.git("switch", "-qc", "accidental", "main")
        path = self.write("specs/003-work/tasks.md", b"maintenance only")
        self.commit()
        path.unlink()
        self.commit()
        self.assertEqual(src.git("rev-parse", "accidental^{tree}"), src.git("rev-parse", "main^{tree}"))
        with self.assertRaisesRegex(ValueError, "含维护文件"):
            compare("accidental", "maintainer", self.out)
        self.assertFalse(self.out.exists())

    def test_reject_dirty_and_maintenance_on_public_side(self):
        self.write("README.md", b"pending")
        with self.assertRaisesRegex(ValueError, "未提交"):
            compare("main", "maintainer", self.out)
        self.commit()
        with self.assertRaisesRegex(ValueError, "含维护文件"):
            compare("maintainer", "main", self.out)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
