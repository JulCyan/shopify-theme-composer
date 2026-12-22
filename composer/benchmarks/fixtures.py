"""Versioned, neutral benchmark inputs; this module never contacts Shopify."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOTS = {"assets", "blocks", "config", "layout", "locales", "sections", "snippets", "templates"}
FIXTURE_VERSION = 2
HISTORY_DEPTHS = (0, 100, 1000)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def json_bytes(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def put(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    path.chmod(0o644)


def git(root, env, *args, data=None):
    result = subprocess.run(["git", *map(str, args)], cwd=root, env=env, input=data,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120)
    if result.returncode:
        raise RuntimeError(f"fixture git {args[0]} failed: {result.stderr.decode(errors='replace')}")
    return result.stdout


def payloads(scale="small", theme_input=None):
    if theme_input is not None:
        root = Path(theme_input).absolute()
        if root.is_symlink() or not root.is_dir():
            raise ValueError("theme input must be a regular directory")
        files = {}
        for family in sorted(ROOTS):
            directory = root / family
            if not directory.exists():
                continue
            for path in sorted([directory, *directory.rglob("*")]):
                if path.is_symlink() or not (path.is_dir() or path.is_file()):
                    raise ValueError("theme input contains an unsafe filesystem object")
                if path.is_file():
                    relative = path.relative_to(root)
                    if any(part.startswith(".") for part in relative.parts) or path.suffix.lower() in {".pem", ".key", ".p12", ".pfx"}:
                        raise ValueError("theme input contains a protected file name")
                    files[relative.as_posix()] = path.read_bytes()
        if not {"layout/theme.liquid", "config/settings_schema.json"} <= files.keys():
            raise ValueError("theme input must include layout and theme identity")
        return files
    count, templates, repeats = (800, 200, 1456) if scale == "large" else (64, 16, 256)
    files = {f"assets/file-{i:03}.txt": f"theme{i:03}\n".encode() * repeats for i in range(count)}
    files.update({f"templates/page.{i}.json": b'{"sections":{},"order":[]}' for i in range(templates)})
    files["layout/theme.liquid"] = b"<!doctype html><html><head>{{ content_for_header }}</head><body>{{ content_for_layout }}</body></html>\n"
    files["config/settings_schema.json"] = b'[{"name":"theme_info","theme_name":"Neutral Benchmark","theme_author":"Example","theme_version":"1.0.0"}]\n'
    files["config/settings_data.json"] = b'{"current":{}}\n'
    return files


def inventory(files):
    # Harness identity, deliberately independent of either product's hash format.
    rows = [{"path": name, "mode": "100644", "bytes": len(body), "sha256": digest(body)}
            for name, body in sorted(files.items())]
    return {"sha256": digest(json_bytes(rows)), "files": len(rows),
            "bytes": sum(len(body) for body in files.values()), "entries": rows}


def history(root, env, depth, files):
    """Identical linear receiver histories, not invented governed artifact lineage."""
    receiver = root / "receiver.git"
    git(root, env, "init", "--quiet", "--bare", receiver)
    if depth == 0:
        return receiver, ""
    anchor = next(name for name in sorted(files) if name.startswith("assets/"))
    stream = bytearray()
    for i in range(1, depth + 1):
        message = f"fixture history {i}\n".encode()
        stream.extend(f"commit refs/heads/artifact\nmark :{i}\ncommitter Benchmark <bench@example.com> {1000000000+i} +0000\ndata {len(message)}\n".encode())
        stream.extend(message)
        if i > 1:
            stream.extend(f"from :{i-1}\n".encode())
        changes = files if i == 1 else {anchor: files[anchor]}
        for name, body in sorted(changes.items()):
            if name == anchor and i < depth:
                body += f"\nbenchmark-history-{i}\n".encode()
            stream.extend(f"M 100644 inline {name}\ndata {len(body)}\n".encode() + body + b"\n")
        stream.extend(b"\n")
    git(receiver, env, "fast-import", "--quiet", data=stream)
    return receiver, git(receiver, env, "rev-parse", "refs/heads/artifact").decode().strip()


def add_rules(source, env, model, files, count, vendor_commit):
    names = [n for n in sorted(files) if n.startswith("assets/") and Path(n).suffix in {".js", ".css", ".txt"}]
    if count > len(names):
        raise ValueError(f"input has only {len(names)} eligible assets for {count} rules")
    expected, patches, hashes = dict(files), [], {}
    proof_path = "reviews/benchmark/validation.json"
    proof = json_bytes({"status": "pass", "scope": "synthetic-fixture-only"})
    if model == "v2" and count:
        put(source / proof_path, proof)
    for i, name in enumerate(names[:count]):
        identity = f"bench-rule-{i:03}"
        body = files[name] + f"\n/* composer-patch:{identity}:begin */\n/* neutral benchmark */\n/* composer-patch:{identity}:end */\n".encode()
        put(source / "overlays" / name, body)
        expected[name], hashes[name] = body, digest(files[name])
        if model == "v1":
            continue
        oid = git(source, env, "hash-object", "-w", "overlays/" + name).decode().strip()
        locator = {"kind": "git-blob", "objectId": oid}
        review = {"schemaVersion": 2, "patchId": identity, "result": "approved",
                  "reviewedVendorHashes": {name: digest(files[name])},
                  "reviewedPayloadLocators": {name: locator}, "reviewedPayloadHashes": {name: digest(body)},
                  "validations": [{"kind": "test", "evidence": {"path": proof_path, "sha256": digest(proof)}, "result": "pass"}],
                  "reviewer": "neutral benchmark fixture", "reviewedAt": "2026-01-01T00:00:00Z"}
        review_path = f"reviews/benchmark/{identity}.json"
        review_body = json_bytes(review)
        put(source / review_path, review_body)
        patches.append({"id": identity, "declaredState": "active", "placement": "overlay-replacement",
                        "scope": {"stores": [], "allStores": True}, "reason": "measure governed rule evaluation",
                        "risk": "low", "exitCondition": "discard synthetic benchmark fixture",
                        "changes": [{"path": name,
                                     "oldVendor": {"locator": {"kind": "git-object", "revision": vendor_commit, "treePath": "src/" + name}, "sha256": digest(files[name])},
                                     "currentPatched": {"locator": locator, "sha256": digest(body)}}],
                        "validationEvidence": [{"path": review_path, "sha256": digest(review_body)}]})
    if model == "v2":
        put(source / "overlays/manifest.json", json_bytes({"version": 2, "id": "benchmark-overlays", "includeMode": "all",
                                                          "includes": [], "excludes": [], "stores": [], "allStores": True}))
        put(source / "overlays/patches.json", json_bytes({"version": 2, "patches": patches}))
    return expected, hashes


def setup(root, model, depth, rules, files):
    if model not in {"v1", "v2"} or depth not in HISTORY_DEPTHS or rules < 0:
        raise ValueError("unsupported fixture model, history depth, or rule count")
    root = Path(root).resolve()
    root.mkdir(parents=True, exist_ok=False)
    source, localbin, state = root / "project", root / "bin", root / "state"
    source.mkdir(); localbin.mkdir(); state.mkdir()
    fake = Path(__file__).with_name("fake_shopify.py")
    shim = localbin / "shopify"
    # Absolute interpreter and a frozen copy: no real Shopify fallback is possible.
    shim.write_bytes(f"#!{sys.executable}\n".encode() + fake.read_bytes())
    shim.chmod(0o755)
    git_exe = shutil.which("git")
    if not git_exe:
        raise ValueError("git is required")
    (localbin / "git").symlink_to(Path(git_exe).resolve())
    user_dir = root / "user"
    user_dir.mkdir(mode=0o700)
    env = {"HOME": str(user_dir), "PATH": str(localbin) + os.pathsep + os.defpath, "LC_ALL": "C", "LANG": "C",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
           "GIT_TERMINAL_PROMPT": "0", "GIT_ALLOW_PROTOCOL": "file",
           "XDG_CACHE_HOME": str(root / "cache"), "TMPDIR": str(root / "tmp"),
           "COMPOSER_BENCH_STATE": str(state),
           "GIT_AUTHOR_DATE": "1000000000 +0000", "GIT_COMMITTER_DATE": "1000000000 +0000"}
    (root / "tmp").mkdir()
    for name, body in files.items():
        put(source / "src" / name, body)
    for args in [("init", "--quiet", "-b", "source"), ("config", "user.name", "Benchmark"),
                 ("config", "user.email", "bench@example.com"), ("add", "src"), ("commit", "--quiet", "-m", "fixture vendor")]:
        git(source, env, *args)
    vendor_commit = git(source, env, "rev-parse", "HEAD").decode().strip()
    expected, hashes = add_rules(source, env, model, files, rules, vendor_commit)
    config = f"version: {1 if model == 'v1' else 2}\nproject: benchmark\nsource: src\n"
    if model == "v2":
        config += "theme:\n  key: default\n  root: .\n"
    elif rules:
        config += "overlays:\n  - overlays\npatches:\n"
        config += "".join(f"  {name}: {sha}\n" for name, sha in sorted(hashes.items()))
    config += "stores:\n  alpha:\n    domain: composer-benchmark.myshopify.com\n    theme_id: '101'\n    connector:\n      remote: origin\n      branch: artifact\n      theme_id: '101'\n"
    put(source / "composer.yaml", config.encode())
    with (source / ".git/info/exclude").open("a") as out:
        out.write("\n.composer/\ndist/\n")
    git(source, env, "add", ".")
    git(source, env, "commit", "--quiet", "-m", "fixture configuration")
    receiver, head = history(root, env, depth, files)
    git(source, env, "remote", "add", "origin", receiver)
    (state / "101/tree").mkdir(parents=True)
    put(state / "101/name", b"draft\n"); put(state / "101/role", b"unpublished\n")
    if depth:
        for name, body in files.items():
            put(state / "101/tree" / name, body)
    controls = {p.relative_to(source).as_posix(): p.read_bytes() for p in source.rglob("*")
                if p.is_file() and p.relative_to(source).parts[0] not in {".git", "src", "overlays"}}
    if model == "v2":
        for name in ["overlays/manifest.json", "overlays/patches.json"]:
            controls[name] = (source / name).read_bytes()
    overlays = {name: body for name, body in expected.items() if body != files[name]}
    info = {"fixture_version": FIXTURE_VERSION, "model": model, "history": depth,
            "history_topology": "linear-unmanaged-receiver", "receiver_head": head,
            "rules": rules, "payload": inventory(files), "expected": inventory(expected),
            "control_inventory": inventory(controls), "overlay_inventory": inventory(overlays),
            "fake_shopify_sha256": digest(fake.read_bytes()), "network": "local-file-and-loopback-only"}
    put(root / "fixture.json", json_bytes(info))
    return source, env, expected, info
