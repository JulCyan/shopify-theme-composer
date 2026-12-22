"""用真实本机 Theme Check 和本地远端替身验收独立 v2 消费者。"""
import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

REPO = Path(__file__).resolve().parents[2]
PINS = {"v16.0.0": "bc39a7d2024f1e5c14c42f855bd3552b4913e204"}
THEME_DIRS = ("assets", "blocks", "config", "layout", "locales", "sections", "snippets", "templates")
POLICY = b"extends:\n  - theme-check:recommended\n"
RATCHET = "frozen-deploy-changed-file-ratchet-v1"
BAD = b"{% render 'composer_missing_fixture' %}\n"
FIXED = b"{% comment %}Neutral Theme Check acceptance fixture.{% endcomment %}\n"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def manifest(root):
    assert not root.is_symlink(), f"symbolic input root: {root}"
    result = {}
    for path in sorted(root.rglob("*")):
        assert not path.is_symlink(), f"symbolic link is not an acceptance input: {path}"
        if path.is_file():
            assert path.name != ".env" and not path.name.startswith(".env."), "environment files are not acceptance inputs"
            body = path.read_bytes()
            result[path.relative_to(root).as_posix()] = {
                "bytes": len(body), "mode": stat.S_IMODE(path.stat().st_mode), "sha256": sha(body)}
    return result


def save_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")


def run(argv, cwd, env, directory, label):
    result = subprocess.run([str(a) for a in argv], cwd=cwd, env=env, capture_output=True)
    (directory / (label + ".stdout")).write_bytes(result.stdout)
    (directory / (label + ".stderr")).write_bytes(result.stderr)
    return result


def checked(argv, cwd, env):
    return subprocess.run([str(a) for a in argv], cwd=cwd, env=env,
                          capture_output=True, text=True, check=True).stdout.strip()


def findings(body, root):
    report = json.loads(body)
    assert isinstance(report, list), "official CLI JSON must be the Theme Check file array"
    result = []
    seen = set()
    for row in report:
        path = Path(row["path"])
        name = (path.relative_to(root) if path.is_absolute() else path).as_posix()
        assert name not in seen and ".." not in Path(name).parts
        seen.add(name)
        counts = Counter()
        for value in row["offenses"]:
            offense = dict(value, path=name)
            assert offense["severity"] in ("error", "warning", "info")
            counts[offense["severity"]] += 1
            result.append(offense)
        for severity in ("error", "warning", "info"):
            assert counts[severity] == row[severity + "Count"], "CLI wire counter mismatch"
    return sorted(result, key=lambda item: json.dumps(item, sort_keys=True))


def counts(rows):
    tally = Counter(item["severity"] for item in rows)
    return {key: tally[key] for key in ("error", "warning", "info")}


def native_check(theme, cli, cwd, env, evidence, label, policy):
    result = run([cli, "theme", "check", "--path", theme, "--config", policy,
                  "--output", "json", "--fail-level", "error", "--no-input", "--no-color"],
                 cwd, env, evidence, label)
    (evidence / (label + ".json")).write_bytes(result.stdout)
    rows = findings(result.stdout, theme)
    tally = counts(rows)
    assert result.returncode == (1 if tally["error"] else 0)
    return {"exit": result.returncode, "counts": tally,
            "checks": dict(sorted(Counter(item["check"] + "/" + item["severity"] for item in rows).items())),
            "findings_sha256": sha(json.dumps(rows, sort_keys=True).encode())}


