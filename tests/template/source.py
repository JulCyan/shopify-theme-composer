"""Compare every source member with Git, then build and run outside a checkout."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
from public_source import STARTER, git, source_path
from starter import verify as verify_starter

p = argparse.ArgumentParser()
p.add_argument("archive", type=Path)
p.add_argument("commit")
p.add_argument("--export", type=Path, help="compare an independent history-free directory too")
args = p.parse_args()
expected = {}
for row in git("ls-tree", "-rz", args.commit).rstrip(b"\0").split(b"\0"):
    fields, name = row.split(b"\t",1)
    mode, _, oid = fields.split()
    if source_path(name.decode()):
        expected[name.decode()] = (mode,oid)
assert {"AGENTS.md", "composer/AGENTS.md", "specs/product/spec.md",
        "docs/standards/index.md", "theme/layout/theme.liquid", "CONTRIBUTING.md"} <= set(expected)
assert not any(n.startswith(("src/", ".agents/", ".specify/", "integrations/spec-kit/")) for n in expected)
assert "scripts/sync.py" not in expected and "scripts/check_feature.py" not in expected
if args.export:
    assert {p.relative_to(args.export).as_posix() for p in args.export.rglob("*") if p.is_file()} == set(expected)
with tempfile.TemporaryDirectory(prefix="composer-source-smoke-") as tmp, tarfile.open(args.archive) as tar:
    assert tar.pax_headers["comment"] == args.commit
    seen = set()
    members = tar.getmembers()
    assert members
    prefix = members[0].name.split("/", 1)[0] + "/"
    assert prefix.startswith("shopify-theme-composer-")
    assert all(part not in ("", ".", "..") for part in prefix.rstrip("/").split("/"))
    for member in members:
        assert member.isfile() and member.name.startswith(prefix)
        name = member.name[len(prefix):]
        assert name in expected and name not in seen
        seen.add(name)
        mode, oid = expected[name]
        assert bool(member.mode & 0o100) == (mode == b"100755")
        data = tar.extractfile(member).read()
        if args.export:
            path = args.export / name
            assert not path.is_symlink() and path.read_bytes() == data, name
            assert path.stat().st_mode & 0o777 == member.mode, name
        digest = hashlib.sha1() if len(oid)==40 else hashlib.sha256()
        digest.update(f"blob {len(data)}\0".encode())
        digest.update(data)
        assert digest.hexdigest().encode() == oid
    assert seen == set(expected)
    tar.extractall(tmp)
    root = Path(tmp).resolve() / prefix
    assert {n for n in seen if n.endswith(".zip")} == {STARTER}
    verify_starter(root / "theme", root / STARTER)
    assert (root / "composer/internal/starter/LICENSE").read_bytes() == (root / "LICENSE").read_bytes()
    assert subprocess.run(["git","rev-parse","--is-inside-work-tree"],cwd=root,capture_output=True).returncode != 0
    env = {**os.environ,"GOWORK":"off"}
    # Only the upstream distribution must still be the untouched two-store sample.
    demo = subprocess.check_output(["make", "demo"], cwd=root, env=env, text=True)
    assert "周末配送" in demo and "到店自取" in demo
    exe = root / ".composer/bin/shopify-theme-composer"
    plan = json.loads(subprocess.check_output(
        [exe, "adopt", "--from", "composer/tests/testdata/minimal-theme", "--json"], cwd=root, env=env))["plan"]
    assert set(plan["removed_samples"]) == {
        "overlays/sections/store-message.liquid",
        "stores/alpha/templates/index.json", "stores/alpha/sections/header-group.json",
        "stores/beta/templates/index.json", "stores/beta/sections/header-group.json",
    }
    candidate = root.with_name("adopted")
    subprocess.run([exe, "adopt", "--from", "composer/tests/testdata/minimal-theme",
                    "--execute", "--plan", plan["digest"], "--out", candidate],
                   cwd=root, env=env, check=True, stdout=subprocess.DEVNULL)
    for name in plan["removed_samples"]:
        assert (root / name).is_file() and not (candidate / name).exists(), name
    subprocess.run([exe, "build", "--store", "beta"], cwd=candidate, env=env,
                   check=True, stdout=subprocess.DEVNULL)
    assert not (candidate / "dist/beta/sections/store-message.liquid").exists()
    info = json.loads(subprocess.check_output([exe,"version","--json"],cwd=tmp))["tools"]
    assert info["composer"] == "(devel)" and "source_revision" not in info
    print(json.dumps({"source_members":len(seen),"tracked_blobs_and_modes":"matched","commit":args.commit,
                      "independent_build":info["composer"],"binary_sha256":info["composer_sha256"]}))
