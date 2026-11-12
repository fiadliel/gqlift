#!/usr/bin/env python3
"""Compare already-built variants with matched argv[0], interleaved orders, no builds."""
import argparse
import hashlib
import itertools
import json
from pathlib import Path
import statistics
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
for variant in ("disabled", "request", "annotations"):
    parser.add_argument(f"--{variant}", required=True, type=Path)
parser.add_argument("--rounds", type=int, default=6)
parser.add_argument("--warmup-ms", type=int, default=50)
parser.add_argument("--sample-ms", type=int, default=200)
parser.add_argument("--output", required=True, type=Path)
args = parser.parse_args()
variants = {name: getattr(args, name).resolve() for name in ("disabled", "request", "annotations")}
cases = list(itertools.product(
    ("registered", "interpreted", "registered-budgeted", "interpreted-budgeted"),
    ("control", "wide", "conditional", "deep"),
    ("ready", "yield"),
))
samples = []
for round_index in range(args.rounds):
    order = list(variants)
    offset = round_index % len(order)
    order = order[offset:] + order[:offset]
    if round_index % 2:
        order.reverse()
    for path, query, mode in cases:
        for variant in order:
            command = ["gqlift-guard-probe", path, query, "1", mode, str(args.warmup_ms), str(args.sample_ms)]
            output = subprocess.run(command, executable=variants[variant], check=True, capture_output=True, text=True)
            sample = json.loads(output.stdout)
            assert sample["verified"]
            samples.append({"round": round_index, "variant": variant, **sample})
    print(f"round {round_index + 1}/{args.rounds}", flush=True)

summary = []
for path, query, mode in cases:
    medians = {}
    for variant in variants:
        values = [sample["measurement"]["ns_per_query"] for sample in samples
                  if (sample["variant"], sample["path"], sample["query"], sample["resolver_mode"]) == (variant, path, query, mode)]
        medians[variant] = statistics.median(values)
    summary.append({"path": path, "query": query, "resolver_mode": mode,
                    "median_ns": medians,
                    "change_percent": {name: (value / medians["disabled"] - 1) * 100
                                       for name, value in medians.items() if name != "disabled"}})

root = Path(__file__).resolve().parent
report = {
    "rustc": subprocess.check_output(["rustc", "-Vv"], text=True),
    "argv0": "gqlift-guard-probe", "rounds": args.rounds,
    "warmup_ms": args.warmup_ms, "sample_ms": args.sample_ms,
    "binaries": {name: {"path": str(path), "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}
                 for name, path in variants.items()},
    "sources_sha256": {str(path.relative_to(root)): hashlib.sha256(path.read_bytes()).hexdigest()
                       for path in (root / "Cargo.toml", root / "Cargo.lock", root / "build.rs", root / "schema.graphql", root / "operations.graphql", root / "src/main.rs", root / "measure.py")},
    "summary": summary, "samples": samples,
}
args.output.write_text(json.dumps(report, indent=2) + "\n")
for row in summary:
    if row["resolver_mode"] == "ready":
        print(row)