# Text output inherits Composer's PTY; JSON bytes are saved and forwarded unchanged.
# A separate allowlist makes it impossible to route remote commands to the real CLI.
SHIM = r'''import hashlib, json, os, pathlib, subprocess, sys
args = sys.argv[1:]
real = os.environ["OFFLINE_SHOPIFY"]
if args == ["version"]:
    os.execv(real, [real, *args])
operation = pathlib.Path(os.environ["CHECK_OPERATION"])
def record(row):
    with (operation / "calls.jsonl").open("a") as file:
        file.write(json.dumps(row) + "\n")
if args[:2] == ["theme", "check"]:
    mode = args[args.index("--output") + 1]
    root = pathlib.Path(args[args.index("--path") + 1])
    config = pathlib.Path(args[args.index("--config") + 1])
    label = "candidate" if "candidate-" in str(root) else "baseline" if "baseline-" in str(root) else "unknown"
    row = {"mode": mode, "role": label, "theme_root": str(root), "config_sha256": hashlib.sha256(config.read_bytes()).hexdigest()}
    if mode == "json":
        result = subprocess.run([real, *args], capture_output=True)
        raw = operation / (label + ".json")
        assert not raw.exists(), "duplicate JSON check in one operation"
        raw.write_bytes(result.stdout)
        (operation / (label + ".stderr")).write_bytes(result.stderr)
        sys.stdout.buffer.write(result.stdout)
        sys.stderr.buffer.write(result.stderr)
        row["raw_sha256"] = hashlib.sha256(result.stdout).hexdigest()
    elif mode == "text":
        result = subprocess.run([real, *args])
    else:
        raise SystemExit("unsupported local check output")
    row["exit"] = result.returncode
    record(row)
    raise SystemExit(result.returncode)
if len(args) >= 2 and args[0] == "theme" and args[1] in ("list", "push", "info", "pull"):
    assert "--store" in args and args[args.index("--store") + 1] == "example.myshopify.com", "non-synthetic remote target rejected"
    with (operation / "actions.jsonl").open("a") as file:
        file.write(json.dumps({"action": args[1]}) + "\n")
    fake = os.environ["FAKE_SHOPIFY"]
    os.execv(fake, [fake, *args])
raise SystemExit("command is outside local acceptance allowlist")
'''


def install_adapter(scratch, shopify, env, domain):
    bindir = scratch / "bin"
    bindir.mkdir()
    fake = scratch / "fake-shopify"
    shutil.copyfile(REPO / "tests/e2e/testdata/shopify", fake)
    fake.chmod(0o755)
    shim = bindir / "shopify"
    shim.write_text("#!" + sys.executable + "\n" + SHIM.replace("example.myshopify.com", domain))
    shim.chmod(0o755)
    return {**env, "PATH": str(bindir) + os.pathsep + env["PATH"], "OFFLINE_SHOPIFY": str(shopify),
            "FAKE_SHOPIFY": str(fake)}, shim, fake


def seed(state, source):
    tree = state / "101/tree"
    tree.mkdir(parents=True)
    (state / "101/name").write_text("acceptance-draft\n")
    (state / "101/role").write_text("unpublished\n")
    if source is not None:
        shutil.copytree(source, tree, dirs_exist_ok=True)
    return tree


def operation(binary, root, scratch, env, label, command, baseline=None, create=False):
    directory = scratch / label
    directory.mkdir()
    state = directory / "fake-state"
    state.mkdir()
    if not create:
        seed(state, baseline)
    selected = {**env, "CHECK_OPERATION": str(directory), "COMPOSER_FAKE_STATE": str(state)}
    result = run([binary, "--json", "--root", root, *command], scratch, selected, directory, "composer")
    event = json.loads(result.stdout)
    calls_file = directory / "calls.jsonl"
    calls = [json.loads(line) for line in calls_file.read_text().splitlines()] if calls_file.exists() else []
    actions_file = directory / "actions.jsonl"
    actions = [json.loads(line)["action"] for line in actions_file.read_text().splitlines()] if actions_file.exists() else []
    return result.returncode, event, calls, actions, directory


