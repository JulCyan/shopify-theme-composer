"""Compare two immutable v2 binaries with identical local/fake-remote endpoints."""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess

import dev_modes
import fixtures
import local


PHASES = local.PHASES["dev"]
ENDPOINTS = {"local": "runtime-bytes", "remote": "independent-fake-receiver-bytes"}
FIXTURE_FIELDS = ("payload_sha256", "expected_sha256", "receiver_head", "fake_shopify_sha256",
                  "control_sha256", "overlay_sha256")


def choices(value, allowed):
    selected = value.split(",")
    if not selected or len(set(selected)) != len(selected) or not set(selected) <= set(allowed):
        raise argparse.ArgumentTypeError("unknown or duplicate workload value")
    return selected


def sequence(samples, histories, modes):
    for sample in range(1, samples + 1):
        for history in histories:
            for mode in modes:
                for side in local.side_order(sample):
                    for phase in PHASES:
                        yield sample, history, mode, side, phase


def validate_terminal(status, pending_count):
    if type(pending_count) is not int or pending_count < 0:
        raise ValueError("missing or invalid terminal pending count")
    if status not in ("succeeded", "incomplete"):
        raise ValueError("unexpected terminal run status")
    if ((status == "succeeded" and pending_count != 0)
            or (status == "incomplete" and pending_count == 0)):
        raise ValueError(f"terminal status {status} conflicts with pending_count={pending_count}")


def terminal_outcome(root):
    result = json.loads((root.parent / "dev.stdout.json").read_text())
    if not isinstance(result, dict) or result.get("code") != "interrupted":
        raise ValueError("dev must report code=interrupted")
    if not isinstance(result.get("run"), dict) or "pending_paths" not in result:
        raise ValueError("dev must report its terminal run and pending paths")
    pending = result["pending_paths"]
    if pending is None:
        pending = []
    if not isinstance(pending, list) or any(not isinstance(path, str) or not path for path in pending):
        raise ValueError("invalid terminal pending paths")
    status, count = result["run"].get("status"), len(pending)
    validate_terminal(status, count)
    return {"terminal_status": status, "pending_count": count}


