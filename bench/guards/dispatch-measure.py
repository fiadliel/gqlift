#!/usr/bin/env python3
"""Measure frozen width probes in interleaved order with identical argv[0]."""

import argparse
import hashlib
import itertools
import json
from pathlib import Path
import statistics
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--variant", action="append", required=True, help="NAME=EXECUTABLE")
parser.add_argument("--rounds", type=int, default=6)
parser.add_argument("--warmup-ms", type=int, default=50)
parser.add_argument("--sample-ms", type=int, default=200)
parser.add_argument("--output", type=Path, required=True)
args = parser.parse_args()
variants = {name: Path(path).resolve() for name, path in (value.split("=", 1) for value in args.variant)}
assert len(variants) == len(args.variant), "duplicate variant"
cases = list(itertools.product(
    ("registered", "interpreted", "registered-budgeted", "interpreted-budgeted"),
    ("one", "few"), ("ready", "yield"),
))
samples = []
for round_index in range(args.rounds):
    order = list(variants)
    offset = round_index % len(order)
    order = order[offset:] + order[:offset]
    # Reverse between complete rotation cycles, keeping each position balanced.
    if (round_index // len(order)) % 2:
        order.reverse()
    for path, query, mode in cases:
        for variant in order:
            command = ["gqlift-dispatch-probe", "bench", path, query, mode, str(args.warmup_ms), str(args.sample_ms)]
            result = json.loads(subprocess.check_output(command, executable=variants[variant], text=True))
            measurement = result["measurement"]
            assert measurement["verified"]
            samples.append([round_index, variant, path, query, mode,
                            measurement["iterations"], measurement["elapsed_ns"], measurement["ns_per_query"]])
    print(f"round {round_index + 1}/{args.rounds}", flush=True)

summary = []
for path, query, mode in cases:
    medians = {variant: statistics.median(row[-1] for row in samples
               if row[1:5] == [variant, path, query, mode]) for variant in variants}
    summary.append({"path":path, "query":query, "resolver_mode":mode, "median_ns":medians})
report = {
    "rustc":subprocess.check_output(["rustc", "-Vv"], text=True),
    "argv0":"gqlift-dispatch-probe", "rounds":args.rounds,
    "warmup_ms":args.warmup_ms, "sample_ms":args.sample_ms,
    "binaries":{name:{"path":str(path), "sha256":hashlib.sha256(path.read_bytes()).hexdigest()}
                for name, path in variants.items()},
    "runner_sha256":hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
    "summary":summary,
    "sample_columns":["round", "variant", "path", "query", "resolver_mode", "iterations", "elapsed_ns", "ns_per_query"],
}
header = json.dumps(report, indent=2)
args.output.write_text(header[:-2] + ',\n  "samples": [\n    '
                       + ',\n    '.join(json.dumps(row, separators=(",", ":")) for row in samples)
                       + '\n  ]\n}\n')
for row in summary:
    print(row)
