#!/usr/bin/env python3
"""Compile wide schema objects with sparse selections and measure query allocations."""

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
import signal
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
BUILD_RS = r'''
fn main() {
    println!("cargo:rerun-if-changed=schema.graphql");
    println!("cargo:rerun-if-changed=operations.graphql");
    println!("cargo:rerun-if-changed=runtime-dispatch.txt");
    println!("cargo:rustc-check-cfg=cfg(runtime_dispatch)");
    let dispatch=std::fs::read_to_string("runtime-dispatch.txt").unwrap()=="true";
    if dispatch { println!("cargo:rustc-cfg=runtime_dispatch"); }
    let output=std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let start=std::time::Instant::now();
    // Keep the two-file layout measured and copied by this benchmark.
    gqlift_build::Compiler::builder().schema("schema.graphql").split_files(false)
        .operations("operations.graphql").runtime_dispatch(dispatch).introspection(false)
        .output(output.join("schema.rs")).build().compile().unwrap();
    std::fs::write(output.join("generation.json"),format!(
        "{{\"seconds\":{},\"bytes\":{}}}",start.elapsed().as_secs_f64(),
        std::fs::metadata(output.join("schema.rs")).unwrap().len()
        + std::fs::metadata(output.join("schema.rs.parts/objects.rs")).unwrap().len())).unwrap();
}
'''


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def invoke(command, log, timeout):
    start = time.perf_counter()
    process = subprocess.Popen(command, cwd=ROOT, text=True, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, start_new_session=True)
    timed_out = False
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        os.killpg(process.pid, signal.SIGKILL)
        stdout, stderr = process.communicate()
    except KeyboardInterrupt:
        os.killpg(process.pid, signal.SIGINT)
        process.communicate()
        raise
    log.with_suffix(".stdout").write_text(stdout)
    log.with_suffix(".stderr").write_text(stderr)
    return {"seconds": time.perf_counter() - start,
            "exit_code": None if timed_out else process.returncode,
            "timeout": timed_out}, stdout


