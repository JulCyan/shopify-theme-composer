"""Observe native timings and Git Trace2 without patching either product's source."""
import argparse
import json
from pathlib import Path

import fixtures
import local


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--model", choices=["v1", "v2"], required=True)
    parser.add_argument("--family", choices=local.PHASES, default="history")
    parser.add_argument("--history", type=int, choices=fixtures.HISTORY_DEPTHS, default=1000)
    parser.add_argument("--rules", type=int, choices=local.RULE_COUNTS, default=0)
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--scale", choices=["small", "large"], default="small")
    parser.add_argument("--theme-input", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.samples < 3: parser.error("at least three diagnostic observations are required")
    identity = local.binary_identity(args.binary, args.revision)
    files = fixtures.payloads(args.scale, args.theme_input)
    if args.out.exists() or args.out.is_symlink(): raise ValueError("output must be a new regular path")
    out_path = args.out.resolve()
    work = out_path.with_name(out_path.name + ".samples")
    work.mkdir(parents=True, exist_ok=False)
    with out_path.open("x") as out:
        out.write(json.dumps({"type": "diagnostic-metadata", "schema": 2, "binary": identity,
                              "payload": fixtures.inventory(files), "model": args.model,
                              "limitations": "unmodified CLI timers and Trace2-visible starts only; registry reads omit Trace2; no filesystem syscall counters"}) + "\n")
        for index in range(args.samples):
            if fixtures.digest(Path(identity["path"]).read_bytes()) != identity["sha256"]:
                raise ValueError("binary changed during diagnostic observations")
            rows, _ = local.sample(identity["path"], args.model, work / str(index + 1), args.family,
                                   args.history, args.rules, files)
            for phase, metrics in rows:
                out.write(json.dumps({"type": "diagnostic", "sample": index + 1, "phase": phase,
                                      "model": args.model, "family": args.family, "history": args.history,
                                      "rules": args.rules, **metrics}) + "\n")
            out.flush()


if __name__ == "__main__":
    main()
