"""Observe local runtime and the separate fake receiver, using the same endpoint for both engines."""
import argparse
import json
from pathlib import Path
import signal
import subprocess
import time

import fixtures
import local


TARGET = {"id": "202", "store": "alpha", "domain": "composer-benchmark.myshopify.com",
          "context": "benchmark", "role": "development"}


def observed_remote(state, key, data):
    target = state / TARGET["id"]
    if ((target / "name").read_text().strip() != TARGET["context"]
            or (target / "role").read_text().strip() != TARGET["role"]):
        raise ValueError("unexpected fake receiver target")
    path = target / "tree" / key
    return path.is_file() and path.read_bytes() == data


def remote(binary, root, env, expected):
    state = Path(env["COMPOSER_BENCH_STATE"])
    log = root.parent / "dev.stderr.txt"
    with log.open("w") as stderr:
        child = subprocess.Popen([binary, "--json", "dev", "--execute", "--context", "benchmark"],
                                 cwd=root, env=env, stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
        try:
            local.until(lambda: "Theme Editor" in log.read_text(), child)
            key = min(name for name in expected if name.startswith("assets/"))
            rows = []
            for phase, count in [("single-edit", 1), ("burst-delayed-readback", 4)]:
                if count > 1:
                    (state / "delay").touch()
                since = local.CLOCK()
                for index in range(count):
                    data = expected[key] + f"\n/* benchmark {phase} {index} */\n".encode()
                    (root / "src" / key).write_bytes(data)
                    if index + 1 < count:
                        time.sleep(.02)
                local.until(lambda: observed_remote(state, key, data), child)
                elapsed = local.CLOCK() - since
                rows.append((phase, {"ns": elapsed, "receiver_sha256": fixtures.digest(data),
                                     "fake_request_delay_ms": 120 if count > 1 else 0}))
            since = local.CLOCK()
            child.send_signal(signal.SIGINT)
            stdout, _ = child.communicate(timeout=10)
            elapsed = local.CLOCK() - since
            (root.parent / "dev.stdout.json").write_bytes(stdout)
            result = json.loads(stdout)
            if child.returncode != 130 or not result.get("ready") or result.get("preview") != "remote":
                raise RuntimeError("unexpected remote-mode termination")
            rows.append(("interrupt", {"ns": elapsed, "exit": 130}))
            return rows
        finally:
            local.terminate(child)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.samples < 3:
        parser.error("at least three alternating samples are required")
    identity = local.binary_identity(args.binary, args.revision)
    files = fixtures.payloads()
    work = args.out.with_name(args.out.name + ".samples")
    work.mkdir(parents=True, exist_ok=False)
    with args.out.open("x") as out:
        def emit(row):
            print(json.dumps(row, sort_keys=True), file=out, flush=True)
        emit({"type": "metadata", "binary": identity, "fixture": fixtures.inventory(files),
              "samples": args.samples, "history": 0, "network": "fake-only"})
        for sample in range(1, args.samples + 1):
            for mode in (("local", "remote") if sample % 2 else ("remote", "local")):
                if fixtures.digest(Path(identity["path"]).read_bytes()) != identity["sha256"]:
                    raise ValueError("binary changed during measurement")
                root, env, expected, _ = fixtures.setup(work / f"{sample}-{mode}", "v2", 0, 0, files)
                if mode == "local":
                    rows = local.observe_dev(identity["path"], root, env, expected, True, "v2")
                else:
                    rows = remote(identity["path"], root, env, expected)
                for phase, metrics in rows:
                    emit({"type": "measurement", "mode": mode, "sample": sample, "phase": phase, **metrics})
        emit({"type": "completion", "complete": True})


if __name__ == "__main__":
    main()
