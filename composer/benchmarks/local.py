"""Serial paired measurements with immutable binary and payload identities."""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import resource
import signal
import socket
import subprocess
import time

import fixtures

CLOCK = time.monotonic_ns
RULE_COUNTS = (0, 16, 64)
PHASES = {"build": ("fresh-build", "repeat-build"), "history": ("fresh-plan", "fresh-prepare", "repeat-plan", "repeat-prepare"),
          "rules": ("check", "build"), "dev": ("single-edit", "burst-delayed-readback", "interrupt")}


def terminate(child):
    # The owned process group may outlive a failed/reaped CLI leader.
    try:
        os.killpg(child.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        child.communicate(timeout=3)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.communicate(timeout=3)


def run_command(args, cwd, env, timeout=120):
    child = subprocess.Popen(list(map(str, args)), cwd=cwd, env=env, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, start_new_session=True)
    try:
        stdout, stderr = child.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        terminate(child)
        raise TimeoutError("benchmark child exceeded the observation deadline")
    return child.returncode, stdout, stderr


def binary_identity(binary, revision):
    binary = Path(binary).resolve(strict=True)
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("binary revision must be a complete Git commit")
    status, raw, _ = run_command([binary, "version", "--json"], binary.parent,
                                {"PATH": os.defpath, "LC_ALL": "C"})
    if status:
        raise ValueError("binary version command failed")
    identity = json.loads(raw)["tools"]
    if identity.get("source_revision") != revision:
        raise ValueError("binary source_revision differs; build with the documented revision ldflag")
    sha = fixtures.digest(binary.read_bytes())
    if identity.get("composer_sha256") != sha:
        raise ValueError("binary reported a different executable digest")
    return {"path": str(binary), "sha256": sha, "revision": revision, "tools": identity}


def object_count(root, env):
    values = dict(line.split(": ", 1) for line in fixtures.git(root, env, "count-objects", "-v").decode().splitlines())
    return int(values["count"]) + int(values["in-pack"])


def phase(binary, root, env, args, name, timed=True):
    log = root.parent / "observations" / name
    log.parent.mkdir(exist_ok=True)
    trace = log.with_suffix(".trace.jsonl")
    trace.write_text("")
    before_objects = object_count(root, env)
    before_cpu = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = CLOCK()
    status, stdout, stderr = run_command([binary, "--json", *args], root, {**env, "GIT_TRACE2_EVENT": str(trace)})
    elapsed = CLOCK() - started
    after_cpu = resource.getrusage(resource.RUSAGE_CHILDREN)
    log.with_suffix(".stdout.json").write_bytes(stdout)
    log.with_suffix(".stderr.txt").write_bytes(stderr)
    if status:
        raise RuntimeError(f"{name} exited {status}; inspect {log.with_suffix('.stderr.txt')}")
    result = json.loads(stdout)
    events = [json.loads(row) for row in trace.read_text().splitlines()]
    metrics = {"git_trace2_visible_starts": sum(row.get("event") == "start" for row in events),
               "local_git_object_delta": object_count(root, env) - before_objects,
               "exit": status, "observation_prefix": str(log)}
    if timed:
        metrics.update(ns=elapsed, child_user_seconds=after_cpu.ru_utime - before_cpu.ru_utime,
                       child_system_seconds=after_cpu.ru_stime - before_cpu.ru_stime)
        if isinstance(result.get("build"), dict):
            metrics["native_timings_ns"] = result["build"].get("timings_ns", {})
    return result, metrics


def verify_build(root, result, expected):
    out = Path(result["out"])
    if not out.is_relative_to(root) or out.is_symlink():
        raise ValueError("build output escaped its disposable consumer")
    actual_paths = {p.relative_to(out).as_posix() for p in out.rglob("*") if p.is_file()}
    if actual_paths != expected.keys() or fixtures.payloads(theme_input=out) != expected:
        raise ValueError("build bytes differ from the common expected theme")
    if any((out / name).stat().st_mode & 0o777 != 0o644 for name in expected):
        raise ValueError("build modes differ from the common expected theme")


def until(predicate, child):
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        if predicate(): return
        if child.poll() is not None: raise RuntimeError("development child exited before observation")
        time.sleep(.005)
    raise TimeoutError("development observation exceeded 120 seconds")


def local_preview_args(model, port):
    # v1 always starts the native renderer. v2 selects the same transport explicitly.
    preview = ["--preview", "local"] if model == "v2" else []
    return ["--json", "dev", "--execute", "--context", "benchmark", *preview, "--port", port]


def observe_dev(binary, root, env, expected, timed, model):
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = str(reservation.getsockname()[1])
    state, rows = Path(env["COMPOSER_BENCH_STATE"]), []
    log = root.parent / "dev.stderr.txt"
    with log.open("w") as stderr:
        child = subprocess.Popen([binary, *local_preview_args(model, port)],
                                 cwd=root, env=env, stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
        try:
            until(lambda: (state / "runtime").is_file() and "Theme Editor" in log.read_text(), child)
            runtime = Path((state / "runtime").read_text().strip()).absolute()
            if not runtime.is_relative_to(root): raise ValueError("dev runtime escaped fixture")
            verify_build(root, {"out": str(runtime)}, expected)
            key = next(p.relative_to(root / "src").as_posix() for p in sorted((root / "src/assets").rglob("*")) if p.is_file())
            original = (root / "src" / key).read_bytes()
            for name, edits in [("single-edit", 1), ("burst-delayed-readback", 4)]:
                if edits > 1: (state / "delay").touch()
                started = CLOCK()
                for i in range(edits):
                    data = original + f"\n/* benchmark {name} {i} */\n".encode()
                    (root / "src" / key).write_bytes(data)
                    if i + 1 < edits: time.sleep(.02)
                until(lambda: (runtime / key).read_bytes() == data, child)
                metrics = {"edits": edits, "fake_request_delay_ms": 120 if edits > 1 else 0}
                if timed: metrics["ns"] = CLOCK() - started
                rows.append((name, metrics))
                # Only the fake transport writes its receiver. Wait outside the
                # local timing boundary so the next edit starts settled.
                until(lambda: (state / "202/tree" / key).read_bytes() == data, child)
            started = CLOCK()
            child.send_signal(signal.SIGINT)
            stdout, _ = child.communicate(timeout=10)
            (root.parent / "dev.stdout.json").write_bytes(stdout)
            result = json.loads(stdout)
            if child.returncode != 130 or not result.get("ready"):
                raise RuntimeError("dev did not report ready followed by interrupt exit 130")
            metrics = {"exit": 130}
            if timed: metrics["ns"] = CLOCK() - started
            rows.append(("interrupt", metrics))
        finally:
            terminate(child)
    return rows


def sample(binary, model, directory, family, depth, rules, files, timed=True):
    root, env, expected, info = fixtures.setup(directory, model, depth, rules, files)
    if family == "dev":
        return observe_dev(binary, root, env, expected, timed, model), info
    rows = []
    if family in {"build", "rules"}:
        operations = [(name, "build") for name in PHASES[family]] if family == "build" else [("check", "check"), ("build", "build")]
        for name, operation in operations:
            result, metrics = phase(binary, root, env, [operation], name, timed)
            if operation == "build": verify_build(root, result, expected)
            rows.append((name, metrics))
    else:
        for temperature in ["fresh", "repeat"]:
            plan, metrics = phase(binary, root, env, ["deploy", "plan", "--mode", "connector"], temperature + "-plan", timed)
            rows.append((temperature + "-plan", metrics))
            prepared, metrics = phase(binary, root, env, ["deploy", "apply", "--plan", plan["plan"], "--execute"], temperature + "-prepare", timed)
            if prepared.get("git_push_attempted") or prepared.get("publish"):
                raise ValueError("history benchmark attempted a forbidden remote action")
            commit = prepared.get("prepared_commit", "")
            if not re.fullmatch(r"[0-9a-f]{40}", commit): raise ValueError("prepare did not produce a commit")
            parents = fixtures.git(root, env, "show", "-s", "--format=%P", commit).decode().split()
            if model == "v2" and len(parents) != 2:
                raise ValueError("candidate preparation did not retain two-parent lineage")
            metrics["prepared_parent_count"] = len(parents)
            rows.append((temperature + "-prepare", metrics))
    return rows, info


def comparison(family):
    return "same-payload" if family in {"build", "dev"} else "different-semantics"


def side_order(sample_number):
    return ("baseline", "candidate") if sample_number % 2 else ("candidate", "baseline")


def cases(families, histories, rules):
    return [(family, depth, 0) for family in families if family != "rules" for depth in histories] + (
        [("rules", 0, count) for count in rules] if "rules" in families else [])


def parse_ints(value, allowed):
    result = [int(v) for v in value.split(",")]
    if len(result) != len(set(result)) or any(v not in allowed for v in result):
        raise argparse.ArgumentTypeError("invalid or duplicate workload value")
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--baseline-revision", required=True)
    parser.add_argument("--baseline-model", choices=("v1", "v2"), default="v2")
    parser.add_argument("--candidate-revision", required=True)
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--scale", choices=["small", "large"], default="small")
    parser.add_argument("--theme-input", type=Path)
    parser.add_argument("--families", default="build,dev,history,rules")
    parser.add_argument("--histories", default="0,100,1000")
    parser.add_argument("--rules", default="0,16,64")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--probe", action="store_true", help="adapter verification only; emits no timings")
    args = parser.parse_args()
    if args.samples < 3 and not args.probe: parser.error("formal measurements require at least three paired samples")
    families = args.families.split(",")
    if len(set(families)) != len(families) or not set(families) <= PHASES.keys(): parser.error("unknown or duplicate family")
    workload = cases(families, parse_ints(args.histories, fixtures.HISTORY_DEPTHS), parse_ints(args.rules, RULE_COUNTS))
    identities = {"baseline": binary_identity(args.baseline, args.baseline_revision),
                  "candidate": binary_identity(args.candidate, args.candidate_revision)}
    if identities["baseline"]["tools"]["go"] != identities["candidate"]["tools"]["go"]:
        raise ValueError("paired binaries must use the same Go toolchain")
    files = fixtures.payloads(args.scale, args.theme_input)
    if args.out.exists() or args.out.is_symlink(): raise ValueError("output must be a new regular path")
    out_path = args.out.resolve()
    work = out_path.with_name(out_path.name + ".samples")
    work.mkdir(parents=True, exist_ok=False)
    count = 1 if args.probe else args.samples
    metadata = {"type": "metadata", "schema": 2, "mode": "adapter-probe" if args.probe else "paired-measurement",
                "baseline_model": args.baseline_model, "samples": count, "input": "external-theme" if args.theme_input else args.scale,
                "payload": fixtures.inventory(files), "binaries": identities,
                "workloads": workload, "expected_measurements": count * 2 * sum(len(PHASES[f]) for f, _, _ in workload),
                "environment": {"platform": platform.platform(), "python": platform.python_version(), "cpus": os.cpu_count(),
                                "git": subprocess.check_output(["git", "--version"], text=True).strip()},
                "cache_policy": "fresh consumer per sample; OS page cache retained; no cache flushing",
                "tolerance_percent": 10, "network": "fake-Shopify; local-Git; loopback only"}
    measurements = 0
    with out_path.open("x") as out:
        def emit(row):
            out.write(json.dumps(row, sort_keys=True) + "\n"); out.flush()
        emit(metadata)
        for index in range(count):
            for family, depth, rule_count in workload:
                for side in side_order(index + 1):
                    model = args.baseline_model if side == "baseline" else "v2"
                    identity = identities[side]
                    if fixtures.digest(Path(identity["path"]).read_bytes()) != identity["sha256"]:
                        raise ValueError("binary changed during measurement")
                    directory = work / f"{index+1}-{family}-{depth}-{rule_count}-{side}"
                    base = {"type": "measurement", "sample": index + 1, "side": side, "model": model,
                            "family": family, "history": depth, "rules": rule_count, "revision": identity["revision"],
                            "binary_sha256": identity["sha256"], "load_average": os.getloadavg(),
                            "comparison": comparison(family)}
                    try:
                        rows, info = sample(identity["path"], model, directory, family, depth, rule_count, files, not args.probe)
                    except Exception as exc:
                        emit({**base, "type": "error", "error": str(exc), "fixture": str(directory)})
                        emit({"type": "completion", "complete": False, "measurements": measurements})
                        raise
                    for name, metrics in rows:
                        emit({**base, "phase": name, "payload_sha256": info["payload"]["sha256"],
                              "expected_sha256": info["expected"]["sha256"], "receiver_head": info["receiver_head"],
                              "fake_shopify_sha256": info["fake_shopify_sha256"],
                              "control_sha256": info["control_inventory"]["sha256"],
                              "overlay_sha256": info["overlay_inventory"]["sha256"],
                              "control_files": info["control_inventory"]["files"], "control_bytes": info["control_inventory"]["bytes"],
                              "overlay_files": info["overlay_inventory"]["files"], "overlay_bytes": info["overlay_inventory"]["bytes"], **metrics})
                        measurements += 1
            print(f"completed paired {'probe' if args.probe else 'sample'} {index+1}", flush=True)
        emit({"type": "completion", "complete": True, "measurements": measurements})


if __name__ == "__main__":
    main()