def summarize(rows):
    if (not rows or type(rows[0].get("schema")) is not int or rows[0]["schema"] not in (1, 2)
            or rows[0].get("mode") != "v2-feedback-comparison"):
        raise ValueError("expected a complete v2 feedback comparison")
    meta, complete = rows[0], rows[-1]
    if type(meta.get("samples")) is not int or meta["samples"] < 3:
        raise ValueError("at least three samples are required")
    if (meta.get("network") != "fake-Shopify; local-Git; loopback only"
            or meta.get("tolerance_percent") != 10):
        raise ValueError("unexpected measurement protocol")
    histories, modes = meta["histories"], meta["preview_modes"]
    if (not histories or len(set(histories)) != len(histories)
            or any(type(h) is not int or h not in fixtures.HISTORY_DEPTHS for h in histories)
            or not modes or len(set(modes)) != len(modes) or not set(modes) <= ENDPOINTS.keys()):
        raise ValueError("invalid declared workload")
    expected = list(sequence(meta["samples"], histories, modes))
    measurements = rows[1:-1]
    if (complete != {"type": "completion", "complete": True, "measurements": len(expected)}
            or len(measurements) != len(expected)):
        raise ValueError("incomplete or duplicated measurement matrix")
    identities = meta["binaries"]
    if set(identities) != {"baseline", "candidate"}:
        raise ValueError("expected two immutable binaries")
    for identity in identities.values():
        for field, length in [("revision", 40), ("sha256", 64)]:
            if not re.fullmatch("[0-9a-f]{" + str(length) + "}", identity.get(field, "")):
                raise ValueError("invalid binary identity")
    if identities["baseline"]["tools"]["go"] != identities["candidate"]["tools"]["go"]:
        raise ValueError("different Go toolchains")
    fixture_by_history, groups = {}, {}
    missing_terminal = False
    for row, key in zip(measurements, expected):
        sample, history, mode, side, phase = key
        if (row.get("type") != "measurement" or row.get("model") != "v2"
                or tuple(row.get(k) for k in ("sample", "history", "preview_mode", "side", "phase")) != key
                or row.get("endpoint") != ("process-exit" if phase == "interrupt" else ENDPOINTS[mode])):
            raise ValueError("unexpected order, model or endpoint")
        identity = identities[side]
        if row.get("revision") != identity["revision"] or row.get("binary_sha256") != identity["sha256"]:
            raise ValueError("binary changed during measurement")
        if type(row.get("ns")) is not int or row["ns"] <= 0:
            raise ValueError("missing or invalid duration")
        fixture = tuple(row.get(field) for field in FIXTURE_FIELDS)
        for field, value in zip(FIXTURE_FIELDS, fixture):
            if field == "receiver_head":
                valid = value == "" if history == 0 else bool(re.fullmatch("[0-9a-f]{40}", value or ""))
            else:
                valid = bool(re.fullmatch("[0-9a-f]{64}", value or ""))
            if not valid:
                raise ValueError("invalid fixture identity")
        if fixture[0] != meta["payload"]["sha256"]:
            raise ValueError("payload differs from the declared fixture")
        if fixture_by_history.setdefault(history, fixture) != fixture:
            raise ValueError("paired fixtures differ")
        if phase == "interrupt":
            if row.get("exit") != 130:
                raise ValueError("unexpected interrupt outcome")
            if meta["schema"] == 1 and "terminal_status" not in row and "pending_count" not in row:
                missing_terminal = True
            else:
                validate_terminal(row.get("terminal_status"), row.get("pending_count"))
        groups.setdefault((history, mode, phase), {}).setdefault(side, []).append(row["ns"])
    lines = ["| 历史 | 模式 / 端点 | 阶段 | 基线中位 ms | 候选中位 ms | 变化 | 判定 |",
             "|---:|---|---|---:|---:|---:|---|"]
    for (history, mode, phase), sides in groups.items():
        before = statistics.median(sides["baseline"]) / 1e6
        after = statistics.median(sides["candidate"]) / 1e6
        delta = (after / before - 1) * 100
        result = "退步超过容差" if delta > 10 else "改善超过容差" if delta < -10 else "容差内"
        endpoint = "process-exit" if phase == "interrupt" else ENDPOINTS[mode]
        lines.append(f"| {history} | {mode} / {endpoint} | {phase} | {before:.3f} | {after:.3f} | {delta:+.1f}% | {result} |")
    if missing_terminal:
        lines.extend(["", "旧 schema 1 缺少终态记录：此表仅比较耗时，停止终态未校验。"])
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--baseline-revision", required=True)
    parser.add_argument("--candidate-revision", required=True)
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--histories", default="0,100,1000")
    parser.add_argument("--modes", default="local,remote")
    parser.add_argument("--scale", choices=["small", "large"], default="small")
    parser.add_argument("--theme-input", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--probe", action="store_true", help="one adapter check per condition; no timing output")
    args = parser.parse_args()
    if args.samples < 3 and not args.probe:
        parser.error("at least three alternating samples are required")
    histories = local.parse_ints(args.histories, fixtures.HISTORY_DEPTHS)
    modes = choices(args.modes, ENDPOINTS)
    identities = {"baseline": local.binary_identity(args.baseline, args.baseline_revision),
                  "candidate": local.binary_identity(args.candidate, args.candidate_revision)}
    if identities["baseline"]["tools"]["go"] != identities["candidate"]["tools"]["go"]:
        raise ValueError("paired binaries must use the same Go toolchain")
    files = fixtures.payloads(args.scale, args.theme_input)
    if args.out.exists() or args.out.is_symlink():
        raise ValueError("output must be a new regular path")
    out_path = args.out.resolve()
    work = out_path.with_name(out_path.name + ".samples")
    work.mkdir(parents=True, exist_ok=False)
    samples = 1 if args.probe else args.samples
    recorded = []
    with out_path.open("x") as out:
        def emit(row):
            recorded.append(row)
            print(json.dumps(row, sort_keys=True), file=out, flush=True)
        emit({"type": "metadata", "schema": 2,
              "mode": "adapter-probe" if args.probe else "v2-feedback-comparison",
              "samples": samples, "histories": histories, "preview_modes": modes,
              "input": "external-theme" if args.theme_input else args.scale,
              "payload": fixtures.inventory(files), "binaries": identities,
              "tolerance_percent": 10, "network": "fake-Shopify; local-Git; loopback only",
              "cache_policy": "fresh consumer per sample; OS page cache retained",
              "environment": {"platform": platform.platform(), "python": platform.python_version(),
                              "cpus": os.cpu_count(),
                              "git": subprocess.check_output(["git", "--version"], text=True).strip()}})
        measured = 0
        for sample in range(1, samples + 1):
            for history in histories:
                for mode in modes:
                    for side in local.side_order(sample):
                        identity = identities[side]
                        if fixtures.digest(Path(identity["path"]).read_bytes()) != identity["sha256"]:
                            raise ValueError("binary changed during measurement")
                        directory = work / f"{sample}-{history}-{mode}-{side}"
                        try:
                            root, env, expected, info = fixtures.setup(directory, "v2", history, 0, files)
                            rows = (local.observe_dev(identity["path"], root, env, expected, not args.probe, "v2")
                                    if mode == "local" else dev_modes.remote(identity["path"], root, env, expected))
                            terminal = terminal_outcome(root)
                        except Exception as error:
                            emit({"type": "error", "sample": sample, "history": history, "preview_mode": mode,
                                  "side": side, "fixture": str(directory), "error": str(error)})
                            emit({"type": "completion", "complete": False, "measurements": measured})
                            raise
                        for phase, metrics in rows:
                            if phase == "interrupt":
                                metrics = {**metrics, **terminal}
                            if args.probe:
                                metrics.pop("ns", None)
                            emit({"type": "measurement", "sample": sample, "history": history,
                                  "preview_mode": mode, "side": side, "phase": phase, "model": "v2",
                                  "endpoint": "process-exit" if phase == "interrupt" else ENDPOINTS[mode],
                                  "revision": identity["revision"], "binary_sha256": identity["sha256"],
                                  "payload_sha256": info["payload"]["sha256"],
                                  "expected_sha256": info["expected"]["sha256"],
                                  "receiver_head": info["receiver_head"],
                                  "fake_shopify_sha256": info["fake_shopify_sha256"],
                                  "control_sha256": info["control_inventory"]["sha256"],
                                  "overlay_sha256": info["overlay_inventory"]["sha256"], **metrics})
                            measured += 1
            print(f"completed paired {'probe' if args.probe else 'sample'} {sample}", flush=True)
        emit({"type": "completion", "complete": True, "measurements": measured})
    if not args.probe:
        print(summarize(recorded))


if __name__ == "__main__":
    main()
