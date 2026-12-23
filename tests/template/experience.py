"""Run as a user in a fresh, disposable template, without Shopify credentials."""
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import re
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def digest(path):
    return {p.relative_to(path): (hashlib.sha256(p.read_bytes()).hexdigest(), p.stat().st_mode & 0o777)
            for p in path.rglob("*") if p.is_file()}


class Template(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory(prefix="consumer with spaces ")
        cls.exe = Path(cls.temp.name).resolve() / "shopify-theme-composer"
        subprocess.run(["go", "build", "-trimpath", "-buildvcs=false", "-o", cls.exe,
                        "./cmd/shopify-theme-composer"], cwd=ROOT / "composer", check=True)

    @classmethod
    def tearDownClass(cls):
        cls.temp.cleanup()

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(dir=self.temp.name))
        for name in ("theme", "stores", "overlays"):
            shutil.copytree(ROOT / name, self.root / name)
        for name in ("composer.yaml", "Makefile"):
            shutil.copy2(ROOT / name, self.root / name)
        self.fake = self.root / "shopify"
        self.fake.write_text("#!/bin/sh\ntouch CALLED\nexit 42\n")
        self.fake.chmod(0o755)

    def call(self, *args, reject=False):
        env = dict(os.environ, PATH=str(self.root)+os.pathsep+os.environ["PATH"],
                   EXECUTE="1", BACKFLOW="apply", PUSH="1", COMPOSER=str(self.fake), MAKEFLAGS="EXECUTE=1")
        p = subprocess.run(args, cwd=self.root, env=env, capture_output=True, text=True)
        self.assertEqual(p.returncode == 0, not reject, p.stderr[-1000:])
        self.assertFalse((self.root / "CALLED").exists())
        return p.stdout + (p.stderr if reject else "")

    def make(self, *args, **kwargs):
        return self.call("make", *args, "COMPOSER="+str(self.exe), **kwargs)

    def test_explicit_theme_selector_cannot_silently_build_another_project(self):
        self.assertIn("--root", self.make("build", "STORE=alpha", "THEME=cedar", reject=True))
        self.assertFalse((self.root / "dist").exists())

    def test_local_build_resume_works_on_confirmed_sample(self):
        result = self.report("build", "--store", "alpha")
        self.assertTrue(self.report("run", "resume", "--store", "alpha", "--run", result["run_id"])["verified"])

    def test_make_rejects_inherited_arguments(self):
        # MAKEFLAGS assignments also have origin "command line" in GNU Make.
        inherited = dict(os.environ, STORE="beta", COMPOSER=str(self.fake), MAKEFLAGS="")
        self.assertIn("make tool", subprocess.check_output(
            ["make", "-n", "build"], cwd=self.root, env=inherited, text=True))
        for target, flags, level in (
            ("build", " -- STORE=alpha", "0"),
            ("build", "STORE=alpha", "1"),
            ("build", " -- STORE::=alpha", "0"),
            ("dev", " -- STORE=beta", "0"),
            ("demo", " -- COMPOSER=./shopify", "0"),
            ("adopt", " -- FROM=../sample", "0"),
        ):
            with self.subTest(target=target, flags=flags):
                env = dict(inherited, MAKEFLAGS=flags, MAKELEVEL=level)
                p = subprocess.run(["make", "-n", target], cwd=self.root, env=env,
                                   text=True, capture_output=True)
                self.assertNotEqual(p.returncode, 0, p.stdout)
                self.assertIn("make tool", p.stderr)
        for target in ("build", "dev"):
            p = subprocess.run(["make", "-n", target, "STORE=alpha"], cwd=self.root,
                               env=dict(inherited, MAKEFLAGS="EXECUTE=1"),
                               text=True, capture_output=True, check=True)
            self.assertIn("--store", p.stdout)
        self.assertFalse((self.root / "dist").exists())

    def test_configured_source_is_the_only_input(self):
        cfg = self.root / "composer.yaml"
        original = cfg.read_text()
        self.assertIn("source: theme", original)
        shared = self.report("source")["shared_data_sha256"]
        name = "layout/theme.liquid"
        for folder in ("src", "vendor-base"):
            with self.subTest(folder=folder):
                cfg.write_text(original.replace("source: theme", "source: " + folder))
                vendor = self.root / folder
                shutil.copytree(self.root / "theme", vendor)
                (vendor / name).write_text("<!-- " + folder + " -->")
                self.assertEqual(shared, self.report("source")["shared_data_sha256"])
                for alias in ("alpha", "beta"):
                    self.make("build", "STORE=" + alias)
                    self.assertEqual((vendor/name).read_bytes(), (self.root/"dist"/alias/name).read_bytes())
                info = self.report("explain", "--file", name, "--store", "alpha")
                self.assertEqual(info["source"], folder + "/" + name)
                self.assertEqual(self.report("explain", "--file", "templates/index.json",
                                             "--store", "alpha")["shadowed"], folder + "/templates/index.json")
        before = digest(self.root / "dist")
        cfg.write_text(original.replace("source: theme", "source: missing"))
        self.make("build", "STORE=alpha", reject=True)
        self.assertEqual(before, digest(self.root / "dist"))

    def test_demo(self):
        # The checkout may already contain either or both tutorial edits.
        demo = self.make("demo")
        section = "sections/store-message.liquid"
        page = "templates/index.json"
        for alias in ("alpha","beta"):
            expected = json.loads((self.root / "stores" / alias / page).read_text())
            self.assertIn(expected["sections"]["store_message"]["settings"]["message"], demo)
            self.assertEqual(json.loads((self.root / "dist" / alias / page).read_text()), expected)
            self.assertEqual(set(p.name for p in (self.root / "dist" / alias).iterdir()),
                             set(p.name for p in (self.root / "theme").iterdir()))
        with (self.root / "overlays" / section).open("a") as f:
            f.write("\n<!-- shared -->\n")
        self.make("demo")
        for alias in ("alpha","beta"):
            self.assertIn("shared", (self.root / "dist" / alias / section).read_text())
        before = digest(self.root/"dist/beta")
        alpha = self.root/"stores/alpha"/page
        data = json.loads(alpha.read_text())
        settings = data["sections"]["store_message"]["settings"]
        settings["message"] += " · 本店配送"
        alpha.write_text(json.dumps(data, ensure_ascii=False))
        self.make("build","STORE=alpha")
        self.make("build","STORE=beta")
        self.assertEqual(json.loads((self.root / "dist/alpha" / page).read_text()), data)
        self.assertEqual(digest(self.root/"dist/beta"),before)
        beta = self.root/"stores/beta"/page
        data = json.loads(beta.read_text())
        del data["sections"]["store_message"]
        data["order"].remove("store_message")
        beta.write_text(json.dumps(data))
        self.make("build","STORE=beta")
        self.assertNotIn("store-message",(self.root/"dist/beta"/page).read_text())

    def report(self, *args):
        return json.loads(self.call(self.exe, "--json", *args))

    def test_v2_project_opts_in_when_adding_the_module(self):
        conf = self.root / "composer.yaml"
        original = conf.read_text()
        unconfirmed = re.sub(r"(?m)^ +shared_data_sha256: .+\n", "", original)
        conf.write_text(unconfirmed)
        self.assertIn("shared_data_sha256", self.make("check", "STORE=alpha", reject=True))
        conf.write_text(unconfirmed.split("  beta:", 1)[0])
        self.make("check", "STORE=alpha")
        (self.root / "composer").mkdir()
        shutil.copy2(ROOT / "composer/go.mod", self.root / "composer/go.mod")
        self.assertIn("make source", self.make("check", "STORE=alpha", reject=True))
        self.assertIn(self.report("source")["shared_data_sha256"], original)
        conf.write_text(original)
        self.make("check", "STORE=alpha")

    def test_import_without_template_and_add_store_twice(self):
        vendor = ROOT / "composer/tests/testdata/minimal-theme"
        project = self.root.with_name(self.root.name + "-import")
        self.report("init", "--from", vendor, "--root", project, "--project", "imported")
        self.assertFalse((project / "Makefile").exists())
        self.assertFalse((project / ".composer/bin").exists())

        def cli(*args):
            return self.report(*args, "--root", project)

        cli("build", "--store", "alpha")
        source = cli("source")
        self.assertIn("templates/index.json", source["files"])
        self.assertNotEqual(source["shared_data_sha256"], self.report("source")["shared_data_sha256"])
        config = project / "composer.yaml"
        config.write_text(config.read_text() + "    gamma:\n        domain: example.myshopify.com\n")
        init = ("store", "init", "--store", "gamma")
        missing = self.call(self.exe, *init, "--root", project, reject=True)
        self.assertIn("shared_data_sha256", missing)
        self.assertIn("source", missing)
        self.assertNotIn("shopify-theme-composer source", missing)
        # This test approves only the known, neutral minimal theme.
        config.write_text(config.read_text().replace("    key:", "    shared_data_sha256: " +
                                                    source["shared_data_sha256"] + "\n    key:"))
        self.assertTrue(cli("source")["matches"])
        self.assertTrue(cli(*init)["proposed_paths"])
        self.assertFalse((project / "stores/gamma").exists())
        self.assertTrue(cli(*init, "--execute")["created_paths"])
        page = project / "stores/gamma/templates/index.json"
        page.write_text(page.read_text() + "\n")
        before = digest(project / "stores")
        self.assertFalse(cli(*init)["proposed_paths"])
        self.assertEqual(cli(*init, "--execute")["created_paths"], [])
        self.assertEqual(before, digest(project / "stores"))
        cli("check", "--store", "gamma")
        cli("build", "--store", "gamma")
        self.assertEqual(cli("explain", "--store", "gamma", "--file", "templates/index.json")["source"],
                         "stores/gamma/templates/index.json")
        self.assertFalse((self.root / "dist").exists())

    def test_copy_store_hint_without_global_composer(self):
        tools = self.root / "local 'bin' & $data"
        tools.mkdir()
        exe = tools / self.exe.name
        shutil.copy2(self.exe, exe)
        for alias, command, explicit in (("absolute", str(exe), False),
                                         ("relative", "./" + str(exe.relative_to(self.root)), True),
                                         ("installed", exe.name, True)):
            with self.subTest(alias=alias):
                project = self.root.with_name(self.root.name + " 'shop' " + alias)
                self.call(exe, "init", "--project", alias, "--root", project,
                          "--from", ROOT / "composer/tests/testdata/minimal-theme")
                shared = self.report("source", "--root", project)["shared_data_sha256"]
                cfg = project / "composer.yaml"
                cfg.write_text(cfg.read_text().replace("    key:", f"    shared_data_sha256: {shared}\n    key:") +
                               "    gamma:\n        domain: example.myshopify.com\n")
                cwd = self.root if explicit else project
                env = {"PATH": str(tools if alias == "installed" else self.root)}
                if alias != "installed":
                    self.assertIsNone(shutil.which(exe.name, path=env["PATH"]))
                args = [command, "store", "init", "--store", "gamma"]
                if explicit:
                    args.extend(["--root", os.path.relpath(project, cwd)])
                output = subprocess.check_output(args, cwd=cwd, env=env, text=True, stderr=subprocess.PIPE)
                hint = output.split("核对后运行  ", 1)[1].splitlines()[0]
                self.assertFalse((project / "stores/gamma").exists())
                result = subprocess.run(["/bin/sh", "-ec", hint], cwd=cwd, env=env, text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertTrue((project / "stores/gamma/templates/index.json").is_file())
                self.assertFalse((self.root / "stores/gamma").exists())

    def check_stage_hint(self, args, plan, output):
        flags = [args[i][2:].upper() + "=" + str(args[i + 1]) for i in range(1, len(args), 2)]
        text = self.make(args[0], *flags)
        action = next(line.removeprefix("next_action  ") for line in text.splitlines()
                      if line.startswith("next_action  "))
        self.assertNotRegex(action, r"\\u003[ce]")
        self.assertEqual(action, self.report(*args)["next_action"])
        self.assertIn("plan.digest", action)
        self.assertIn(plan["digest"], action)
        hint = action.split("运行  ", 1)[1]
        target = output.with_name(output.name + " 'copy'")
        result = subprocess.run(["/bin/sh", "-ec", hint], cwd=self.root, text=True, capture_output=True,
                                env={"PATH": str(self.root), "out": str(target)})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((target / "composer.yaml").is_file())
        self.assertFalse((self.root / "CALLED").exists())

    def reject_plan_file(self, args, plan, output):
        report = self.root.with_name(self.root.name + "-plan.json")
        report.write_text(json.dumps(plan))
        result = self.call(self.exe, *args, "--execute", "--out", output, "--plan", report, "--json", reject=True)
        self.assertIn("plan.digest", result)
        self.assertIn('"code":"usage"', result)
        self.assertFalse(output.exists())

    def test_adopt_and_manual_import(self):
        vendor = self.root.with_name(self.root.name + "-vendor")
        shutil.copytree(ROOT / "composer/tests/testdata/minimal-theme", vendor)
        (vendor / "blocks").mkdir()
        (vendor / "blocks/note.liquid").write_text("Custom block")
        page = vendor / "templates/index.json"
        header = ("/*\n * ------------------------------------------------------------\n"
                  " * IMPORTANT: The contents of this file are auto-generated.\n"
                  " * ------------------------------------------------------------\n */\n")
        page.write_text(header + page.read_text())
        pristine = digest(vendor)

        # Build one known upstream sample in the disposable copy. Keep the
        # consumer's actual edits in test_demo and the conflict check below.
        (self.root / "overlays/sections").rename(vendor.with_name(vendor.name + "-custom"))
        (self.root / "stores").rename(vendor.with_name(vendor.name + "-stores"))
        sample = self.root / "stores/alpha/templates/index.json"
        sample.parent.mkdir(parents=True)
        data = json.loads((self.root / "theme/templates/index.json").read_text())
        data["sections"]["store_message"] = {"type": "store-message", "settings": {"message": "周末配送"}}
        data["order"].insert(0, "store_message")
        sample.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n")
        previous = digest(self.root)
        args = ("adopt", "--from", vendor)
        plan = self.report(*args)["plan"]
        self.assertIn("stores/alpha/templates/index.json", plan["removed_samples"])
        self.assertEqual(digest(self.root), previous)
        output = vendor.with_name(vendor.name+"-result")
        self.check_stage_hint(args, plan, output)
        self.reject_plan_file(args, plan, output)
        execute = (*args, "--plan", plan["digest"], "--execute", "--out", output)
        block = vendor / "blocks/note.liquid"
        block.write_text("Revised")
        self.assertIn("输入已变化", self.call(self.exe, *execute, reject=True))
        self.assertFalse(output.exists())
        block.write_text("Custom block")
        self.report(*execute)
        self.assertEqual(previous, digest(self.root))
        candidate = digest(output)
        self.call(self.exe, *execute, reject=True)
        self.assertEqual(candidate, digest(output))
        self.report("build", "--root", output, "--store", "beta")
        self.assertTrue((output / "dist/beta/blocks/note.liquid").is_file())
        self.assertFalse((output/"dist/beta/sections/store-message.liquid").exists())

        for name in ("theme", "stores"):
            (self.root/name).rename(vendor.with_name(vendor.name+"-old-"+Path(name).name))
        shutil.copytree(vendor, self.root / "theme")
        self.make("build", "STORE=beta", reject=True)
        self.make("store-init", "STORE=beta", reject=True)
        self.assertFalse((self.root/"stores/beta").exists())
        conf = self.root/"composer.yaml"
        digest_value = self.report("source")["shared_data_sha256"]
        self.assertEqual(digest_value, plan["shared_data_sha256"])
        conf.write_text(re.sub(r"shared_data_sha256: .+", "shared_data_sha256: "+digest_value, conf.read_text()))
        self.make("build", "STORE=beta")
        self.assertEqual(digest(output/"dist/beta"), digest(self.root/"dist/beta"))
        self.assertEqual(pristine, digest(vendor))
        self.assertEqual(pristine, digest(self.root/"theme"))
        self.make("demo", reject=True)
        folder = self.root/"theme/templates"
        (folder/"index.liquid").write_text("conflict")
        self.assertIn("conflict", self.make("build", "STORE=beta", reject=True))
        (folder/"index.liquid").unlink()
        (folder/"other").mkdir()
        (folder/"other/unknown.liquid").write_text("unknown")
        self.make("build","STORE=beta",reject=True)
        self.assertEqual(digest(output/"dist/beta"),digest(self.root/"dist/beta"))

    def test_new_store_and_reference_checks(self):
        config = self.root / "composer.yaml"
        with config.open("a") as f:
            f.write("  gamma:\n    domain: example.myshopify.com\n")
        folder = self.root / "stores/gamma"
        init = ("store", "init", "--store", "gamma")
        self.assertTrue(self.report(*init)["proposed_paths"])
        self.assertFalse(folder.exists())
        page = folder / "templates/index.json"
        page.parent.mkdir(parents=True)
        data = json.loads((self.root/"stores/alpha/templates/index.json").read_text())
        data["order"].append("dangling")
        page.write_text(json.dumps(data))
        self.assertIn("dangling", self.make("build", "STORE=gamma", reject=True))
        data["order"].pop()
        data["sections"]["store_message"]["settings"]["message"] = "Third"
        page.write_text(json.dumps(data))
        created = self.report(*init, "--execute")["created_paths"]
        self.assertIn("stores/gamma/config/settings_data.json", created)
        self.assertFalse(any("/locales/" in p or ".context." in p for p in created))
        self.assertEqual(self.report(*init, "--execute")["created_paths"], [])
        self.make("build", "STORE=gamma")
        self.assertIn("Third", (self.root/"dist/gamma/templates/index.json").read_text())
        self.assertEqual(self.report("explain","--store","gamma","--file","templates/index.json")["affected_stores"],["gamma"])
        self.make("demo",reject=True)

    def test_upgrade_conflict_and_deleted_files(self):
        vendor = self.root.with_name(self.root.name + "-new")
        shutil.copytree(self.root / "theme", vendor)
        (vendor / "assets/base.css").unlink()
        args = ("upgrade","--base",self.root/"theme","--from",vendor)
        plan = self.report(*args)["plan"]
        self.assertIn("assets/base.css", plan["deleted"])
        output = self.root.with_name(self.root.name + "-upgrade")
        self.check_stage_hint(args, plan, output)
        self.reject_plan_file(args, plan, output)
        self.report(*args, "--execute", "--out", output, "--plan", plan["digest"])
        self.assertFalse((output / "theme/assets/base.css").exists())
        empty = vendor.with_name(vendor.name + "-empty")
        empty.mkdir()
        self.call(self.exe,"upgrade","--base",empty,"--from",vendor,reject=True)
        (vendor/"sections/store-message.liquid").write_text("upstream")
        self.assertIn("overlays/sections/store-message.liquid", self.call(self.exe,*args,reject=True))
        page = self.root/"stores/alpha/templates/index.json"
        page.write_text(page.read_text()+"\n")
        before = digest(self.root)
        for incoming in (vendor, ROOT / "composer/tests/testdata/minimal-theme"):
            result = self.make("adopt", "FROM=" + str(incoming), reject=True)
            self.assertIn("stores/alpha/templates/index.json", result)
            self.assertEqual(digest(self.root), before)

    def test_custom_source_git_paths(self):
        vendor = self.root / "vendor-base"
        (self.root / "theme").rename(vendor)
        cfg = self.root / "composer.yaml"
        cfg.write_text(cfg.read_text().replace("source: theme", "source: vendor-base"))
        self.call("git", "init", "-q")
        self.call("git", "add", "vendor-base", "overlays", "stores", "composer.yaml")
        commit = ("git", "-c", "user.name=Tester", "-c", "user.email=test@example.test", "commit", "-qm")
        self.call(*commit, "test(theme): 保存自定义原版")
        new = self.root.with_name(self.root.name + "-upstream")
        shutil.copytree(vendor, new)
        (new / "assets/base.css").unlink()
        plan = self.report("upgrade", "--base", "HEAD", "--from", new)["plan"]
        self.assertEqual(plan["deleted"], ["assets/base.css"])
        name = "sections/header.liquid"
        patched = self.root / "overlays" / name
        patched.write_bytes((vendor/name).read_bytes() + b"\n<!-- change -->")
        self.call("git", "add", "overlays")
        self.call(*commit, "test(theme): 保存定制")
        change = self.report("patch", "prepare", "--store", "alpha", "--file", name)["changes"][0]
        self.assertEqual(change["oldVendor"]["locator"]["treePath"], "vendor-base/" + name)

    def test_patch_anchors_require_committed_content(self):
        self.make("build","STORE=alpha")
        official = digest(self.root/"dist/alpha")
        name = "sections/header.liquid"
        patched = self.root/"overlays"/name
        patched.write_bytes((self.root/"theme"/name).read_bytes()+b"\n<!-- overlay -->")
        self.make("build","STORE=alpha",reject=True)
        args = ("patch","prepare","--store","alpha","--file",name)
        self.call(self.exe,*args,reject=True)
        self.call("git","init","-q")
        self.call("git","add","theme","overlays","stores","composer.yaml")
        self.call("git","-c","user.name=Tester","-c","user.email=test@example.test","commit","-qm","test(theme): 保存定制原件")
        report = self.report(*args)
        self.assertFalse(report["approved"])
        self.assertTrue(report["diff_command"].startswith("git diff --no-ext-diff "))
        patched.write_text("drift")
        self.call(self.exe,*args,reject=True)
        self.assertEqual(official, digest(self.root/"dist/alpha"))

    def test_preflight_scope_and_instances(self):
        cwd = self.root
        other = self.root.with_name(self.root.name + "-parallel")
        shutil.copytree(cwd,other)
        report = self.report("dev","preflight","--store","alpha")
        peer = self.report("dev","preflight","--store","alpha","--root",other)
        self.assertNotEqual(report["context"],peer["context"])
        self.assertFalse(report["remote_verified"] or peer["remote_write"])
        self.assertEqual(report["theme"],"storefront")
        page = self.report("explain","--store","alpha","--file","templates/index.json")
        self.assertEqual(page["instances"]["store_message"]["type"],"store-message")
        self.assertNotIn("settings", page["instances"]["store_message"])
        self.assertTrue(page["instances"]["cover"]["blocks"])
        self.assertEqual(page["affected_stores"],["alpha"])
        self.assertFalse((other/"dist").exists())

    def test_preflight_shows_local_command_without_starting_dev(self):
        cfg = self.root / "composer.yaml"
        cfg.write_text(cfg.read_text().replace("example.myshopify.com", "alpha.myshopify.com", 1))
        local = "./.composer/bin/" + self.exe.name
        (self.root / ".composer/bin").mkdir(parents=True)
        shutil.copy2(self.exe, self.root / local)
        text = self.call("make", "dev", "STORE=alpha", "COMPOSER=" + local)
        action = next(line.removeprefix("next_action  ") for line in text.splitlines()
                      if line.startswith("next_action  "))
        report = json.loads(self.call(local, "dev", "preflight", "--store", "alpha", "--json"))
        self.assertEqual(action, report["next_action"])
        self.assertFalse(report["remote_verified"] or report["remote_write"])
        self.assertIn("授权", action)
        self.assertEqual(shlex.split(action.split("运行  ", 1)[1]),
                         [local, "dev", "--store", "alpha", "--context", report["context"], "--execute"])
        report = self.report("dev", "preflight", "--store", "alpha", "--context", "review", "--root", self.root)
        self.assertEqual(shlex.split(report["next_action"].split("运行  ", 1)[1]),
                         [str(self.exe), "dev", "--store", "alpha", "--context", "review",
                          "--execute", "--root", str(self.root.resolve())])

    def test_local_only(self):
        before = digest(self.root/"stores")
        self.assertIn("remote_write",self.make("dev","STORE=alpha"))
        self.assertIn("stores/alpha/templates/index.json",self.make("explain","STORE=alpha","FILE=templates/index.json"))
        self.make("store-init","STORE=beta")
        self.call(self.exe,"dev","--store","alpha","--execute",reject=True)
        self.assertEqual(before,digest(self.root/"stores"))
        self.make("dev",reject=True)
        self.assertFalse((self.root / "dist").exists())


if __name__ == "__main__":
    unittest.main()
