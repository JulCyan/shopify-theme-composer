"""Install an unpublished submodule version with an isolated file proxy."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "composer"
VERSION = "v0.0.0-fixture.1"
BINARY = "shopify-theme-composer"


def main():
    env = dict(os.environ, GOWORK="off", GOTOOLCHAIN="local", GOPROXY="off")
    module = subprocess.check_output(["go","list","-m"], cwd=SOURCE, env=env, text=True).strip()
    assert module.endswith("/composer")
    cache = Path(subprocess.check_output(["go", "env", "GOMODCACHE"], env=env, text=True).strip())
    subprocess.run(["go","mod","verify"],cwd=SOURCE,check=True,env=env)
    with tempfile.TemporaryDirectory(prefix="module-proxy-") as temp:
        base = Path(temp).resolve()
        proxy = base / "proxy"
        escaped = "".join("!"+ch.lower() if ch.isupper() else ch for ch in module)
        versions = proxy / escaped / "@v"
        versions.mkdir(parents=True)
        (versions / "list").write_text(VERSION+"\n")
        (versions / (VERSION+".info")).write_text(json.dumps({"Version":VERSION,"Time":"2026-01-01T00:00:00Z"}))
        shutil.copyfile(SOURCE/"go.mod", versions / (VERSION+".mod"))
        with zipfile.ZipFile(versions / (VERSION+".zip"), "w") as bundle:
            for path in sorted(SOURCE.rglob("*")):
                name = path.relative_to(SOURCE)
                if not path.is_file() or name.parts[0] == "bin" or "__pycache__" in name.parts:
                    continue
                assert not path.is_symlink() and not any(n.startswith(".") for n in name.parts)
                bundle.writestr(module+"@"+VERSION+"/"+name.as_posix(),path.read_bytes())
        # Keep the synthetic version out of the user's module cache. Dependency
        # checksums come from the verified local module and the cached sumdb.
        modcache = base / "mod"
        records = cache / "cache/download/sumdb"
        if records.is_dir():
            shutil.copytree(records,modcache/"cache/download/sumdb")
        env.update(GOMODCACHE=str(modcache),GOPATH=str(base/"path"),GOBIN=str(base/"bin"),
                   GOPROXY=proxy.as_uri()+","+(cache/"cache/download").as_uri(),GONOSUMDB=module)
        subprocess.run(["go","install",module+"/cmd/"+BINARY+"@"+VERSION],cwd=base,env=env,check=True)
        result = json.loads(subprocess.check_output([base/"bin"/BINARY,"version","--json"],env=env,cwd=base))
        assert result["tools"]["composer"] == VERSION and "source_revision" not in result["tools"]
        source = modcache / (escaped+"@"+VERSION)
        fixture = source / "tests/e2e/testdata/shopify"
        assert not (fixture.stat().st_mode & 0o111)
        subprocess.run(["go","list","-deps","-test","./..."],cwd=source,env=env,check=True,
                       stdout=subprocess.DEVNULL)
        print("Local module install, version, test dependencies and non-executable fixture passed.")


if __name__ == "__main__":
    main()