def verify_quality(quality, calls, directory, candidate, baseline, config, shim):
    assert quality and quality["schema_version"] == 2 and quality["policy"] == RATCHET
    assert quality["config_sha256"] == sha(config)
    assert quality["tool"]["executable_path"] == str(shim)
    assert quality["tool"]["executable_sha256"] == sha(shim.read_bytes())
    assert quality["tool"]["version"]
    roles = ["candidate"] + (["baseline"] if baseline else [])
    assert [(item["role"], item["mode"]) for item in calls] == [(role, mode) for role in roles for mode in ("text", "json")]
    for role, tree in (("candidate", candidate), ("baseline", baseline)):
        snapshot = quality[role]
        expected = {name: item["sha256"] for name, item in manifest(tree).items()} if tree else {}
        assert (snapshot["FileHashes"] or {}) == expected, f"{role} file identity mismatch"
        assert len(snapshot["RootSHA256"]) == 64
        tally = {}
        snapshot_rows = []
        for severity, field in (("error", "Errors"), ("warning", "Warnings"), ("info", "Infos")):
            entries = [entry for values in (snapshot[field] or {}).values() for entry in values]
            tally[severity] = len(entries)
            snapshot_rows.extend(entries)
            assert quality["ratchet"][role + "_" + severity + "s"] == len(entries)
        if tree:
            assert quality[role + "_inspected_files"] > 0
            json_call = next(item for item in calls if item["role"] == role and item["mode"] == "json")
            raw = (directory / (role + ".json")).read_bytes()
            assert quality[role + "_json_sha256"] == sha(raw) == json_call["raw_sha256"]
            raw_rows = findings(raw, Path(json_call["theme_root"]))
            assert raw_rows == sorted(snapshot_rows, key=lambda item: json.dumps(item, sort_keys=True))
            assert all(item["exit"] == (1 if tally["error"] else 0) and item["config_sha256"] == sha(config)
                       for item in calls if item["role"] == role)
        else:
            assert quality[role + "_inspected_files"] == 0 and tally == {"error": 0, "warning": 0, "info": 0}
            assert quality[role + "_json_sha256"] == quality[role + "_text_sha256"] == sha(b"")
        assert quality["ratchet"][role + "_root_sha256"] == snapshot["RootSHA256"]
    save_json(directory / "theme-check-evidence.json", quality)
    return {"schema_version": quality["schema_version"], "policy": quality["policy"],
            "candidate_inspected_files": quality["candidate_inspected_files"],
            "baseline_inspected_files": quality["baseline_inspected_files"],
            "check_calls": [{key: item[key] for key in ("role", "mode", "exit")} for item in calls],
            "ratchet": quality["ratchet"]}


