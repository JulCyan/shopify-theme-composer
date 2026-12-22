"""隔离 CLI 准备入口的本地边界；不联网、不读取认证状态。"""
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
import shopify_cli


class SetupBoundary(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="composer-cli-setup-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()

    def test_existing_directory_is_never_reused(self):
        prefix = self.root / "existing"
        prefix.mkdir()
        evidence = prefix / "unfinished-build.log"
        evidence.write_text("keep this evidence")
        with patch.object(subprocess, "run") as run:
            with self.assertRaises(FileExistsError):
                shopify_cli.prepare(prefix)
            run.assert_not_called()
        self.assertEqual(evidence.read_text(), "keep this evidence")

    def test_symlink_and_parent_traversal_are_rejected(self):
        outside = self.root / "outside"
        outside.mkdir()
        link = self.root / "link"
        link.symlink_to(outside, target_is_directory=True)
        for prefix in [link, link / "new", link / ".." / "new"]:
            with self.subTest(prefix=prefix), patch.object(subprocess, "run") as run:
                with self.assertRaises(ValueError):
                    shopify_cli.prepare(prefix)
                run.assert_not_called()
        self.assertEqual(list(outside.iterdir()), [])

    def test_modified_patch_is_rejected_before_creating_output(self):
        changed = self.root / "changed.patch"
        changed.write_text("unreviewed patch")
        prefix = self.root / "candidate"
        with patch.object(shopify_cli, "PATCH", changed), patch.object(subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "补丁摘要"):
                shopify_cli.prepare(prefix)
            run.assert_not_called()
        self.assertFalse(prefix.exists())

    def test_reviewed_patch_identity_is_pinned(self):
        self.assertEqual(hashlib.sha256(shopify_cli.PATCH.read_bytes()).hexdigest(), shopify_cli.PATCH_SHA256)

    @unittest.skipUnless(shutil.which("node"), "需要 Node 验证独立入口")
    def test_runtime_moves_and_uses_current_path_node_without_changing_global_cli(self):
        prefix = self.root / "new runtime"
        real_node = shutil.which("node")
        build_bin = self.root / "build Node bin"
        build_bin.mkdir()
        (build_bin / "node").symlink_to(real_node)
        runtime_bin = self.root / "runtime Node bin"
        runtime_bin.mkdir()
        runtime_node = runtime_bin / "node"
        runtime_node.write_text("#!/bin/sh\nprintf 'runtime-node\\n' >&2\n"
                                + f"exec {shlex.quote(real_node)} \"$@\"\n")
        runtime_node.chmod(0o755)
        global_bin = self.root / "global-bin"
        global_bin.mkdir()
        global_cli = global_bin / "shopify"
        global_cli.write_text("#!/bin/sh\nexit 97\n")
        global_cli.chmod(0o755)
        original = global_cli.read_bytes()
        fixture_patch = self.root / "reviewed.patch"
        fixture_patch.write_text("reviewed neutral patch")
        commands = []
        original_run = subprocess.run

        def write_package(root, version):
            (root / "bin").mkdir(parents=True)
            (root / "dist").mkdir()
            (root / "package.json").write_text(json.dumps({
                "name": "@shopify/cli", "version": version, "type": "module",
                "bin": {"shopify": "./bin/run.js"}, "dependencies": {},
            }))
            (root / "bin/run.js").write_text("import run from '../dist/bootstrap.js'; run();\n")
            (root / "dist/bootstrap.js").write_text(f"export default () => console.log({json.dumps(version)});\n")
            (root / "oclif.manifest.json").write_text(json.dumps({"version": version}))

        def fake_run(argv, **kwargs):
            args = [str(a) for a in argv]
            commands.append(args)
            output = ""
            if args[-1:] == ["--version"]:
                if "pnpm.cjs" in " ".join(args):
                    output = shopify_cli.PNPM_VERSION
                elif args[0].endswith("node"):
                    output = "v24.16.0"
                else:
                    output = "11.11.0"
            elif "clone" in args:
                source = Path(args[-1])
                write_package(source / "packages/cli", shopify_cli.UPSTREAM_VERSION)
                (source / "packages/cli-kit").mkdir()
                (source / "packages/theme").mkdir()
            elif "rev-parse" in args:
                output = shopify_cli.SOURCE_REVISION
            elif "apply" in args and "--check" not in args:
                package = Path(kwargs["cwd"]) / "packages/cli/package.json"
                value = json.loads(package.read_text())
                value["version"] = shopify_cli.CANDIDATE_VERSION
                package.write_text(json.dumps(value))
            elif "install" in args and "--prefix" in args:
                destination = Path(args[args.index("--prefix") + 1])
                if "pnpm@" + shopify_cli.PNPM_VERSION in args:
                    binary = destination / "node_modules/pnpm/bin/pnpm.cjs"
                    binary.parent.mkdir(parents=True)
                    binary.write_text("// neutral pnpm fixture\n")
                else:
                    write_package(destination / "node_modules/@shopify/cli", shopify_cli.UPSTREAM_VERSION)
                    (destination / "package-lock.json").write_text('{"lockfileVersion": 3}\n')
            elif "cli:bundle" in args:
                cli = Path(kwargs["cwd"]) / "packages/cli"
                (cli / "dist/bootstrap.js").write_text(
                    "if (process.env.SHOPIFY_CLI_FORCE_AUTO_UPGRADE) throw new Error('unsafe forced upgrade');\n"
                    f"export default () => console.log({json.dumps(shopify_cli.CANDIDATE_VERSION)});\n")
                (cli / "oclif.manifest.json").write_text(json.dumps({"version": shopify_cli.CANDIDATE_VERSION}))
            if args[0] == str(prefix / "bin/shopify"):
                return original_run(argv, **kwargs)
            kwargs["stdout"].write(output + "\n")
            kwargs["stdout"].flush()
            return subprocess.CompletedProcess(args, 0)

        with patch.object(shopify_cli, "PATCH", fixture_patch), \
                patch.object(shopify_cli, "PATCH_SHA256", hashlib.sha256(fixture_patch.read_bytes()).hexdigest()), \
                patch.dict(os.environ, {"PATH": os.pathsep.join([str(build_bin), str(global_bin), os.environ["PATH"]])}), \
                patch.object(subprocess, "run", side_effect=fake_run):
            shopify_cli.prepare(prefix)

        (prefix / "source").rename(prefix / "source-moved")
        prefix = prefix.rename(self.root / "relocated runtime")
        build_bin.rename(self.root / "old Node bin")
        forced_environment = dict(os.environ, SHOPIFY_CLI_FORCE_AUTO_UPGRADE="1",
                                  PATH=str(runtime_bin) + os.pathsep + os.environ["PATH"])
        result = original_run([prefix / "bin/shopify", "--version"], text=True,
                              capture_output=True, env=forced_environment)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), shopify_cli.CANDIDATE_VERSION)
        self.assertEqual(result.stderr.strip(), "runtime-node")
        self.assertEqual(global_cli.read_bytes(), original)
        self.assertFalse(any("--global" in args or "-g" in args or "pack" in args for args in commands))
        manifest = json.loads((prefix / "manifest.json").read_text())
        self.assertEqual(manifest["status"], "ready")
        self.assertEqual(manifest["source_revision"], shopify_cli.SOURCE_REVISION)
        self.assertEqual(manifest["patch_sha256"], hashlib.sha256(fixture_patch.read_bytes()).hexdigest())
        self.assertIn("runtime/node_modules/@shopify/cli/dist/bootstrap.js", manifest["files"])
        self.assertIn("runtime/package-lock.json", manifest["files"])


if __name__ == "__main__":
    unittest.main()
