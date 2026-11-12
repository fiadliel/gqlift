#!/usr/bin/env python3
"""Measure first-use annotation initialization in fresh schema-width processes."""

import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--disabled", required=True, type=Path)
parser.add_argument("--enabled", required=True, type=Path)
parser.add_argument("--rounds", type=int, default=16)
parser.add_argument("--output", required=True, type=Path)
args = parser.parse_args()
variants = {"disabled": args.disabled.resolve(), "enabled": args.enabled.resolve()}
samples = []
for index in range(args.rounds):
    for variant in (list(variants) if index % 2 == 0 else list(reversed(variants))):
        run = subprocess.run(["gqlift-guard-width-probe"], executable=variants[variant],
                             text=True, capture_output=True, check=True)
        data = json.loads(run.stdout)
        assert all(result["measurements"]["verified"] for result in data["results"])
        samples.append({"round": index, "variant": variant, "fields": data["declared_fields"],
                        **data["annotations"]})
assert len({json.dumps(sample["cold_allocations"], sort_keys=True) for sample in samples}) == 1
summary = {variant: {"median_cold_ns": statistics.median(sample["cold_ns"] for sample in samples if sample["variant"] == variant),
                     "min_cold_ns": min(sample["cold_ns"] for sample in samples if sample["variant"] == variant),
                     "max_cold_ns": max(sample["cold_ns"] for sample in samples if sample["variant"] == variant)}
           for variant in variants}
report = {"argv0": "gqlift-guard-width-probe", "rounds": args.rounds,
          "binary_sha256": {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in variants.items()},
          "harness_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
          "summary": summary, "samples": samples}
args.output.write_text(json.dumps(report, indent=2) + "\n")
print(json.dumps(summary, indent=2))
