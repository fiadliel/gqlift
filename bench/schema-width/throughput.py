#!/usr/bin/env python3
"""Prepare, capture, and compare schema dispatch binaries without timing Cargo."""

import argparse
import datetime
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import re
import shutil
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "target/schema-throughput"
STATE = BASE / "state.json"
DISPATCH = Path("crates/gqlift-build/src/codegen/dispatch.rs")
PACKAGE = "gqlift-schema-throughput-fixture"
CARGO = ["cargo", "build", "--manifest-path", "target/schema-throughput/fixture/Cargo.toml",
         "--bin", PACKAGE, "--release", "--offline", "--target-dir", "target"]


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def prepare(args):
    if STATE.exists():
        raise SystemExit("An experiment exists; retain its artifacts and use select/capture/measure.")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    output = BASE / stamp
    output.mkdir()
    source = BASE / "source"
    source.mkdir()
    for name in ["Cargo.toml", "Cargo.lock", "README.md"]:
        shutil.copyfile(ROOT / name, source / name)
    shutil.copytree(ROOT / "crates", source / "crates", ignore=shutil.ignore_patterns("target", "__pycache__"))
    # The standalone fixture only needs these workspace packages. Preserve all
    # shared dependency and lint definitions used by their manifests.
    manifest = (source / "Cargo.toml").read_text()
    manifest = re.sub(r"(?m)^members = \[.*?\]", 'members = ["crates/gqlift", "crates/gqlift-loader", "crates/gqlift-build", "crates/gqlift-frontend"]', manifest)
    (source / "Cargo.toml").write_text(manifest)
    shutil.copyfile(args.baseline_dispatch, output / "before-dispatch.rs")
    shutil.copyfile(ROOT / DISPATCH, output / "after-dispatch.rs")
    fixture = BASE / "fixture"
    (fixture / "src").mkdir(parents=True)
    count = args.fields
    middle, last, big = count // 2, count - 1, count // 3
    assert big not in (0, middle, last)
    (fixture / "schema.graphql").write_text(
        "type Query { row: Wide! rows: [Wide!]! }\ntype Wide {\n" +
        "\n".join(f"field{i}: String!" for i in range(count)) + "\n}\n")
    fields = f"first: field0 middle: field{middle} last: field{last}"
    (fixture / "operations.graphql").write_text(
        "query One { row { first: field0 } }\n" +
        f"query Few {{ row {{ {fields} }} }}\nquery Rows {{ rows {{ {fields} }} }}\n")
    methods = []
    for i in range(count):
        body = f"self.field({i}, cx.parent, cx.request).await"
        if i == big:
            body = f"let ballast=black_box([3_u8;65_536]); let value={body}; black_box(&ballast); value"
        methods.append(f"async fn resolve_field{i}<'a>(&'a self, cx: schema::objects::wide::context::Field{i}<'a, Self>) -> Result<Cow<'a, str>, gqlift::ResolverError> {{ {body} }}")
    rust = (ROOT / "bench/schema-width/throughput.rs.in").read_text()
    for key, value in {"COUNT": count, "MIDDLE": middle, "LAST": last, "METHODS": "\n".join(methods)}.items():
        rust = rust.replace("@@" + key + "@@", str(value))
    (fixture / "src/main.rs").write_text(rust)
    (fixture / "Cargo.toml").write_text(f'''[package]
name="{PACKAGE}"
version="0.0.0"
edition="2024"
[workspace]
[dependencies]
gqlift={{path="../source/crates/gqlift",features=["interpreter"]}}
futures="0.3"
serde_json="1"
[build-dependencies]
gqlift-build={{path="../source/crates/gqlift-build"}}
''')
    shutil.copyfile(ROOT / "Cargo.lock", fixture / "Cargo.lock")
    (fixture / "build.rs").write_text('''fn main() {
    println!("cargo:rerun-if-changed=schema.graphql");
    println!("cargo:rerun-if-changed=operations.graphql");
    gqlift_build::Compiler::builder().schema("schema.graphql")
        .operations("operations.graphql").runtime_dispatch(true).introspection(false)
        .build().compile().unwrap();
}
''')
    hashes = {str(p.relative_to(source)): digest(p) for p in sorted(source.rglob("*")) if p.is_file()}
    write_json(output / "source-hashes.json", hashes)
    shutil.copytree(fixture, output / "fixture")
    state = {"output": str(output), "source": str(source), "fixture": str(fixture),
             "fields": count, "cargo": CARGO, "platform": platform.platform(),
             "rustc": subprocess.check_output(["rustc", "-Vv"], text=True).strip(),
             "environment": {key: os.environ.get(key) for key in (
                 "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_TARGET")},
             "dispatch_sha256": {phase: digest(output / f"{phase}-dispatch.rs") for phase in ["before", "after"]},
             "fixture_sha256": digest(fixture / "src/main.rs"), "binaries": {}}
    write_json(STATE, state)
    select(state, "before")
    print("Prepared:", output)
    print("Build separately:", " ".join(CARGO))


def select(state, phase):
    shutil.copyfile(Path(state["output"]) / f"{phase}-dispatch.rs", Path(state["source"]) / DISPATCH)
    state["selected"] = phase
    state["selected_at_ns"] = time.time_ns()
    write_json(STATE, state)


def capture(state, phase):
    if state["selected"] != phase:
        raise SystemExit("Select and build this phase first.")
    original = ROOT / "target/release" / PACKAGE
    if original.stat().st_mtime_ns < state["selected_at_ns"]:
        raise SystemExit("Binary predates phase selection; run the printed Cargo command first.")
    if digest(Path(state["source"]) / DISPATCH) != state["dispatch_sha256"][phase]:
        raise SystemExit("Selected dispatch source changed.")
    binary = Path(state["output"]) / (phase + ".bin")
    shutil.copyfile(original, binary)
    binary.chmod(0o755)
    state["binaries"][phase] = {"path": str(binary), "sha256": digest(binary)}
    write_json(STATE, state)
    print("Captured:", binary)


