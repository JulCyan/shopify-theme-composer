"""Build local development or RC packages from immutable Git blobs."""
import argparse
import gzip
import hashlib
import json
import sys
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

from public_source import checked_source, git, materialize

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "composer/scripts"))
from package_tool import NAME, build_tool


def archive(path, members, commit):
    with path.open("xb") as out, gzip.GzipFile(filename="", mode="wb", fileobj=out, mtime=0) as gz:
        with tarfile.open(mode="w", fileobj=gz, pax_headers={"comment":commit}) as tar:
            for name, source in sorted(members.items()):
                info = tarfile.TarInfo(name)
                info.size = source.stat().st_size
                info.mode = 0o755 if source.stat().st_mode & 0o100 else 0o644
                with source.open("rb") as f:
                    tar.addfile(info, f)


def build(revision, version, destination):
    if version != "development" and not re.fullmatch(r"v\d+\.\d+\.\d+-rc\.\d+", version):
        raise ValueError("expected development or an explicit RC version")
    commit, entries = checked_source(revision)
    tree = git("rev-parse", commit + "^{tree}").decode().strip()
    # Refuse replacement and symlinked output parents, including ignored dist.
    if ".." in Path(destination).parts:
        raise ValueError("release path contains a parent traversal")
    out = Path(destination).absolute()
    if any(p.is_symlink() for p in (out, *out.parents)):
        raise ValueError("release directory crosses a symlink")
    out.parent.mkdir(parents=True, exist_ok=True)
    if out.exists():
        raise FileExistsError(out)
    with tempfile.TemporaryDirectory(prefix="composer-source-") as tmp, tempfile.TemporaryDirectory(dir=out.parent) as stage:
        root, stage = Path(tmp) / "source", Path(stage) / "package"
        stage.mkdir()
        materialize(entries, root)
        tracked = [name for name, _, _ in entries]
        stem = NAME + "-" + version
        archive(stage / (stem + "-source.tar.gz"), {stem + "/" + n: root / n for n in tracked}, commit)
        meta = {"version": version, "commit": commit, "tree": tree, "module_tree": git("rev-parse", commit+":composer").decode().strip(), "go": subprocess.check_output(["go", "version"], text=True).strip()}
        metadata = root / "BUILD.json"
        metadata.write_text(json.dumps(meta, sort_keys=True, indent=2) + "\n")
        (stage / "BUILD.json").write_bytes(metadata.read_bytes())
        for system, arch in [("darwin", "arm64"), ("linux", "arm64")]:
            members = build_tool(root / "composer", version, commit, system, arch, metadata)
            archive(stage / f"{stem}-{system}-{arch}.tar.gz", members, commit)
        sums = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}" for p in sorted(stage.iterdir())]
        (stage / "SHA256SUMS").write_text("\n".join(sums) + "\n")
        # All files become visible together. Reserve the name for competing
        # builds. A leftover reservation is inspectable after an interruption.
        lock = out.parent / ("." + out.name + ".lock")
        with lock.open("x"):
            try:
                if out.exists() or out.is_symlink():
                    raise FileExistsError(out)
                stage.rename(out)
            finally:
                lock.unlink()
    print(out)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--revision", default="HEAD")
    p.add_argument("--version", default="development")
    p.add_argument("--out")
    args = p.parse_args()
    build(args.revision, args.version, args.out or ".composer/releases/" + args.version)
