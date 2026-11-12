#!/usr/bin/env python3
"""Gqlift fixed REST endpoints versus direct Axum handlers, with process CPU accounting."""

import argparse
import csv
import datetime
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import urllib.parse

import process_cpu
import run as bench

ROOT = bench.ROOT
BUILD = ["cargo", "build", "-p", "gqlift-bench-http", "--features", "server,async-graphql-server",
         "--release", "--bin", "rest-server"]
HEADERS = {"Content-Type": "application/json", "Accept": "application/json"}


def measured(args, body_path, output, server):
    before = process_cpu.read(server.pid)
    result = bench.measure(args, body_path, output, args.duration)
    after = process_cpu.read(server.pid)
    summary_path = output / "summary.json"
    summary = json.loads(summary_path.read_text())
    if result["passed"]:
        summary["server_cpu"] = process_cpu.delta(before, after, summary["requests"], summary["duration_s"])
        bench.write_json(summary_path, summary)
    return result


def run_case(options, output, implementation, method, source):
    label = implementation + "-" + method.lower()
    output.mkdir()
    fixture = json.loads(source.read_text())
    base = bench.managed_url("http://127.0.0.1:3000", True)
    url = base + fixture["path"]
    parsed = urllib.parse.urlsplit(base)
    load = ["--rate", options.rate] if options.rate else ["--closed"]
    args = bench.parser().parse_args([
        "run", "--url", url, "--label", label, "--zrk", options.zrk, *load,
        "--connections", str(options.connections), "--threads", str(options.threads),
        "--warmup", options.warmup, "--duration", options.duration, "--repeats", str(options.repeats),
    ])
    args.method, args.headers = method, HEADERS
    body = json.dumps(fixture["request"], separators=(",", ":")).encode()
    body_path = output / "request.json"
    body_path.write_bytes(body)
    bench.write_json(output / "workload.json", fixture)
    manifest = {"target": label, "implementation": implementation, "method": method,
                "url": url, "workload_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
                "started_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                "server_threads": options.server_threads,
                "settings": {key: getattr(args, key) for key in (
                    "rate", "closed", "connections", "threads", "duration", "warmup", "repeats")},
                "runs": [], "passed": False}
    server = None
    try:
        env = dict(os.environ, GQLIFT_ADDR=parsed.netloc, GQLIFT_REST_MODE=implementation,
                   GQLIFT_SERVER_THREADS=str(options.server_threads))
        with (output / "server.log").open("w") as log:
            server = subprocess.Popen([str(ROOT / "target/release/rest-server")], cwd=ROOT,
                                      env=env, stdout=log, stderr=subprocess.STDOUT)
        manifest["server_pid"] = server.pid
        check = lambda **kw: bench.validate(url, body, fixture["expected"], method=method, headers=HEADERS, **kw)
        bench.wait_ready(url, body, fixture["expected"], server, 10, method=method, headers=HEADERS)
        check(capture_to=output / "response.json")
        # Fail before timing if this OS cannot account for the owned server process.
        process_cpu.read(server.pid)
        if args.warmup != "0":
            manifest["warmup_run"] = bench.measure(args, body_path, output / "warmup", args.warmup)
            if not manifest["warmup_run"]["passed"]:
                raise RuntimeError("REST warmup failed; inspect " + str(output / "warmup"))
            check()
        for index in range(args.repeats):
            check()
            result = measured(args, body_path, output / ("run-%02d" % (index + 1)), server)
            manifest["runs"].append(result)
            check()
            if not result["passed"]:
                raise RuntimeError("REST measurement failed; inspect " + str(output / result["path"]))
        manifest["passed"] = True
    except BaseException as error:
        manifest["failure"] = str(error) or type(error).__name__
        raise
    finally:
        bench.stop_server(server)
        manifest["finished_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        bench.write_json(output / "manifest.json", manifest)


def report(output):
    rows = []
    for path in sorted(output.glob("*/manifest.json")):
        manifest = json.loads(path.read_text())
        samples = [json.loads((path.parent / r["path"] / "summary.json").read_text()) for r in manifest["runs"]]
        if not samples or not manifest["passed"]:
            continue
        rows.append({"target": manifest["target"], "method": manifest["method"],
                     "rps": statistics.median(s["achieved_rate"] for s in samples),
                     "rps_min": min(s["achieved_rate"] for s in samples),
                     "rps_max": max(s["achieved_rate"] for s in samples),
                     "p50_ms": statistics.median(s["latency_us"]["p50"] for s in samples) / 1000,
                     "p99_ms": statistics.median(s["latency_us"]["p99"] for s in samples) / 1000,
                     "server_cpu_us_per_request": statistics.median(s["server_cpu"]["microseconds_per_request"] for s in samples),
                     "server_average_cores": statistics.median(s["server_cpu"]["average_cores"] for s in samples),
                     "rate_ratio": None if manifest["settings"]["closed"] else statistics.median(s["rate_ratio"] for s in samples),
                     "runs": len(samples)})
    bench.write_json(output / "summary.json", rows)
    if rows:
        with (output / "summary.csv").open("w", newline="") as handle:
            writer = csv.DictWriter(handle, fieldnames=list(rows[0]))
            writer.writeheader()
            writer.writerows(rows)
    print("\ntarget | req/s median [min,max] | p50/p99 ms | server CPU us/request | average CPU cores", flush=True)
    for row in rows:
        print("%s | %.0f [%.0f,%.0f] | %.3f/%.3f | %.2f | %.2f" % (
            row["target"], row["rps"], row["rps_min"], row["rps_max"], row["p50_ms"], row["p99_ms"],
            row["server_cpu_us_per_request"], row["server_average_cores"]), flush=True)


def parser():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--no-build", action="store_true")
    cli.add_argument("--zrk", default="zrk")
    cli.add_argument("--rate", type=bench.rate, help="open-loop offered RPS (or START:END); default closed loop")
    cli.add_argument("--connections", type=bench.positive, default=32)
    cli.add_argument("--threads", type=bench.positive, default=2)
    cli.add_argument("--server-threads", type=bench.positive, default=1)
    cli.add_argument("--duration", default="10s")
    cli.add_argument("--warmup", default="3s")
    cli.add_argument("--repeats", type=bench.positive, default=3)
    cli.add_argument("--method", choices=("GET", "POST"), help="run one method instead of both")
    cli.add_argument("--output", type=Path, default=ROOT / "target/http-bench" / datetime.datetime.now().strftime("rest-%Y%m%d-%H%M%S-%f"))
    return cli


def main():
    try:
        options = parser().parse_args()
        if options.connections < options.threads:
            raise ValueError("connections must be at least generator threads")
        # Resolve now so every sample records and invokes the same executable.
        selected = shutil.which(options.zrk)
        if selected is None:
            raise ValueError("load generator not found: " + options.zrk)
        # Preserve argv[0] for symlink-based multicall executables such as mise shims.
        options.zrk = str(Path(selected).absolute())
        version = bench.command_output([options.zrk, "--version"])
        if version["exit_code"] or version["stdout"] != "zrk 3.0.0":
            raise ValueError("expected zrk 3.0.0: " + repr(version))
        output = options.output.resolve()
        output.mkdir(parents=True, exist_ok=False)
        print("REST comparison artifacts: " + str(output), flush=True)
        if not options.no_build:
            print("Building: " + " ".join(BUILD), flush=True)
            with (output / "build.log").open("w") as log:
                subprocess.run(BUILD, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
        binary = ROOT / "target/release/rest-server"
        source = ({"revision": bench.command_output(["jj", "log", "-r", "@", "--no-graph", "-T", "commit_id"]),
                   "diff": bench.command_output(["jj", "diff", "--git"])}
                  if (ROOT / ".jj").exists() else {"note": "No Jujutsu checkout; executable hashes identify these builds."})
        metadata = {"settings": {key: str(value) if isinstance(value, Path) else value for key, value in vars(options).items()},
                    "build_command": BUILD, "build_performed": not options.no_build,
                    "server_binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                    "zrk_binary_sha256": hashlib.sha256(Path(options.zrk).read_bytes()).hexdigest(),
                    "zrk": version, "rustc": bench.command_output(["rustc", "-Vv"]),
                    "source": source,
                    "machine": {"hostname": platform.node(), "platform": platform.platform(), "logical_cpus": os.cpu_count()},
                    "build_environment": {key: os.environ.get(key) for key in (
                        "RUSTUP_TOOLCHAIN", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "CARGO_TARGET_DIR", "CARGO_HOME")},
                    "cpu_accounting": "Cumulative process user+system time around timed generator only; all server threads; excludes generator and warmup. Small generator startup/drain costs are included."}
        bench.write_json(output / "comparison.json", metadata)
        # Reverse implementation order between methods to reduce systematic order bias.
        for method, order in [("GET", ["gqlift", "axum"]), ("POST", ["axum", "gqlift"])]:
            if options.method and options.method != method:
                continue
            for implementation in order:
                print("\nComparing " + implementation + " " + method, flush=True)
                run_case(options, output / (implementation + "-" + method.lower()), implementation, method,
                         ROOT / ("bench/http/workloads/rest-" + method.lower() + ".json"))
        report(output)
        return 0
    except KeyboardInterrupt:
        print("Interrupted; artifacts retained.", file=sys.stderr)
        return 130
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
        print("rest-bench: " + str(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
