"""Reject incomplete or mismatched samples before reporting medians."""
from collections import defaultdict
import json
from pathlib import Path
import re
import statistics
import sys

import fixtures
import local


def require_sha256(value, field):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{64}", value):
        raise ValueError("invalid SHA-256: " + field)


def require_commit(value, field):
    if not isinstance(value, str) or not re.fullmatch(r"[0-9a-f]{40}", value) or value == "0" * 40:
        raise ValueError("invalid fixture commit OID: " + field)


def validate(rows):
    if not rows or rows[0].get("type") != "metadata" or rows[0].get("schema") != 2:
        raise ValueError("expected benchmark schema 2 metadata")
    meta = rows[0]
    if meta.get("mode") != "paired-measurement" or type(meta.get("samples")) is not int or meta["samples"] < 3:
        raise ValueError("probes and fewer than three pairs cannot establish performance")
    if rows[-1].get("type") != "completion" or not rows[-1].get("complete"):
        raise ValueError("benchmark did not complete; retain failures and inspect the samples")
    if any(row.get("type") == "error" for row in rows):
        raise ValueError("benchmark contains a failed observation")
    # Earlier schema 2 reports used a v1 baseline without a model field.
    baseline_model = meta.get("baseline_model", "v1")
    if baseline_model not in ("v1", "v2"):
        raise ValueError("unknown baseline model")
    for side in ("baseline", "candidate"):
        identity = meta["binaries"][side]
        require_sha256(identity.get("sha256"), side + " binary")
        require_commit(identity.get("revision"), side + " revision")
    require_sha256(meta["payload"].get("sha256"), "payload")
    measurements = [row for row in rows if row.get("type") == "measurement"]
    supported = local.cases(local.PHASES, fixtures.HISTORY_DEPTHS, local.RULE_COUNTS)
    workloads = []
    for workload in meta["workloads"]:
        if not isinstance(workload, (tuple, list)) or len(workload) != 3:
            raise ValueError("invalid workload dimensions")
        family, depth, rules = workload
        if type(depth) is not int or type(rules) is not int or (family, depth, rules) not in supported:
            raise ValueError("unsupported workload dimensions")
        workloads.append((family, depth, rules))
    if not workloads or len(set(workloads)) != len(workloads):
        raise ValueError("empty or duplicate workloads")
    expected = [(sample, side, family, depth, rules, phase)
                for sample in range(1, meta["samples"] + 1) for family, depth, rules in workloads
                for side in local.side_order(sample) for phase in local.PHASES[family]]
    if len(measurements) != len(expected) or meta["expected_measurements"] != len(expected) or rows[-1]["measurements"] != len(expected):
        raise ValueError("incomplete or duplicate benchmark matrix")
    inputs = {}
    for row, wanted in zip(measurements, expected):
        sample, side, family, depth, rules, phase = wanted
        actual = (row["sample"], row["side"], row["family"], row["history"], row["rules"], row["phase"])
        if actual != wanted or any(type(row[field]) is not int for field in ("sample", "history", "rules")):
            raise ValueError("measurement does not match the scheduled alternating pair and phase")
        if row.get("comparison") != local.comparison(family):
            raise ValueError("comparison does not match family")
        identity = meta["binaries"][row["side"]]
        if row["revision"] != identity["revision"] or row["binary_sha256"] != identity["sha256"]:
            raise ValueError("binary identity drift inside samples")
        if row["model"] != (baseline_model if row["side"] == "baseline" else "v2"):
            raise ValueError("fixture model does not match side")
        if row["payload_sha256"] != meta["payload"]["sha256"] or type(row.get("ns")) is not int or row["ns"] <= 0:
            raise ValueError("payload mismatch or missing positive measurement")
        # One JSONL contains one theme. Receiver history only varies by depth,
        # replacement bytes by rule count, and governance controls by model too.
        for field, scope in [("fake_shopify_sha256", ()), ("receiver_head", (depth,)),
                             ("expected_sha256", (rules,)), ("overlay_sha256", (rules,)),
                             ("control_sha256", (row["model"], rules))]:
            value = row.get(field)
            if field == "receiver_head":
                if depth:
                    require_commit(value, field)
                elif value != "":
                    raise ValueError("zero history requires an empty receiver HEAD")
            else:
                require_sha256(value, field)
            if inputs.setdefault((field, *scope), row[field]) != row[field]:
                raise ValueError("fixture identity drift: " + field)
    return meta, measurements


def summarize(rows):
    meta, measurements = validate(rows)
    groups = defaultdict(lambda: defaultdict(list))
    for row in measurements:
        key = (row["family"], row["history"], row["rules"], row["phase"])
        groups[key][row["side"]].append(row["ns"] / 1e6)
    lines = [f"输入 `{meta['input']}`：{meta['payload']['files']} 文件；两侧各 {meta['samples']} 次，容差 ±10%。",
             "", "| 维度 | 历史 | 规则 | 阶段 | 基线中位 [范围] ms | 候选中位 [范围] ms | 变化与边界 |",
             "|---|---:|---:|---|---:|---:|---|"]
    for key, sides in sorted(groups.items()):
        a, b = sides["baseline"], sides["candidate"]
        if len(a) != meta["samples"] or len(b) != meta["samples"]:
            raise ValueError("insufficient observations for this median")
        def cell(values): return f"{statistics.median(values):.2f} [{min(values):.2f}–{max(values):.2f}]"
        if local.comparison(key[0]) == "different-semantics":
            difference = "不可直接对比：执行语义不同"
        else:
            change = (statistics.median(b) / statistics.median(a) - 1) * 100
            difference = f"{change:+.1f}%；" + ("容差内" if abs(change) <= 10 else "超出容差，需解释")
        lines.append("| " + " | ".join(map(str, (*key, cell(a), cell(b), difference))) + " |")
    lines.extend(["", "构建/本地反馈为相同 payload 的成本对照；两侧各自执行完整治理检查。history 与 rules 不输出加速比例。",
                  "Trace2 可见启动数、对象增量及原生阶段时间保留在原始 JSONL；两个版本不同名称的原生阶段不相加或互相冒充。",
                  "这些样本不包含真实 Shopify 网络、浏览器可见时间或长期治理 lineage 的等价基线。"])
    return "\n".join(lines)


if __name__ == "__main__":
    for filename in sys.argv[1:]:
        print(summarize([json.loads(line) for line in Path(filename).read_text().splitlines()]))
