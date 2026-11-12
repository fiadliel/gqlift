#!/usr/bin/env python3
"""Prepare, build, then measure infallible/fallible input-object binding separately."""

import argparse
import datetime
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess


ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
CACHE = ROOT / "target"
# Include gqlift-interpreter when benchmarking revisions from before the frontend split.
MEMBERS = ["crates/gqlift", "crates/gqlift-loader", "crates/gqlift-build", "crates/gqlift-frontend", "crates/gqlift-interpreter"]
BUILD_RS = r'''
fn main() {
    println!("cargo:rerun-if-changed=schema.graphql");
    println!("cargo:rerun-if-changed=operations.graphql");
    println!("cargo:rustc-check-cfg=cfg(fallible)");
    let source = gqlift_build::generate(
        &std::fs::read_to_string("schema.graphql").unwrap(),
        &std::fs::read_to_string("operations.graphql").unwrap(),
    ).unwrap();
    let fallible = source.contains("pub struct Codec_Numeric;");
    assert_eq!(fallible, std::fs::read_to_string("variant.txt").unwrap() == "current");
    if fallible { println!("cargo:rustc-cfg=fallible"); }
    gqlift_build::write_if_changed(
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("schema.rs"),
        source,
    ).unwrap();
}
'''
TIMING = '''
const MODE: &str = "timing";
fn allocation_stats(run: impl FnOnce()) -> Option<Json> { run(); None }
'''
ALLOCATIONS = '''
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;
const MODE: &str = "allocations";
fn allocation_stats(run: impl FnOnce()) -> Option<Json> {
    let region = Region::new(GLOBAL);
    run();
    let stats = region.change();
    Some(json!({"allocations":stats.allocations,"bytes_allocated":stats.bytes_allocated,
        "reallocations":stats.reallocations,"bytes_reallocated":stats.bytes_reallocated}))
}
'''


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def jj(*args):
    return subprocess.check_output(
        ["jj", "--ignore-working-copy", *args], cwd=ROOT
    )


def wanted(name):
    return name in ("Cargo.toml", "Cargo.lock", "README.md") or name.startswith("src/") or any(
        name.startswith(member + "/") for member in MEMBERS
    )


def snapshot(destination, revision=None):
    destination.mkdir(parents=True)
    if revision:
        for name in jj("file", "list", "-r", revision).decode().splitlines():
            if wanted(name):
                path = destination / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(jj("file", "show", "-r", revision, name))
    else:
        for name in ("Cargo.toml", "Cargo.lock", "README.md"):
            shutil.copyfile(ROOT / name, destination / name)
        members = [member for member in MEMBERS if (ROOT / member).is_dir()]
        if (ROOT / "src").is_dir():
            members = ["src", *members]
        for name in members:
            shutil.copytree(ROOT / name, destination / name)
    # Restrict the snapshot workspace to the library dependencies of this probe.
    manifest = destination / "Cargo.toml"
    source = manifest.read_text()
    members = [member for member in MEMBERS if (destination / member).is_dir()]
    source, count = re.subn(r"(?m)^members = \[.*\]$", "members = " + json.dumps(members), source)
    assert count == 1
    manifest.write_text(source)
    return {
        str(path.relative_to(destination)): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in sorted(destination.rglob("*")) if path.is_file()
    }


def prepare(args):
    out = args.directory.resolve()
    out.mkdir(parents=True, exist_ok=False)
    baseline = jj("log", "-r", args.baseline, "--no-graph", "-T", "commit_id").decode().strip()
    template = (HERE / "probe.rs.in").read_text()
    template = template.replace("@@NUMERIC_BUILD@@", "".join(f".n{i}({i + 1})" for i in range(32)))
    template = template.replace("@@NUMERIC_SUM@@", " + ".join(f"cx.args.input.n{i}" for i in range(32)))
    manifest = {
        "prepared_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "baseline_revision": baseline,
        "current": "working tree frozen during prepare",
        "rustc": subprocess.check_output(["rustc", "-Vv"], text=True).strip(),
        "platform": platform.platform(),
        "profile": "release, no default features, default compiler limits",
        "cache": str(CACHE),
        "environment": {key: os.environ.get(key) for key in (
            "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_TARGET"
        )},
        "sources": {},
        "builds": {},
    }
    for variant in ("baseline", "current"):
        parent = out / variant
        hashes = snapshot(parent / "source", baseline if variant == "baseline" else None)
        write_json(parent / "source-hashes.json", hashes)
        manifest["sources"][variant] = hashlib.sha256((parent / "source-hashes.json").read_bytes()).hexdigest()
        fixture = parent / "fixture"
        fixture.mkdir()
        library = parent / "source"
        runtime = library / "crates/gqlift" if (library / "crates/gqlift").is_dir() else library
        (fixture / "Cargo.toml").write_text(f'''
[package]
name = "gqlift-input-objects-bench"
version = "0.0.0"
edition = "2024"
publish = false
[workspace]
[dependencies]
gqlift = {{ path = {json.dumps(str(runtime))} }}
serde_json = "1"
futures = "0.3"
stats_alloc = "=0.1.10"
[build-dependencies]
gqlift-build = {{ path = {json.dumps(str(library / 'crates/gqlift-build'))} }}
[[bin]]
name = "input-objects-time"
path = "timing.rs"
[[bin]]
name = "input-objects-alloc"
path = "allocations.rs"
''')
        shutil.copyfile(ROOT / "Cargo.lock", fixture / "Cargo.lock")
        (fixture / "build.rs").write_text(BUILD_RS)
        (fixture / "variant.txt").write_text(variant)
        for name in ("schema.graphql", "operations.graphql"):
            shutil.copyfile(HERE / name, fixture / name)
        (fixture / "timing.rs").write_text(template.replace("@@ALLOCATOR@@", TIMING))
        (fixture / "allocations.rs").write_text(template.replace("@@ALLOCATOR@@", ALLOCATIONS))
    write_json(out / "manifest.json", manifest)
    print(out)
    print("Prepared frozen inputs; no Cargo builds or measurements have run.")


