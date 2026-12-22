"""Package the same commit under independent Git conversion/permission settings."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

repo = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(repo / "scripts"))
from public_source import git, GIT_ROUTING

commit = git("rev-parse", "HEAD").decode().strip()
env = {key: value for key, value in os.environ.items()
       if key.upper() not in GIT_ROUTING
       and not key.upper().startswith(("GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_"))}
baseline = None
mismatches = []
with tempfile.TemporaryDirectory(prefix="composer-release-settings-") as tmp:
    for index,(setting,value) in enumerate([("core.autocrlf","false"),("core.autocrlf","true"),("tar.umask","0100")]):
        fixture = Path(tmp).resolve() / ("repo-" + str(index))
        out = Path(tmp).resolve() / ("package-" + str(index))
        subprocess.run(["git", "clone", "--quiet", "--no-hardlinks", "--no-checkout", repo, fixture],
                       env=env, check=True)
        subprocess.run(["git", "-C", fixture, "config", "--local", setting, value], env=env, check=True)
        subprocess.run(["git", "-C", fixture, "checkout", "--quiet", "--detach", commit], env=env, check=True)
        actual = subprocess.check_output(["git", "-C", fixture, "config", "--local", "--get", setting],
                                         env=env, text=True).strip()
        assert actual == value, (setting, actual)
        subprocess.run([sys.executable,"-B",fixture/"scripts/release.py","--revision",commit,"--out",out],
                       cwd=fixture,env=env,check=True)
        sums = (out/"SHA256SUMS").read_bytes()
        if baseline is None:
            baseline = sums
        elif sums != baseline:
            mismatches.append(setting+"="+value)
        print(setting,value, "matched" if sums==baseline else "differed",flush=True)
if mismatches:
    raise AssertionError("release changed with "+", ".join(mismatches))