def suite(binary, shopify, checkout, scratch, env, config=None):
    scratch.mkdir()
    root = scratch / "consumer"
    domain = "composer-themecheck-" + sha(str(scratch).encode())[:16] + ".myshopify.com"
    for label, command in (("init", ["init", "--from", checkout]), ("check", ["check"]), ("build", ["build"])):
        result = run([binary, "--json", "--root", root, *command], scratch, env, scratch, label)
        assert result.returncode == 0, result.stderr.decode() + result.stdout.decode()
        if label == "init":
            config_path = root / "composer.yaml"
            body = config_path.read_text()
            assert body.count("domain: example.myshopify.com") == 1
            config_path.write_text(body.replace("domain: example.myshopify.com", "domain: " + domain))
    artifact = root / "dist/alpha"
    original = scratch / "theme-input"
    original.mkdir()
    for folder in THEME_DIRS:
        if (checkout / folder).exists():
            manifest(checkout / folder)
            shutil.copytree(checkout / folder, original / folder)
    assert manifest(original) == manifest(artifact), "composition changed source bytes, paths or modes"
    policy = root / "acceptance-theme-check.yml"
    policy.write_bytes(config if config is not None else POLICY)
    policy_bytes = policy.read_bytes()
    source_check = native_check(original, shopify, scratch, env, scratch, "native-input", policy)
    artifact_check = native_check(artifact, shopify, scratch, env, scratch, "native-artifact", policy)
    assert source_check == artifact_check, "composed Theme Check offenses differ from identical input"
    adapter_env, shim, fake = install_adapter(scratch, shopify, env, domain)
    selected = ["--theme-check-config", policy.name] if config is not None else []
    command = ["deploy", "plan", "--mode", "direct", "--theme", "101", *selected]
    results = {}

    code, event, calls, actions, directory = operation(binary, root, scratch, adapter_env, "create-empty-baseline",
        ["target", "create", "--role", "unpublished", "--name", "acceptance-draft", "--execute", *selected], create=True)
    assert [(item["role"], item["mode"]) for item in calls] == [("candidate", "text"), ("candidate", "json")]
    expected_success = artifact_check["counts"]["error"] == 0
    assert (code == 0) == expected_success and actions.count("push") == int(expected_success), event
    if expected_success:
        assert event["readback_verified"] and event["publish"] is False
        evidence_files = list(root.rglob("theme-check.json"))
        assert len(evidence_files) == 1
        quality = json.loads(evidence_files[0].read_bytes())
        results["create-empty-baseline"] = verify_quality(quality, calls, directory, artifact, None, policy_bytes, shim)
        assert manifest(directory / "fake-state/101/tree") == manifest(artifact)
    else:
        assert not (directory / "fake-state/101").exists()
        rows = findings((directory / "candidate.json").read_bytes(), Path(calls[-1]["theme_root"]))
        assert counts(rows) == artifact_check["counts"]
        results["create-empty-baseline"] = {"rejected": True, "counts": counts(rows), "check_calls": calls}

    def plan(label, baseline, passed, extra=()):
        candidate = scratch / (label + "-candidate")
        shutil.copytree(root / "theme", candidate)
        code, event, calls, actions, directory = operation(binary, root, scratch, adapter_env, label,
                                                           [*command, *extra], baseline=baseline)
        quality = event.get("theme_check")
        assert quality, f"missing frozen evidence: {event}"
        observed = verify_quality(quality, calls, directory, candidate, baseline, policy_bytes, shim)
        assert (code == 0) == bool(event.get("plan")) == quality["ratchet"]["passed"] == passed, event
        assert "push" not in actions and event.get("publish") is False
        observed.update({"exit": code, "plan_created": bool(event.get("plan")), "fake_actions": actions})
        results[label] = observed
        return quality

    unchanged = plan("unchanged-original", original, True)
    assert {severity: unchanged["ratchet"]["candidate_" + severity + "s"] for severity in ("error", "warning", "info")} == source_check["counts"]
    old_path = "snippets/composer-existing-error.liquid"
    new_path = "snippets/composer-new-error.liquid"
    (root / "theme/snippets").mkdir(exist_ok=True)
    (root / "theme" / old_path).write_bytes(BAD)
    empty = plan("new-error-empty-baseline", None, False)
    assert empty["ratchet"]["candidate_errors"] > 0 and empty["ratchet"]["baseline_errors"] == 0
    old = scratch / "inherited-error-baseline"
    shutil.copytree(root / "theme", old)
    inherited = plan("unchanged-inherited-error", old, True)
    assert inherited["ratchet"]["candidate_errors"] == inherited["ratchet"]["baseline_errors"] > 0
    (root / "theme" / old_path).write_bytes(FIXED)
    (root / "theme" / new_path).write_bytes(BAD)
    replacement = plan("same-count-new-error", old, False, ("--take-local", old_path))
    assert replacement["ratchet"]["candidate_errors"] == replacement["ratchet"]["baseline_errors"]
    assert any(item["path"] == new_path for item in replacement["ratchet"]["blocking_errors"])
    (root / "theme" / new_path).write_bytes(FIXED)
    fixed = plan("fixed-new-error", old, True, ("--take-local", old_path))
    assert fixed["ratchet"]["candidate_errors"] < fixed["ratchet"]["baseline_errors"]
    return {"fake_domain": domain, "native": source_check, "files": len(manifest(original)), "input_manifest_sha256": sha(json.dumps(manifest(original), sort_keys=True).encode()),
            "config_sha256": sha(policy_bytes), "fake_adapter_sha256": sha(fake.read_bytes()),
            "shim_sha256": sha(shim.read_bytes()), "cases": results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("checkout", type=Path)
    parser.add_argument("--tag", choices=[*PINS, "minimal"], required=True)
    parser.add_argument("--shopify", required=True, type=Path)
    parser.add_argument("--adopt-upstream-policy", action="store_true", help="另外验收上游现有 .theme-check.yml 的显式策略")
    parser.add_argument("--evidence-dir", type=Path, help="/tmp 下尚不存在的目录；省略则自动创建并保留")
    args = parser.parse_args()
    binary, checkout, shopify = (path.resolve(strict=True) for path in (args.binary, args.checkout, args.shopify))
    if args.evidence_dir:
        evidence = args.evidence_dir.absolute()
        # macOS /tmp itself is an OS-owned symlink; resolve this parent, never overwrite an existing directory.
        evidence = evidence.parent.resolve(strict=True) / evidence.name
        if not evidence.is_relative_to(Path("/tmp").resolve()):
            parser.error("raw acceptance evidence must stay under /tmp")
        evidence.mkdir()
    else:
        evidence = Path(tempfile.mkdtemp(prefix="composer-themecheck-consumer-")).resolve()
    env = {**os.environ, "SHOPIFY_CLI_NO_ANALYTICS": "1", "NO_COLOR": "1",
           "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    # No HOME replacement, login, credentials read, remote Git operation or real Shopify write.
    for key in ("COMPOSER_FAKE_STORES", "COMPOSER_FAKE_STATE", "CHECK_OPERATION"):
        env.pop(key, None)
    cli_identity = {"path": str(shopify), "sha256": sha(shopify.read_bytes()), "version": checked([shopify, "version"], evidence, env)}
    if args.tag == "minimal":
        assert checkout == (REPO / "tests/testdata/minimal-theme").resolve(), "minimal input must be the neutral fixture"
        source = {"kind": "neutral-minimal", "theme_manifest_sha256": sha(json.dumps(manifest(checkout), sort_keys=True).encode())}
    else:
        revision = checked(["git", "rev-parse", "HEAD"], checkout, env)
        assert revision == PINS[args.tag] == checked(["git", "rev-parse", args.tag + "^{commit}"], checkout, env)
        assert not checked(["git", "status", "--porcelain"], checkout, env), "pinned checkout must be clean"
        assert (checkout / "LICENSE.md").is_file()
        source = {"kind": "official-dawn", "tag": args.tag, "revision": revision,
                  "license_sha256": sha((checkout / "LICENSE.md").read_bytes())}
    summary = {"schema": 2, "status": "running", "source": source, "official_cli": cli_identity,
               "binary": {"path": str(binary), "sha256": sha(binary.read_bytes()),
                          "reported_version": json.loads(checked([binary, "version", "--json"], evidence, env))},
               "remote": "local fake adapter only", "real_shopify_writes": 0, "publish": False, "evidence_directory": str(evidence)}
    save_json(evidence / "summary.json", summary)
    try:
        summary["recommended"] = suite(binary, shopify, checkout, evidence / "recommended", env)
        if args.adopt_upstream_policy:
            policy = checkout / ".theme-check.yml"
            assert policy.is_file() and not policy.is_symlink()
            summary["explicit_upstream"] = suite(binary, shopify, checkout, evidence / "explicit-upstream", env, policy.read_bytes())
        assert sha(shopify.read_bytes()) == cli_identity["sha256"]
        assert checked([shopify, "version"], evidence, env) == cli_identity["version"]
        assert sha(binary.read_bytes()) == summary["binary"]["sha256"]
        summary["status"] = "passed"
    except BaseException as error:
        summary["status"] = "failed"
        summary["failure"] = str(error)
        raise
    finally:
        save_json(evidence / "summary.json", summary)
        print(json.dumps(summary, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