def build(args):
    out = args.directory.resolve()
    parent = out / args.variant
    manifest = json.loads((out / "manifest.json").read_text())
    command = ["cargo", "build", "--manifest-path", str(parent / "fixture/Cargo.toml"),
               "--bins", "--release", "--no-default-features", "--offline",
               "--target-dir", str(CACHE), "--message-format=json"]
    print(" ".join(command), flush=True)
    # Exactly one Cargo invocation per build command; code preparation is separate.
    result = subprocess.run(command, cwd=ROOT, text=True, stdout=subprocess.PIPE)
    (parent / "cargo.jsonl").write_text(result.stdout)
    if result.returncode:
        for line in result.stdout.splitlines():
            message = json.loads(line)
            if message.get("reason") == "compiler-message":
                print(message["message"].get("rendered", message["message"]["message"]), flush=True)
        raise SystemExit(result.returncode)
    binaries = {}
    for line in result.stdout.splitlines():
        artifact = json.loads(line)
        if artifact.get("reason") == "compiler-artifact" and artifact.get("executable"):
            name = artifact["target"]["name"]
            if name in ("input-objects-time", "input-objects-alloc"):
                executable = parent / name
                shutil.copyfile(artifact["executable"], executable)
                executable.chmod(0o755)
                binaries[name] = {"path": str(executable), "sha256": hashlib.sha256(executable.read_bytes()).hexdigest()}
    assert len(binaries) == 2
    fixture = parent / "fixture"
    hashes = {path.name: hashlib.sha256(path.read_bytes()).hexdigest()
              for path in sorted(fixture.iterdir()) if path.is_file()}
    manifest["builds"][args.variant] = {"command": command, "binaries": binaries, "fixture_hashes": hashes}
    write_json(out / "manifest.json", manifest)
    print("Built and preserved", args.variant, "executables.")


def invoke(binary, iterations, round_number):
    env = os.environ.copy()
    env["INPUT_OBJECT_ROUND"] = str(round_number)
    result = subprocess.run([str(binary), str(iterations)], text=True, capture_output=True, env=env, timeout=60)
    if result.returncode:
        raise RuntimeError(f"{binary}: {result.returncode}\n{result.stdout}\n{result.stderr}")
    data = json.loads(result.stdout)
    assert data["verified"]
    return data


def measure(args):
    out = args.directory.resolve()
    manifest = json.loads((out / "manifest.json").read_text())
    assert set(manifest["builds"]) == {"baseline", "current"}
    records = []
    for round_number in range(args.rounds):
        order = ("baseline", "current") if round_number % 2 == 0 else ("current", "baseline")
        for variant in order:
            path = Path(manifest["builds"][variant]["binaries"]["input-objects-time"]["path"])
            data = invoke(path, args.iterations, round_number)
            records.append({"variant": variant, "round": round_number, **data})
        print(f"Timing pair {round_number + 1}/{args.rounds}", flush=True)
    allocations = {}
    for variant in ("baseline", "current"):
        path = Path(manifest["builds"][variant]["binaries"]["input-objects-alloc"]["path"])
        allocations[variant] = invoke(path, args.iterations, 0)
    indexed = {}
    for record in records:
        for row in record["rows"]:
            key = (row["case"], row["phase"])
            indexed.setdefault(key, {}).setdefault(record["variant"], {})[record["round"]] = row["measurement"]["ns_per_op"]
    summary = []
    for (case, phase), variants in sorted(indexed.items()):
        ratios = [variants["current"][i] / variants["baseline"][i] for i in range(args.rounds)]
        item = {"case": case, "phase": phase,
                "baseline_ns": statistics.median(variants["baseline"].values()),
                "current_ns": statistics.median(variants["current"].values()),
                "paired_ratio_median": statistics.median(ratios),
                "paired_ratio_min": min(ratios), "paired_ratio_max": max(ratios)}
        for variant, result in allocations.items():
            row = next(row for row in result["rows"] if (row["case"], row["phase"]) == (case, phase))
            count = row["measurement"]["iterations"]
            item[variant + "_allocations"] = {key: value / count for key, value in row["measurement"]["allocations"].items()}
        summary.append(item)
    result = {"manifest": manifest, "rounds": args.rounds, "iterations": args.iterations,
              "samples": records, "allocation_samples": allocations, "summary": summary}
    write_json(out / "results.json", result)
    for item in summary:
        print(f'{item["case"]:16} {item["phase"]:12} {item["baseline_ns"]:10.1f} -> {item["current_ns"]:10.1f} ns  {item["paired_ratio_median"]:.3f}x')
    print("Results:", out / "results.json")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "build", "measure"))
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--baseline", default="@-")
    parser.add_argument("--variant", choices=("baseline", "current"))
    parser.add_argument("--rounds", type=int, default=9)
    parser.add_argument("--iterations", type=int, default=5000)
    args = parser.parse_args()
    if args.rounds < 3 or args.iterations < 100:
        parser.error("at least three rounds and 100 iterations are required")
    if args.action == "build" and args.variant is None:
        parser.error("build requires --variant")
    parent = ROOT / "target/input-objects"
    parent.mkdir(parents=True, exist_ok=True)
    with (parent / "run.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        {"prepare": prepare, "build": build, "measure": measure}[args.action](args)


if __name__ == "__main__":
    main()
