"""Build the standalone CLI only from a frozen module and explicit provenance."""
from pathlib import Path
import os
import subprocess

NAME = "shopify-theme-composer"


def build_tool(module: Path, version, commit, system, arch, metadata):
    env = {**os.environ, "GOWORK": "off", "GOTOOLCHAIN": "local", "GOPROXY": "off",
           "CGO_ENABLED": "0", "GOOS": system, "GOARCH": arch}
    prefix = subprocess.check_output(["go", "list", "-m"], cwd=module, env=env,
                                     text=True).strip() + "/internal/runstate"
    binary = module / NAME
    subprocess.run(["go", "build", "-mod=readonly", "-trimpath", "-buildvcs=false",
                    "-ldflags", f"-X {prefix}.version={version} -X {prefix}.revision={commit}",
                    "-o", binary, "./cmd/" + NAME], cwd=module, env=env, check=True)
    return {NAME: binary, "LICENSE": module / "LICENSE", "BUILD.json": metadata,
            "THIRD_PARTY_NOTICES.md": module / "THIRD_PARTY_NOTICES.md"}
