#!/usr/bin/env python3
from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import time


def required(name: str) -> str:
    value = os.environ.get(name)
    if value is None:
        raise SystemExit(f"missing allowlisted fake Git setting: {name}")
    return value


MODE = required("SHOPIFY_THEME_COMPOSER_FAKE_GIT_MODE")
LOG = Path(required("SHOPIFY_THEME_COMPOSER_FAKE_GIT_LOG"))
CURSOR = os.environ.get("SHOPIFY_THEME_COMPOSER_FAKE_GIT_CURSOR", "")
DEPLOY = os.environ.get("SHOPIFY_THEME_COMPOSER_FAKE_GIT_DEPLOY", "")
COMMIT = os.environ.get("SHOPIFY_THEME_COMPOSER_FAKE_GIT_COMMIT", "")
PARENT = os.environ.get("SHOPIFY_THEME_COMPOSER_FAKE_GIT_PARENT", "")
ARGV = sys.argv[1:]
COMMAND = ARGV[2:] if len(ARGV) >= 2 and ARGV[0] == "-C" else []


def safe_argument(value: str) -> str:
    raw = os.fsencode(value)
    try:
        return raw.decode("utf-8")
    except UnicodeDecodeError:
        return f"<non-utf8:{len(raw)}>"


def append_event(status: int | str, stdin_bytes: int | None = None) -> None:
    event = {
        "argv": [safe_argument(value) for value in ARGV],
        "cwd": os.getcwd(),
        "stdin_bytes": stdin_bytes,
        "status": status,
    }
    with LOG.open("a", encoding="utf-8") as stream:
        stream.write(json.dumps(event, separators=(",", ":"), sort_keys=True))
        stream.write("\n")


def finish(status: int, stdout: bytes = b"", stderr: bytes = b"") -> None:
    append_event(status)
    sys.stdout.buffer.write(stdout)
    sys.stderr.buffer.write(stderr)
    raise SystemExit(status)


if MODE == "delegate":
    append_event("delegate")
    real_git = required("SHOPIFY_THEME_COMPOSER_FAKE_GIT_REAL")
    os.execv(real_git, [real_git, *ARGV])

if COMMAND == ["merge-base", "--is-ancestor", CURSOR, DEPLOY]:
    if MODE == "cancel_ancestor":
        append_event("started")
        time.sleep(30)
        raise SystemExit(0)
    finish(0)
if COMMAND == ["rev-list", "--first-parent", DEPLOY]:
    finish(0, f"{DEPLOY}\n{CURSOR}\n".encode("ascii"))
if COMMAND == [
    "rev-list",
    "--first-parent",
    "--reverse",
    f"{CURSOR}..{DEPLOY}",
]:
    finish(0, f"{COMMIT}\n".encode("ascii"))
if COMMAND == ["rev-parse", "--verify", f"{COMMIT}^1^{{commit}}"]:
    if MODE == "parent_failure":
        finish(23, b"RAW_STDOUT_SENTINEL", b"RAW_STDERR_SENTINEL")
    if MODE == "malformed_commit":
        finish(0, b"not-a-commit\n")
    if MODE == "invalid_utf8_parent":
        finish(0, b"\xf0\x9f\x92\n")
    finish(0, f"{PARENT}\n".encode("ascii"))
if COMMAND == ["show", "-s", "--format=%B", COMMIT]:
    finish(0, b"neutral commit message\n")
if COMMAND == ["interpret-trailers", "--parse"]:
    body = sys.stdin.buffer.read()
    append_event(0, len(body))
    raise SystemExit(0)
if COMMAND == ["show", "-s", "--format=%P%x00%an%x00%ae", COMMIT]:
    if MODE == "malformed_identity":
        finish(0, f"{PARENT}\0only-two-fields\n".encode("ascii"))
    finish(
        0,
        f"{PARENT}\0Neutral Operator\0operator@example.invalid\n".encode("ascii"),
    )
if COMMAND == ["show", "-s", "--format=%P", COMMIT]:
    finish(0, f"{PARENT}\n".encode("ascii"))
diff_parent = "not-a-commit" if MODE == "malformed_commit" else PARENT
if MODE == "invalid_utf8_parent" and len(COMMAND) == 7:
    if (
        COMMAND[:4] == ["diff", "--no-renames", "--name-only", "-z"]
        and os.fsencode(COMMAND[4]) == b"\xf0\x9f\x92"
        and COMMAND[5:] == [COMMIT, "--"]
    ):
        finish(0, b"templates/index.json\0")
if COMMAND == [
    "diff",
    "--no-renames",
    "--name-only",
    "-z",
    diff_parent,
    COMMIT,
    "--",
]:
    if MODE == "unsafe_path":
        finish(0, b"../outside.json\0")
    if MODE == "invalid_utf8_path":
        finish(0, b"templates/index-\xf0\x9f\x92\0")
    finish(0, b"templates/index.json\0")

finish(99, stderr=b"unexpected fake Git call")
