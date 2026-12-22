"""Check reachable history and optionally export a new, history-free source tree."""
import argparse
import hashlib
from io import BytesIO
from pathlib import Path, PurePosixPath
import re
import os
import subprocess
import sys

# New package categories must be reviewed before widening this list.
THEME_EXTENSIONS = {".json",".liquid",".css",".js",".svg",".gif"}
PUBLIC_TYPES = {
    ".agents/skills/": {".md"}, ".github/workflows/": {".yml"},
    ".specify/": {".json",".md",".py",".sh",".yml"},
    "benchmarks/": {".md",".py"}, "cmd/": {".go"}, "docs/": {".md"},
    "examples/minimal-theme/": {".json",".liquid"},
    "examples/dawn/": THEME_EXTENSIONS,
    "integrations/spec-kit/": {".md",".yml"},
    "integrations/shopify-cli/": {".md",".patch"}, "internal/": {".go"},
    "scripts/": {".py"}, "specs/": {".md",".json",".jsonl"},
    "tests/": {".go",".py"},
}
LICENSE_NAMES = {"LICENSE","PATENTS","NOTICE","Apache-2.0.txt"}
LICENSE_DIRS = {"go","spec-kit","x-sys","x-text","yaml-v3","pty","dawn","shopify-cli","proper-lockfile"}
PUBLIC_FILES = frozenset(".gitignore AGENTS.md CONTRIBUTING.md LICENSE Makefile README.md SECURITY.md THIRD_PARTY_NOTICES.md assets.go go.mod go.sum".split())
# Only reviewed product contracts travel with the source. Never infer approval
# from a file extension in an arbitrary feature or a local Spec Kit workspace.
REVIEWED_SPECS = {
    "specs/product/spec.md",
    "specs/product/data-model.md",
    "specs/product/contracts/cli.md",
}
MAINTENANCE_FILES = frozenset({
    "scripts/check_feature.py", "scripts/sync.py", "docs/maintenance.md",
    "tests/template/maintainer.py", "tests/template/presets.py", "tests/template/sync.py",
    "licenses/spec-kit/LICENSE",
})
PRIVATE_NAMES = frozenset(".git .codex .composer .superpowers .ssh .aws .gnupg node_modules __pycache__ .DS_Store".lower().split())
SENSITIVE = re.compile(rb"(?:-----BEGIN (?:[A-Z]+ )*PRIVATE KEY-----|\b(?:shpat_|shpca_|shppa_|gh[pousr]_)[A-Za-z0-9]{24,}|\bAKIA[0-9A-Z]{16}\b)")


REPOSITORY = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPOSITORY / "composer/scripts"))
from git_boundary import GIT_ROUTING


