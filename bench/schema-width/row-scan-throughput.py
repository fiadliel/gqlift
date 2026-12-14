#!/usr/bin/env python3
"""Compare row collectors using frozen libraries and prepared query execution."""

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
import subprocess
import time

import throughput

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "target/row-scan-throughput"
STATE = BASE / "state.json"
PACKAGE = "gqlift-row-scan-throughput-fixture"
FILES = ["crates/gqlift-loader/src/rows.rs", "crates/gqlift-loader/src/lib.rs",
         "crates/gqlift/src/wiring.rs", "crates/gqlift/src/dynamic/execute.rs", "crates/gqlift-build/src/codegen/dispatch.rs"]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def select(state, phase):
    for name in state.get("files", FILES):
        content = (Path(state["output"]) / (phase + "-source") / name).read_bytes()
        destination = Path(state["source"]) / name
        if destination.read_bytes() != content:
            destination.write_bytes(content)
    state["selected"] = phase
    state["selected_at_ns"] = time.time_ns()
    write_json(STATE, state)
    print("Selected:", phase)
    print("Build separately:", " ".join(state["cargo"]))


def prepare(args):
    if STATE.exists():
        raise SystemExit("An experiment exists; use select/capture/measure to retain its artifacts.")
    output = BASE / datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    source, fixture = output / "source", output / "fixture"
    source.mkdir(parents=True)
    for name in ["Cargo.toml", "Cargo.lock", "README.md"]:
        shutil.copyfile(ROOT / name, source / name)
    shutil.copytree(ROOT / "crates", source / "crates",
                    ignore=shutil.ignore_patterns("target", "__pycache__"))
    candidate_patch = None
    if args.candidate_patch:
        candidate_patch = output / "candidate.patch"
        shutil.copyfile(args.candidate_patch, candidate_patch)
        subprocess.run(["patch", "--batch", "--forward", "-p1", "-i", str(candidate_patch)],
                       cwd=source, check=True, capture_output=True, text=True)
    manifest = source / "Cargo.toml"
    manifest.write_text(re.sub(r"(?m)^members = \[.*?\]",
        'members = ["crates/gqlift", "crates/gqlift-loader", "crates/gqlift-build", "crates/gqlift-frontend"]',
        manifest.read_text()))
    baseline_files = set(subprocess.check_output(
        ["jj", "--ignore-working-copy", "file", "list", "-r", args.baseline], cwd=ROOT
    ).decode().splitlines())
    hashes = {}
    for phase in ["before", "after"]:
        hashes[phase] = {}
        for name in args.source_files:
            destination = output / (phase + "-source") / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            baseline_name = name
            if name.startswith("crates/gqlift/") and name not in baseline_files:
                baseline_name = name.removeprefix("crates/gqlift/")
            content = subprocess.check_output(["jj", "--ignore-working-copy", "file", "show",
                "-r", args.baseline, baseline_name], cwd=ROOT) if phase == "before" else (source / name).read_bytes()
            destination.write_bytes(content)
            hashes[phase][name] = digest(destination)
    (fixture / "src").mkdir(parents=True)
    count = args.fields
    middle, last, big = count // 2, count - 1, count // 3
    assert big not in (0, middle, last)
    (fixture / "schema.graphql").write_text(
        "type Query { row: Wide! rows: [Wide!]! }\ntype Wide {\n" +
        "\n".join(f"field{i}: String!" for i in range(count)) + "\n}\n")
    fields = f"first: field0 middle: field{middle} last: field{last}"
    wide_indices = [index for index in range(min(count, 48)) if index != big]
    wide_fields = " ".join(f"f{index}: field{index}" for index in wide_indices)
    (fixture / "operations.graphql").write_text(
        "query One { row { first: field0 } }\n" +
        f"query Few {{ row {{ {fields} }} }}\nquery Rows {{ rows {{ {fields} }} }}\n" +
        f"query Wide {{ row {{ {wide_fields} }} }}\nquery WideRows {{ rows {{ {wide_fields} }} }}\n")
    methods = []
    for i in range(count):
        body = f"self.field({i}, cx.parent, cx.request).await"
        if i == big:
            body = f"let ballast=black_box([3_u8;65_536]); let value={body}; black_box(&ballast); value"
        methods.append(f"async fn resolve_field{i}<'a>(&'a self, cx: schema::objects::wide::context::Field{i}<'a, Self>) -> Result<Cow<'a, str>, gqlift::ResolverError> {{ {body} }}")
    rust = (Path(__file__).parent / "row-scan.rs.in").read_text()
    for key, value in {"COUNT": count, "MIDDLE": middle, "LAST": last,
                       "WIDE_SELECTION": wide_fields, "WIDE_INDICES": ", ".join(map(str, wide_indices)),
                       "METHODS": "\n".join(methods)}.items():
        rust = rust.replace("@@" + key + "@@", str(value))
    (fixture / "src/main.rs").write_text(rust)
    allocation_source = rust.replace('use std::{', '''#[global_allocator]
static GLOBAL: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;
use std::{''', 1)
    start = allocation_source.index('fn measure(')
    end = allocation_source.index('\nfn main()', start)
    allocation_source = allocation_source[:start] + '''fn measure(_warmup: Duration, _sample: Duration, expected: &[u8], mut run: impl FnMut(&mut Vec<u8>)) -> Value {
    let mut bytes = Vec::new();
    run(&mut bytes);
    run(&mut bytes);
    assert_eq!(bytes, expected);
    let region = stats_alloc::Region::new(GLOBAL);
    for _ in 0..20 { run(&mut bytes); }
    let stats = region.change();
    assert_eq!(bytes, expected);
    json!({"executions":20,"allocations":stats.allocations,"deallocations":stats.deallocations,
        "reallocations":stats.reallocations,"bytes_allocated":stats.bytes_allocated,
        "bytes_deallocated":stats.bytes_deallocated,"bytes_reallocated":stats.bytes_reallocated})
}
''' + allocation_source[end:]
    (fixture / 'src/bin').mkdir()
    (fixture / 'src/bin/allocations.rs').write_text(allocation_source)
    (fixture / "Cargo.toml").write_text(f'''[package]
name="{PACKAGE}"
version="0.0.0"
edition="2024"
[workspace]
[dependencies]
gqlift={{path="../source/crates/gqlift",features=["interpreter"]}}
futures="0.3"
serde_json="1"
stats_alloc="0.1.10"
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
    state = {"output": str(output), "source": str(source), "fixture": str(fixture),
        "fields": count, "baseline_commit": args.baseline,
        "files": args.source_files,
        "cargo": ["cargo", "build", "--manifest-path", str(fixture / "Cargo.toml"),
                  "--bin", PACKAGE, "--release", "--offline", "--target-dir", str(ROOT / "target")],
        "platform": platform.platform(),
        "rustc": subprocess.check_output(["rustc", "-Vv"], text=True).strip(),
        "environment": {name: os.environ.get(name) for name in
            ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_TARGET"]},
        "source_sha256": hashes, "fixture_sha256": digest(fixture / "src/main.rs"),
        "candidate_patch": {"path": str(candidate_patch), "sha256": digest(candidate_patch)} if candidate_patch else None,
        "template_sha256": digest(Path(__file__).parent / "row-scan.rs.in"),
        "harness_sha256": {name: digest(Path(__file__).parent / name)
            for name in ["row-scan-throughput.py", "throughput.py"]}, "binaries": {}}
    write_json(output / "frozen-source-hashes.json", {str(p.relative_to(source)): digest(p)
        for p in sorted(source.rglob("*")) if p.is_file()})
    select(state, "before")


def capture(state, phase):
    if state["selected"] != phase:
        raise SystemExit("Select and build this phase first.")
    for name, expected in state["source_sha256"][phase].items():
        if digest(Path(state["source"]) / name) != expected:
            raise SystemExit("Selected source changed: " + name)
    binary = ROOT / "target/release" / PACKAGE
    if binary.stat().st_mtime_ns < state["selected_at_ns"]:
        raise SystemExit("Binary predates selection; build it first.")
    destination = Path(state["output"]) / (phase + ".bin")
    shutil.copyfile(binary, destination)
    destination.chmod(0o755)
    state["binaries"][phase] = {"path": str(destination), "sha256": digest(destination)}
    write_json(STATE, state)
    print("Captured:", destination)


def capture_allocations(state, phase):
    if state['selected'] != phase:
        raise SystemExit('Select and build this phase first.')
    for name, expected in state['source_sha256'][phase].items():
        if digest(Path(state['source']) / name) != expected:
            raise SystemExit('Selected source changed: ' + name)
    binary = ROOT / 'target/release/allocations'
    if binary.stat().st_mtime_ns < state['selected_at_ns']:
        raise SystemExit('Allocation binary predates selection; build it first.')
    destination = Path(state['output']) / (phase + '-allocations.bin')
    shutil.copyfile(binary, destination)
    destination.chmod(0o755)
    state.setdefault('allocation_binaries', {})[phase] = {'path': str(destination), 'sha256': digest(destination)}
    write_json(STATE, state)
    print('Captured:', destination)


def audit_allocations(state):
    results = []
    for path in ['registered', 'interpreted']:
        for query, parents in [('wide', 1), ('wide_rows', 32)]:
            for mode in ['ready', 'yield', 'staggered', 'tail', 'field_tail']:
                pair = {}
                for phase in ['before', 'after']:
                    binary = state['allocation_binaries'][phase]
                    assert digest(Path(binary['path'])) == binary['sha256']
                    command = ['gqlift-probe', path, query, str(parents), mode, '1', '1']
                    output = subprocess.check_output(command, executable=binary['path'], text=True)
                    sample = json.loads(output)
                    assert sample['verified']
                    pair[phase] = sample
                results.append({'path': path, 'query': query, 'parents': parents, 'mode': mode,
                                'identical': pair['before']['measurement'] == pair['after']['measurement'], **pair})
    write_json(Path(state['output']) / 'allocations.json', results)
    assert all(row['identical'] for row in results)
    print('Allocation counts and bytes identical:', len(results), 'matched cases, 20 executions per variant.')


def prepare_probe(state, source_name):
    if state["selected"] != "after":
        raise SystemExit("Select the after sources before building the probe.")
    destination = Path(state["fixture"]) / "src/bin/collectors.rs"
    destination.parent.mkdir(exist_ok=True)
    shutil.copyfile(Path(__file__).parent / source_name, destination)
    state["probe_source"] = source_name
    state["probe_prepared_at_ns"] = time.time_ns()
    write_json(STATE, state)
    command = state["cargo"][:]
    command[command.index("--bin") + 1] = "collectors"
    print("Build separately:", " ".join(command))


def capture_probe(state):
    for name, expected in state["source_sha256"]["after"].items():
        if digest(Path(state["source"]) / name) != expected:
            raise SystemExit("Probe source changed: " + name)
    source = Path(__file__).parent / state["probe_source"]
    if digest(source) != digest(Path(state["fixture"]) / "src/bin/collectors.rs"):
        raise SystemExit("Probe source changed after preparation.")
    if (ROOT / "target/release/collectors").stat().st_mtime_ns < state["probe_prepared_at_ns"]:
        raise SystemExit("Probe binary predates preparation; build it first.")
    output = Path(state["output"]) / "collector"
    output.mkdir(exist_ok=True)
    binaries = {}
    for phase in ["before", "after"]:
        destination = output / (phase + ".bin")
        shutil.copyfile(ROOT / "target/release/collectors", destination)
        destination.chmod(0o755)
        binaries[phase] = {"path": str(destination), "sha256": digest(destination)}
    assert binaries["before"]["sha256"] == binaries["after"]["sha256"]
    state["probe"] = {"output": str(output), "fields": 0, "binaries": binaries,
        "source_name": state["probe_source"], "source_sha256": digest(source),
        "source": state["source"], "rustc": state["rustc"], "environment": state["environment"]}
    write_json(STATE, state)
    print("Captured byte-identical probe binaries.")


def main():
    global BASE, STATE
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--experiment-root", type=Path, default=BASE,
                        help="retain independent experiments in separate directories")
    sub = parser.add_subparsers(dest="command", required=True)
    prep = sub.add_parser("prepare")
    prep.add_argument("--baseline", default="89382bb5")
    prep.add_argument("--fields", type=int, default=180)
    prep.add_argument("--source-files", nargs="+", default=FILES,
                      help="files to switch between the baseline and current source")
    prep.add_argument("--candidate-patch", type=Path,
                      help="apply a prototype only in the frozen source snapshot")
    for command in ["select", "capture"]:
        sub.add_parser(command).add_argument("phase", choices=["before", "after"])
    sub.add_parser('capture-allocations').add_argument('phase', choices=['before', 'after'])
    sub.add_parser('audit-allocations')
    sub.add_parser("probe-prepare").add_argument("--probe-source", default="row-collector.rs")
    sub.add_parser("probe-capture")
    for command in ["measure", "probe-measure"]:
        measure = sub.add_parser(command)
        measure.add_argument("--rounds", type=int, default=7)
        measure.add_argument("--warmup-ms", type=int, default=75)
        measure.add_argument("--sample-ms", type=int, default=300)
        if command == "measure":
            measure.add_argument("--queries", nargs="+", choices=["one", "few", "rows", "wide", "wide_rows"], default=["rows"])
            measure.add_argument('--parents', nargs='+', type=int, default=[1, 32, 256, 1024])
            measure.add_argument('--modes', nargs='+', choices=['ready', 'yield', 'staggered', 'tail', 'field_tail'], default=['ready', 'yield', 'staggered', 'tail'])
    args = parser.parse_args()
    BASE = args.experiment_root.resolve()
    STATE = BASE / "state.json"
    if args.command == "prepare" and args.fields < 4:
        parser.error("at least four fields are required")
    if args.command in ["measure", "probe-measure"] and (args.rounds < 3 or args.warmup_ms < 1 or args.sample_ms < 1):
        parser.error("at least three rounds and positive timing durations are required")
    BASE.mkdir(parents=True, exist_ok=True)
    with (BASE / "run.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == "prepare":
            prepare(args)
        else:
            state = json.loads(STATE.read_text())
            if args.command == "select":
                select(state, args.phase)
            elif args.command == "capture":
                capture(state, args.phase)
            elif args.command == 'capture-allocations':
                capture_allocations(state, args.phase)
            elif args.command == 'audit-allocations':
                audit_allocations(state)
            elif args.command == "probe-prepare":
                prepare_probe(state, args.probe_source)
            elif args.command == "probe-capture":
                capture_probe(state)
            else:
                args.baseline, args.candidate = "before", "after"
                paths = ["registered", "interpreted"]
                if args.command == "probe-measure":
                    state = state["probe"]
                    paths = ["collector"]
                    args.boundary = "Single-threaded row future construction, joining and result drop; both collectors in one byte-identical executable; borrowed text results; no GraphQL traversal or encoding."
                args.cases = [(path, query, parents, mode)
                    for path in paths for query in getattr(args, "queries", ["rows"]) for parents in getattr(args, 'parents', [1, 32, 256, 1024])
                    if query in ("rows", "wide_rows") or parents == 1
                    for mode in getattr(args, 'modes', ["ready", "yield", "staggered", "tail"]) ]
                throughput.measure(state, args)


if __name__ == "__main__":
    main()
