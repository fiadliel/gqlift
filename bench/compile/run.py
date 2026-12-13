#!/usr/bin/env python3
"""Run and report the maintained compile benchmarks through mise."""

import argparse
import json
import math
from pathlib import Path
import statistics
import sys


def read_metrics(path):
    try:
        result = json.loads(path.read_text())
    except json.JSONDecodeError as error:
        raise ValueError(f"{path}: {error.msg} at line {error.lineno}, column {error.colno}") from None

    def require(condition, detail):
        if not condition:
            raise ValueError(f"{path}: {detail}")

    require(isinstance(result, dict), "expected a metrics object")
    require(type(result.get("schema_version")) is int and result["schema_version"] == 1,
            "unsupported metrics schema")
    require(isinstance(result.get("suite"), str), "suite must be a string")
    require(result.get("status") in ("running", "passed", "failed"), "invalid run status")
    require(isinstance(result.get("metrics"), list), "metrics must be a list")
    require(result.get("failure") is None or isinstance(result["failure"], str),
            "failure must be a string")
    for index, metric in enumerate(result["metrics"]):
        label = f"metrics[{index}]"
        require(isinstance(metric, dict), f"{label} must be an object")
        for field in ("name", "unit"):
            require(isinstance(metric.get(field), str), f"{label}.{field} must be a string")
        require(isinstance(metric.get("dimensions"), dict), f"{label}.dimensions must be an object")
        samples = metric.get("samples")
        require(isinstance(samples, list), f"{label}.samples must be a list")
        for value in samples:
            try:
                valid = type(value) in (int, float) and math.isfinite(value)
            except OverflowError:
                valid = False
            require(valid, f"{label}.samples must contain finite numbers")
        for field in ("requested_samples", "successful_samples", "failed_samples", "skipped_samples"):
            value = metric.get(field)
            require(type(value) is int and value >= 0, f"{label}.{field} must be a nonnegative integer")
        require(metric["requested_samples"] > 0, f"{label}.requested_samples must be positive")
        require(metric["successful_samples"] == len(samples), f"{label}.successful_samples differs from samples")
    return result


def report(paths):
    failed = False
    found = set()
    for path in paths:
        candidates = ([path] if path.is_file() else [path / "metrics.json"]
                      if (path / "metrics.json").is_file() else sorted(path.rglob("metrics.json")))
        if not candidates:
            raise ValueError(f"no metrics.json under {path}")
        for candidate in candidates:
            if candidate.resolve() in found:
                continue
            found.add(candidate.resolve())
            result = read_metrics(candidate)
            print(f"{result['suite']}: {result['status']} — {candidate.parent}")
            print("metric | workload | median [min, max] | unit | valid/requested | failed | skipped")
            failed |= result["status"] != "passed"
            for metric in result["metrics"]:
                workload = ", ".join(f"{key}={value}" for key, value in metric["dimensions"].items())
                samples = metric["samples"]
                value = (f"{statistics.median(samples):.6g} [{min(samples):.6g}, {max(samples):.6g}]"
                         if samples else "no valid samples")
                failed |= (metric["failed_samples"] > 0 or
                           metric["successful_samples"] + metric["skipped_samples"] < metric["requested_samples"])
                print(f"{metric['name']} | {workload} | {value} | {metric['unit']} | "
                      f"{metric['successful_samples']}/{metric['requested_samples']} | "
                      f"{metric['failed_samples']} | {metric['skipped_samples']}")
            if result.get("failure"):
                print("Failure: " + result["failure"])
    return int(failed)


def main(argv=None):
    import compare
    import incremental
    import scaling

    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    suites = {}
    for name, module, help_text in (
        ("scaling", scaling, "measure schema shapes and independent edits"),
        ("compare", compare, "compare equivalent schemas across execution engines"),
        ("incremental", incremental, "measure split-file rebuilds and check generated file reuse"),
    ):
        child = commands.add_parser(name, help=help_text, description=module.__doc__)
        module.add_arguments(child)
        suites[name] = module, child
    reports = commands.add_parser("report", help="report saved metrics without running a compiler")
    reports.add_argument("paths", type=Path, nargs="+")
    args = parser.parse_args(argv)
    try:
        if args.command == "report":
            return report(args.paths)
        module, child = suites[args.command]
        return module.run_suite(args, child)
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