def measure(state, args):
    comparison = {"before": args.baseline, "after": args.candidate}
    if args.baseline == args.candidate or not set(comparison.values()) <= state["binaries"].keys():
        raise SystemExit("Build and capture two distinct comparison phases first.")
    for phase in comparison.values():
        binary = state["binaries"][phase]
        if digest(Path(binary["path"])) != binary["sha256"]:
            raise SystemExit(f"{phase} binary changed")
    cases = getattr(args, "cases", None) or [(path, query, parents, mode) for path in ["registered", "interpreted"]
             for query, parents in [("one", 1), ("few", 1), ("rows", 32), ("rows", 256)]
             for mode in ["ready", "yield"]]
    results = {"manifest": state, "comparison": comparison, "rounds": args.rounds, "warmup_ms": args.warmup_ms,
               "sample_ms": args.sample_ms, "samples": [], "summary": [],
               "boundary": getattr(args, "boundary", "Single-threaded sequential execute/encode/drop with warm storage/output; excludes schema construction, planning and binding; system allocator without instrumentation; audit counters disabled while timing.")}
    output = Path(state["output"])
    log = output / ("throughput-" + datetime.datetime.now(datetime.timezone.utc).strftime("%H%M%S") + ".json")
    for round_number in range(args.rounds):
        order = cases[:]
        random.Random(round_number).shuffle(order)
        phases = ["before", "after"] if round_number % 2 == 0 else ["after", "before"]
        for path, query, parents, mode in order:
            for phase in phases:
                binary = state["binaries"][comparison[phase]]["path"]
                command = ["gqlift-probe", path, query, str(parents), mode,
                           str(args.warmup_ms), str(args.sample_ms)]
                completed = subprocess.run(command, executable=binary, text=True, capture_output=True, timeout=30, check=True)
                sample = json.loads(completed.stdout)
                assert sample["verified"] and sample["declared_fields"] == state["fields"]
                sample.update({"phase": phase, "round": round_number + 1})
                results["samples"].append(sample)
                write_json(log, results)
        print(f"Round {round_number + 1}/{args.rounds} complete", flush=True)
    for path, query, parents, mode in cases:
        matching = [s for s in results["samples"] if (s["path"], s["query"], s["parents"], s["resolver_mode"]) == (path, query, parents, mode)]
        row = {"path": path, "query": query, "parents": parents, "resolver_mode": mode}
        for phase in ["before", "after"]:
            values = [s["measurement"]["ns_per_query"] for s in matching if s["phase"] == phase]
            row[phase] = {"median_ns_per_query": statistics.median(values),
                          "min_ns_per_query": min(values), "max_ns_per_query": max(values),
                          "median_queries_per_second": 1e9 / statistics.median(values)}
        ratios = []
        for round_number in range(1, args.rounds + 1):
            pair = {s["phase"]: s["measurement"]["queries_per_second"] for s in matching if s["round"] == round_number}
            ratios.append(pair["after"] / pair["before"])
        row["paired_throughput_changes_percent"] = [(r - 1) * 100 for r in ratios]
        row["median_paired_throughput_change_percent"] = (statistics.median(ratios) - 1) * 100
        results["summary"].append(row)
        print(f"{path:11} {query:4} parents={parents:3} {mode:5}: {row['before']['median_ns_per_query']/1000:.3f} -> {row['after']['median_ns_per_query']/1000:.3f} us; paired throughput {row['median_paired_throughput_change_percent']:+.1f}%")
    write_json(log, results)
    print("Results:", log)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    prep = sub.add_parser("prepare")
    prep.add_argument("--baseline-dispatch", type=Path, required=True)
    prep.add_argument("--fields", type=int, default=1800)
    choose = sub.add_parser("select")
    choose.add_argument("phase", choices=["before", "after", "selection", "ready"])
    cap = sub.add_parser("capture")
    cap.add_argument("phase", choices=["before", "after", "selection", "ready"])
    variant = sub.add_parser("variant")
    variant.add_argument("--dispatch", type=Path, required=True)
    variant.add_argument("--name", choices=["selection", "ready"], default="selection")
    timing = sub.add_parser("measure")
    timing.add_argument("--rounds", type=int, default=7)
    timing.add_argument("--warmup-ms", type=int, default=100)
    timing.add_argument("--sample-ms", type=int, default=500)
    timing.add_argument("--baseline", choices=["before", "after", "selection", "ready"], default="before")
    timing.add_argument("--candidate", choices=["before", "after", "selection", "ready"], default="after")
    args = parser.parse_args()
    if args.command == "prepare" and args.fields < 4:
        parser.error("at least four fields are required")
    if args.command == "measure" and (args.rounds < 3 or args.warmup_ms < 1 or not 1 <= args.sample_ms <= 10000):
        parser.error("at least three rounds, positive warmup and sample_ms in 1..10000 are required")
    BASE.mkdir(parents=True, exist_ok=True)
    with (BASE / "run.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == "prepare":
            prepare(args)
        else:
            state = json.loads(STATE.read_text())
            if args.command == "variant":
                if args.name in state["binaries"]:
                    raise SystemExit("This variant has already been captured.")
                destination = Path(state["output"]) / (args.name + "-dispatch.rs")
                shutil.copyfile(args.dispatch, destination)
                state["dispatch_sha256"][args.name] = digest(destination)
                select(state, args.name)
            elif args.command == "select": select(state, args.phase)
            elif args.command == "capture": capture(state, args.phase)
            else: measure(state, args)


if __name__ == "__main__":
    main()
