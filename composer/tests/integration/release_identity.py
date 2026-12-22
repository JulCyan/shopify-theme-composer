"""Verify the release binary identifies the expected source and its own bytes."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys

binary, version, revision = sys.argv[1:]
info = json.loads(subprocess.check_output([str(Path(binary).resolve()), "version", "--json"]))["tools"]
assert info["composer"] == version, info
assert info["source_revision"] == revision, info
assert info["composer_sha256"] == hashlib.sha256(Path(binary).read_bytes()).hexdigest(), info