def sources(count, *, schema_methods=""):
    middle, last, big = count // 2, count - 1, count // 3
    assert big not in (0, middle, last)
    schema = "type Query { row: Wide! }\ntype Wide {\n" + "\n".join(
        f"field{index}: String!" for index in range(count)) + "\n}\n"
    operations = ("query One { row { first: field0 } }\n"
                  f"query Few {{ row {{ first: field0 middle: field{middle} last: field{last} }} }}\n")
    methods = []
    for index in range(count):
        body = f"self.field({index}, cx.parent).await"
        if index == big:
            body = ("let ballast=black_box([3_u8;65_536]);\n"
                    f"let value=self.field({index},cx.parent).await;\n"
                    "black_box(&ballast);value")
        methods.append(f'''async fn resolve_field{index}<'a>(&'a self,
            cx:schema::objects::wide::context::Field{index}<'a,Self>)
            ->Result<Cow<'a,str>,gqlift::ResolverError>{{{body}}}''')
    source = (Path(__file__).parent / "probe.rs.in").read_text()
    for key, value in {"COUNT": count, "MIDDLE": middle, "LAST": last, "BIG": big,
                       "SCHEMA_METHODS": schema_methods, "METHODS": "\n".join(methods)}.items():
        source = source.replace("@@" + key + "@@", str(value))
    return schema, operations, source


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fields", type=int, nargs="+", default=[18, 180, 1800])
    parser.add_argument("--timeout", type=int, default=180)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--reuse-source", action="store_true")
    parser.add_argument("--registered-only", action="store_true",
                        help="omit interpreted schema dispatch to isolate registered compilation")
    args = parser.parse_args()
    if min(args.fields) < 4 or args.timeout <= 0:
        parser.error("field counts must be at least 4 and timeout must be positive")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    parent = ROOT / "target/schema-width"
    parent.mkdir(parents=True, exist_ok=True)
    lock = (parent / "run.lock").open("w")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        parser.error("another schema-width experiment is running")
    out = (args.output or parent / stamp).resolve()
    out.mkdir(parents=True, exist_ok=False)
    snapshot = parent / "source"
    if not args.reuse_source:
        if snapshot.exists():
            parser.error("source snapshot exists; use --reuse-source or a fresh experiment directory")
        snapshot.mkdir()
        for name in ["Cargo.toml", "Cargo.lock", "README.md"]:
            shutil.copyfile(ROOT / name, snapshot / name)
        shutil.copytree(ROOT / "crates", snapshot / "crates")
        manifest = snapshot / "Cargo.toml"
        manifest.write_text(re.sub(r"(?m)^members = \[.*?\]",
            'members = ["crates/gqlift", "crates/gqlift-loader", "crates/gqlift-build", "crates/gqlift-frontend"]',
            manifest.read_text()))
    if not snapshot.exists():
        parser.error("--reuse-source needs an existing source snapshot")
    hashes = {str(path.relative_to(snapshot)): hashlib.sha256(path.read_bytes()).hexdigest()
              for path in sorted(snapshot.rglob("*")) if path.is_file()}
    write_json(out / "source-hashes.json", hashes)
    fixture = parent / "fixture"
    (fixture / "src").mkdir(parents=True, exist_ok=True)
    (fixture / "Cargo.toml").write_text(f'''
[package]
name="gqlift-schema-width-fixture"
version="0.0.0"
edition="2024"
publish=false
[workspace]
[dependencies]
gqlift={{path={json.dumps(str(snapshot / 'crates/gqlift'))},features=["interpreter"]}}
futures="0.3"
serde_json="1"
stats_alloc="0.1.10"
[build-dependencies]
gqlift-build={{path={json.dumps(str(snapshot / 'crates/gqlift-build'))}}}
''')
    if not (fixture / "Cargo.lock").exists():
        shutil.copyfile(ROOT / "Cargo.lock", fixture / "Cargo.lock")
    (fixture / "build.rs").write_text(BUILD_RS)
    (fixture / "runtime-dispatch.txt").write_text("false" if args.registered_only else "true")
    target = ROOT / "target/compile-scaling/cargo-cache"
    cargo = ["cargo", "build", "--manifest-path", str(fixture / "Cargo.toml"),
             "--bin", "gqlift-schema-width-fixture", "--release", "--offline",
             "--target-dir", str(target), "--message-format=json", "--timings"]
    manifest = {"rustc": subprocess.check_output(["rustc", "-Vv"], text=True).strip(),
                "platform": platform.platform(), "cargo": cargo,
                "profile": "release, default features and compiler limits",
                "runtime_dispatch": not args.registered_only,
                "source": str(snapshot), "source_hash_manifest_sha256": hashlib.sha256(
                    (out / "source-hashes.json").read_bytes()).hexdigest(),
                "environment": {key: os.environ.get(key) for key in (
                    "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_TARGET")},
                "cases": []}
    print("Results:", out, flush=True)
    write_json(out / "manifest.json", manifest)
    for count in args.fields:
        directory = out / f"fields-{count}"
        directory.mkdir()
        schema, operations, source = sources(count)
        for name, content in [("schema.graphql", schema), ("operations.graphql", operations),
                              ("src/main.rs", source)]:
            (fixture / name).write_text(content)
            (directory / Path(name).name).write_text(content)
        record, stdout = invoke(cargo, directory / "build", args.timeout)
        row = {"fields": count, "build": record}
        manifest["cases"].append(row)
        messages = [json.loads(line) for line in stdout.splitlines() if line.startswith("{")]
        row["rebuilt_dependencies"] = [m["package_id"] for m in messages
            if m.get("reason") == "compiler-artifact" and not m["fresh"]
            and "gqlift-schema-width-fixture" not in m["package_id"]]
        executable = None
        for message in messages:
            if message.get("reason") == "build-script-executed" and "gqlift-schema-width-fixture" in message["package_id"]:
                generated = Path(message["out_dir"])
                row["generation"] = json.loads((generated / "generation.json").read_text())
                (directory / "schema.rs.parts").mkdir(exist_ok=True)
                for path in ["schema.rs", "schema.rs.parts/objects.rs"]:
                    shutil.copyfile(generated / path, directory / path)
            if message.get("reason") == "compiler-artifact" and message.get("executable"):
                executable = message["executable"]
        timing = target / "cargo-timings/cargo-timing.html"
        if timing.exists() and record["exit_code"] == 0:
            shutil.copyfile(timing, directory / "cargo-timing.html")
            data = re.search(r"const UNIT_DATA = (.*?);", timing.read_text(), re.S)
            if data:
                units = json.loads(data[1])
                row["fixture_compiler_units"] = [unit for unit in units
                    if unit.get("name") == "gqlift-schema-width-fixture"]
        write_json(out / "manifest.json", manifest)
        if record["exit_code"] != 0:
            raise SystemExit(f"Build failed: inspect {directory}")
        run, output = invoke([executable], directory / "execute", args.timeout)
        row["execute"] = run
        if run["exit_code"] == 0:
            row["measurements"] = json.loads(output)
            assert row["measurements"]["declared_fields"] == count
            assert all(result["measurements"]["verified"] for result in row["measurements"]["results"])
        write_json(out / "manifest.json", manifest)
        if run["exit_code"] != 0:
            raise SystemExit(f"Execution failed: inspect {directory}")
        print(f"{count} fields: Cargo build {record['seconds']:.3f}s; generation {row['generation']['seconds']:.3f}s; all sparse queries verified", flush=True)
    shutil.copytree(fixture, out / "fixture")
    print("Completed:", out / "manifest.json", flush=True)


if __name__ == "__main__":
    main()
