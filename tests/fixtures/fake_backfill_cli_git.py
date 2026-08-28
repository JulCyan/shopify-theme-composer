from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import sys


arguments = sys.argv[1:]
with Path(os.environ["BACKFILL_FAKE_GIT_LOG"]).open(
    "a", encoding="utf-8"
) as event_log:
    event_log.write(
        json.dumps(
            {"argv": arguments, "cwd": os.getcwd()},
            sort_keys=True,
            separators=(",", ":"),
        )
        + "\n"
    )

failure_match = os.environ.get("BACKFILL_FAKE_GIT_FAIL_MATCH", "")
if failure_match and failure_match in "\0".join(arguments):
    raise SystemExit(int(os.environ.get("BACKFILL_FAKE_GIT_FAIL_CODE", "23")))

success_stderr_match = os.environ.get("BACKFILL_FAKE_GIT_SUCCESS_STDERR_MATCH", "")
if success_stderr_match and success_stderr_match in "\0".join(arguments):
    print("synthetic successful Git diagnostic", file=sys.stderr)

environment = {
    "PATH": "/usr/bin:/bin",
    "GIT_TERMINAL_PROMPT": "0",
    "GCM_INTERACTIVE": "never",
    "LC_ALL": "C",
    "LANG": "C",
}
completed = subprocess.run(
    [os.environ["BACKFILL_REAL_GIT"], *arguments],
    stdin=sys.stdin.buffer,
    stdout=sys.stdout.buffer,
    stderr=sys.stderr.buffer,
    env=environment,
    check=False,
)
raise SystemExit(completed.returncode)
