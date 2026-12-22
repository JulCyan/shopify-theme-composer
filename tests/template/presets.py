"""Exercise Spec Kit's native installer, resolver, generator and update in clean projects."""
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

ASSETS = Path(__file__).resolve().parents[2] / "integrations/spec-kit"
UV = ["uv", "tool", "run", "--isolated", "--no-env-file", "--from", "specify-cli==1.4.7", "specify"]
PYTHON = ["uv", "run", "--isolated", "--no-env-file", "--with", "specify-cli==1.4.7", "python"]


def run(cwd, args):
    return subprocess.run(args, cwd=cwd, check=True, stdout=subprocess.PIPE, text=True).stdout


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_consumer(scratch, layered):
    name = "layered" if layered else "generic"
    root = scratch / name
    run(scratch, UV + ["init", name, "--integration", "codex", "--integration-options=--skills",
                       "--script", "py", "--ignore-agent-tools", "--non-interactive"])
    protected = [root / s for s in (".specify/memory/constitution.md", "docs/standards/index.md",
                 "specs/accepted/plan.md", ".specify/templates/overrides/custom-template.md",
                 ".agents/skills/local-manual/SKILL.md")]
    for path in protected:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("本项目已采用的规则和记录。\n")
    preserved = {p: sha(p) for p in protected}
    packages = [("general", "20")] + ([("shopify", "10")] if layered else [])
    # Keep the original managed files. Only generated command projections from
    # the selected presets may differ ahead of a native integration upgrade.
    skills = root / ".agents/skills"
    commands = ["specify","plan","tasks","analyze","implement","converge"]
    managed = {skills / f"speckit-{command}/SKILL.md" for command in commands}
    original_headings = {p: [line for line in p.read_text().splitlines() if line.startswith("## ")] for p in managed}
    for package, priority in packages:
        run(root, UV + ["preset", "add", "--dev", str(ASSETS / package), "--priority", priority])
    scripts = root / ".specify/scripts/python"
    for phase in ["installed", "updated"]:
        for artifact in ["plan-template", "speckit.implement"]:
            resolved = run(root, UV + ["preset", "resolve", artifact])
            assert "composer-general" in resolved, resolved
        content = json.loads(run(root, PYTHON + [str(scripts / "resolve_template.py"), "plan-template", "--json"]))["TEMPLATE_CONTENT"]
        assert "Standards References" in content and "Implementation Plan" in content
        assert ("主题交付边界" in content) == layered
        skill = skills / "speckit-implement/SKILL.md"
        generated = skill.read_text()
        assert "当前阶段的上下文" in generated and "Pre-Execution Checks" in generated
        assert ("主题上下文" in generated) == layered
        for path in managed:
            projection = path.read_text()
            assert projection.count("## 当前阶段的上下文") == 1
            assert projection.count("## 主题上下文") == int(layered)
            assert all(heading in projection for heading in original_headings[path])
            assert ("修订验证" in projection) == (phase == "updated")
        # Reject any unrelated changes to managed output before reconciling.
        status = json.loads(run(root, UV + ["integration", "status", "--json"]))
        for result in status["manifests"].values():
            assert not result["missing_files"] and not result["invalid_files"]
            for file in result["modified_files"]:
                changed = root / file
                assert changed in managed, file
                assert "当前阶段的上下文" in changed.read_text()
        if status["modified_managed_files"]:
            run(root, UV + ["integration", "upgrade", "codex", "--integration-options=--skills", "--force"])
        after = json.loads(run(root, UV + ["integration", "status", "--json"]))
        assert after["status"] == "ok" and after["modified_managed_files"] == 0, after
        assert skill.read_text() == generated
        assert {p: sha(p) for p in protected} == preserved
        if phase == "installed":
            run(root, PYTHON + [str(scripts / "create_new_feature.py"), "--json", "--timestamp", "--short-name", "acceptance", "Verify a local change"])
            info = json.loads(run(root, PYTHON + [str(scripts / "setup_plan.py"), "--json"]))
            assert ("主题交付边界" in Path(info["IMPL_PLAN"]).read_text()) == layered
            # A project-owned override shadows a matching preset template.
            # Keep a different override active across update so the plan
            # generator and both template contributions can still be exercised.
            override = root / ".specify/templates/overrides/tasks-template.md"
            override.write_text("已采用的项目任务模板\n")
            protected.append(override)
            preserved[override] = sha(override)
            for package, priority in packages:
                candidate = scratch / (name + "-" + package)
                shutil.copytree(ASSETS / package, candidate)
                manifest = candidate / "preset.yml"
                manifest.write_text(manifest.read_text().replace('version: "1.0.0"', 'version: "1.0.1"'))
                if package == "general":
                    with (candidate / "commands/context.md").open("a") as f:
                        f.write("\n修订验证\n")
                run(root, UV + ["preset", "update", "composer-" + package, "--dev", str(candidate), "--priority", priority])
    tasks = json.loads(run(root, PYTHON + [str(scripts / "resolve_template.py"), "tasks-template", "--json"]))
    assert tasks["TEMPLATE_CONTENT"].strip() == "已采用的项目任务模板"
    print(name, "install, generated body, resolver, upgrade, protected files: OK", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="composer-spec-kit-") as tmp:
        for layered in (False, True):
            check_consumer(Path(tmp), layered)
