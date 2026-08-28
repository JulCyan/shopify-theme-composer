#!/usr/bin/env python3
from __future__ import annotations

import json
import os
from pathlib import Path
import sys


def required(name: str) -> str:
    value = os.environ.get(name)
    if value is None:
        raise SystemExit(f"missing allowlisted semantic Git setting: {name}")
    return value


LOG = Path(required("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_LOG"))
CANDIDATE = required("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_CANDIDATE")
BASE = required("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_BASE")
FAIL_BASE_FALLBACK = (
    os.environ.get("SHOPIFY_THEME_COMPOSER_SEMANTIC_GIT_FAIL_BASE_FALLBACK") == "1"
)
ARGV = sys.argv[1:]
COMMAND = ARGV[2:] if len(ARGV) >= 2 and ARGV[0] == "-C" else []


def finish(status: int, stdout: bytes = b"") -> None:
    event = {
        "argv": ARGV,
        "cwd": os.getcwd(),
        "status": status,
        "stdin_bytes": None,
    }
    with LOG.open("a", encoding="utf-8") as stream:
        stream.write(json.dumps(event, separators=(",", ":"), sort_keys=True))
        stream.write("\n")
    sys.stdout.buffer.write(stdout)
    raise SystemExit(status)


if COMMAND == ["ls-tree", "-z", CANDIDATE, "--", "templates/index.json"]:
    finish(
        0,
        b"100644 blob candidate-blob\ttemplates/index.json\0",
    )
if COMMAND == ["cat-file", "blob", "candidate-blob"]:
    finish(0, b'{"value":"Remote","local":"Base"}')
if FAIL_BASE_FALLBACK and COMMAND == [
    "ls-tree",
    "-z",
    BASE,
    "--",
    "templates/index.json",
]:
    finish(0)
if FAIL_BASE_FALLBACK and COMMAND == [
    "ls-tree",
    "-z",
    BASE,
    "--",
    "stores/alpha-store/templates/index.json",
]:
    finish(17)
if COMMAND == ["ls-tree", "-z", BASE, "--", "templates/index.json"]:
    finish(
        0,
        b"100644 blob base-blob\ttemplates/index.json\0",
    )
if COMMAND == ["cat-file", "blob", "base-blob"]:
    finish(0, b'{"value":"Base","local":"Base"}')

finish(99)