def git(*args, input=None):
    # Match the production Git boundary: retain normal config and signing,
    # while inherited repository/object/config routing cannot select inputs.
    env = {key: value for key, value in os.environ.items()
           if key.upper() not in GIT_ROUTING
           and not key.upper().startswith(("GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"))}
    env.update(GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1")
    return subprocess.check_output(["git", "--no-replace-objects", *args],
                                   cwd=REPOSITORY, env=env, input=input)


def legacy_allowed(name):
    path = PurePosixPath(name)
    if (path.is_absolute() or ".." in path.parts or not path.parts
            or name != path.as_posix() or "\\" in name):
        return False
    if any(p.lower() in PRIVATE_NAMES or p.lower().startswith(".env") for p in path.parts):
        return False
    if path.suffix.lower() in {".pem", ".p12", ".pfx", ".key", ".pyc"}:
        return False
    if len(path.parts) == 1:
        return name in PUBLIC_FILES
    if name in {".specify/.gitignore","tests/e2e/testdata/shopify","examples/README.md"}:
        return True
    if path.parts[0] == "licenses":
        return len(path.parts)==3 and path.parts[1] in LICENSE_DIRS and path.name in LICENSE_NAMES
    return any(name.startswith(prefix) and path.suffix in extensions
               for prefix,extensions in PUBLIC_TYPES.items())


# Historical paths are checked separately. Only this template can be exported.
SAMPLE_SHA256 = "93a90dec014d420e180ffab4436cbaabb9f71dba624b1d29ebab7a26fdf40bd0"
STARTER = "composer/internal/starter/folio.zip"
STARTER_SHA256 = "c068db12752cc477b56a7fd184fb66c41105d0444742c5100e277ecfa64a9f44"


def sample_path(name):
    return name == "composer.yaml" or name.startswith(("theme/", "overlays/", "stores/"))


def allowed(name):
    path = PurePosixPath(name)
    if (path.is_absolute() or name != path.as_posix() or "\\" in name or
            any(part in {"..", "."} or part.lower() in PRIVATE_NAMES or
                part.lower().startswith(".env") for part in path.parts)):
        return False
    if name in MAINTENANCE_FILES or name.startswith("integrations/spec-kit/") and legacy_allowed(name):
        return True
    if sample_path(name):
        return name == "composer.yaml" or path.suffix in THEME_EXTENSIONS
    if name.startswith("composer/"):
        rel = name[len("composer/"):]
        if rel.startswith("third_party/"):
            return rel in {"third_party/"+d+"/LICENSE" for d in ("proper-lockfile","shopify-cli","spec-kit")}
        if rel in {"internal/starter/LICENSE", "internal/starter/docs/patches.md",
                   "internal/starter/docs/project-guide.md", "tests/testdata/README.md"} or name == STARTER:
            return True
        if rel.startswith("tests/testdata/minimal-theme/"):
            return path.suffix in {".liquid",".json"}
        return rel in {"README.md","AGENTS.md","LICENSE","THIRD_PARTY_NOTICES.md","go.mod","go.sum"} or (
            rel.startswith(("cmd/","internal/","docs/","scripts/","benchmarks/","tests/","integrations/"))
            and legacy_allowed(rel))
    return legacy_allowed(name) and (name in PUBLIC_FILES - {"assets.go","go.mod","go.sum"}
            or name.startswith((".agents/",".github/",".specify/","docs/","scripts/","specs/","tests/template/")))


def tree_entries(commit, historical=False):
    for record in git("ls-tree", "-rz", commit).split(b"\0"):
        if not record:
            continue
        meta, raw = record.split(b"\t", 1)
        mode, kind, oid = meta.decode().split()
        name = raw.decode()
        # Only old private commits may contain the former starter archive.
        legacy = historical and (legacy_allowed(name) or name == "composer/internal/starter/dawn.zip"
                                 or (name.startswith("src/") and PurePosixPath(name).suffix in THEME_EXTENSIONS
                                     and not any(p.lower().startswith(".env") or p.lower() in PRIVATE_NAMES
                                                 for p in PurePosixPath(name).parts)))
        if mode not in {"100644","100755"} or kind != "blob" or not (allowed(name) or legacy):
            raise ValueError(f"unapproved public path or mode in {commit}: {name}")
        yield name, int(mode,8) & 0o777, oid


def blobs(ids):
    ids = list(dict.fromkeys(ids))
    for start in range(0, len(ids), 256):
        batch = ids[start:start+256]
        body = BytesIO(git("cat-file", "--batch", input=("\n".join(batch)+"\n").encode()))
        for oid in batch:
            actual, kind, size = body.readline().decode().split()
            content = body.read(int(size))
            if actual != oid or kind != "blob" or len(content) != int(size) or body.read(1) != b"\n":
                raise ValueError("incomplete Git blob " + oid)
            yield oid, content


def scan(revision):
    seen = {}
    commits = git("rev-list", revision).decode().splitlines()
    for commit in commits:
        if SENSITIVE.search(git("cat-file", "commit", commit)):
            raise ValueError("credential signature in commit " + commit)
        for name, _, oid in tree_entries(commit, historical=True):
            seen.setdefault(oid, (commit, name))
    for oid, content in blobs(seen):
        if SENSITIVE.search(content):
            commit, name = seen[oid]
            raise ValueError(f"credential signature in {commit}: {name}")
    print(f"Checked {len(commits)} commits, {len(seen)} distinct blobs.", flush=True)


def sample_digest(rows):
    h = hashlib.sha256()
    for name, mode, data in sorted(rows):
        h.update(name.encode() + b"\0" + f"{mode:o}".encode() + b"\0" + hashlib.sha256(data).digest())
    return h.hexdigest()


def check_template(entries):
    selected = {n: (m, oid) for n, m, oid in entries if sample_path(n) or n == STARTER}
    content = dict(blobs(oid for m, oid in selected.values()))
    if STARTER not in selected or hashlib.sha256(content[selected[STARTER][1]]).hexdigest() != STARTER_SHA256:
        raise ValueError("unreviewed offline starter")
    if sample_digest((n, m, content[oid]) for n, (m, oid) in selected.items() if sample_path(n)) != SAMPLE_SHA256:
        raise ValueError("unreviewed sample or downstream store input")


def source_path(name):
    """Select distributable files among entries already checked by tree_entries."""
    if name.startswith("specs/"):
        return name in REVIEWED_SPECS
    return name not in MAINTENANCE_FILES and not name.startswith((
        ".agents/", ".specify/", "integrations/spec-kit/", "composer/integrations/spec-kit/",
        "composer/third_party/spec-kit/", "composer/tests/integration/presets.py",
    ))


def checked_source(revision):
    if git("rev-parse", "--is-shallow-repository").strip() != b"false":
        raise ValueError("export requires a full clone to check reachable history")
    commit = git("rev-parse", "--verify", "--end-of-options", revision + "^{commit}").decode().strip()
    scan(commit)
    entries = [entry for entry in tree_entries(commit) if source_path(entry[0])]
    check_template(entries)
    return commit, entries


def materialize(entries, out):
    """Write immutable Git bytes and modes into a fresh directory."""
    data = dict(blobs(oid for _, _, oid in entries))
    out.mkdir(mode=0o700)
    for name, mode, oid in entries:
        path = out / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as output:
            output.write(data[oid])
        path.chmod(mode)


def export_source(revision, destination):
    """Copy approved Git blobs without local files, Git metadata or ref history."""
    out = Path(destination)
    if ".." in out.parts:
        raise ValueError("export path contains a parent traversal")
    out = out.absolute()
    if any(p.is_symlink() for p in (out, *out.parents)):
        raise ValueError("export path crosses a symlink")
    if out.exists():
        raise FileExistsError(out)
    commit, entries = checked_source(revision)
    materialize(entries, out)
    print(f"Exported {len(entries)} files from {commit} to {out}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision", nargs="?", default="HEAD")
    parser.add_argument("--export", type=Path, metavar="NEW_DIRECTORY",
                        help="write the checked sources to a new directory under an existing parent")
    args = parser.parse_args()
    if args.export is not None:
        export_source(args.revision, args.export)
    else:
        checked_source(args.revision)
