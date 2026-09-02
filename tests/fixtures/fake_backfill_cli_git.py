from __future__ import annotations

import json
import hashlib
import os
from pathlib import Path
import subprocess
import sys


arguments = sys.argv[1:]
stdin_body = sys.stdin.buffer.read()
pid_log = os.environ.get("BACKFILL_FAKE_GIT_PID_LOG")
if pid_log:
    with Path(pid_log).open("a", encoding="utf-8") as log:
        log.write(f"{os.getpid()}\n")
event = {"argv": arguments, "cwd": os.getcwd()}
if stdin_body:
    event["stdin_sha256"] = hashlib.sha256(stdin_body).hexdigest()
    event["stdin_size"] = len(stdin_body)
with Path(os.environ["BACKFILL_FAKE_GIT_LOG"]).open(
    "a", encoding="utf-8"
) as event_log:
    event_log.write(
        json.dumps(event, sort_keys=True, separators=(",", ":"))
        + "\n"
    )

failure_match = os.environ.get("BACKFILL_FAKE_GIT_FAIL_MATCH", "")
if failure_match and failure_match in "\0".join(arguments):
    failure_output = os.environ.get("BACKFILL_FAKE_GIT_FAIL_OUTPUT", "")
    if failure_output:
        print(failure_output)
        print(failure_output, file=sys.stderr)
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
    input=stdin_body,
    stdout=sys.stdout.buffer,
    stderr=sys.stderr.buffer,
    env=environment,
    check=False,
)
after_success_match = os.environ.get("BACKFILL_FAKE_GIT_AFTER_SUCCESS_MATCH", "")
mutate_relative = os.environ.get("BACKFILL_FAKE_GIT_MUTATE_RELATIVE", "")
if (
    completed.returncode == 0
    and after_success_match
    and after_success_match in "\0".join(arguments)
    and mutate_relative
):
    target = Path.cwd() / mutate_relative
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(b'{"synthetic":"unexpected"}\n')
raise SystemExit(completed.returncode)
