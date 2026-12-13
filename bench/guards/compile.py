#!/usr/bin/env python3
"""Prepare/select/build one schema-width guard case at a time; reuse the Cargo cache."""

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "target/guard-schema-width"
FIXTURE = BASE / "fixture"
PACKAGE = "gqlift-guard-schema-width"
TARGET = ROOT / "target/compile-scaling/cargo-cache"
CARGO = ["cargo", "build", "--manifest-path", str(FIXTURE / "Cargo.toml"),
         "--bin", PACKAGE, "--profile", "release", "--offline", "--target-dir", str(TARGET),
         "--message-format=json", "--timings"]
BUILD = r'''
fn main() {
    println!("cargo:rerun-if-changed=guards.txt");
    println!("cargo:rustc-check-cfg=cfg(field_guards)");
    println!("cargo:rustc-check-cfg=cfg(runtime_dispatch)");
    println!("cargo:rustc-cfg=runtime_dispatch");
    let guarded = std::fs::read_to_string("guards.txt").unwrap() == "true";
    if guarded { println!("cargo:rustc-cfg=field_guards"); }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let start = std::time::Instant::now();
    // Keep the two-file layout measured and copied by this benchmark.
    gqlift_build::Compiler::builder().schema("schema.graphql").split_files(false)
        .operations("operations.graphql").runtime_dispatch(true).introspection(false)
        .authorize_field(guarded).build().compile().unwrap();
    std::fs::write(out.join("generation.json"), format!(
        "{{\"seconds\":{},\"bytes\":{}}}", start.elapsed().as_secs_f64(),
        std::fs::metadata(out.join("schema.rs")).unwrap().len()
        + std::fs::metadata(out.join("schema.rs.parts/objects.rs")).unwrap().len())).unwrap();
}
'''
GUARD = '''
    #[cfg(field_guards)]
    fn authorize_field(&self, _: &(), field: &'static schema::FieldInfo) -> gqlift::Result<()> {
        if field.directives()?.scope.is_some_and(|scope| scope.name != "read") {
            return Err(gqlift::ResolverError::new("Access denied", "forbidden"));
        }
        Ok(())
    }
'''
COLD = '''
fn annotation_setup() -> Value {
    let region = Region::new(GLOBAL);
    let start = std::time::Instant::now();
    let metadata = schema::directives::metadata().unwrap();
    let cold_ns = start.elapsed().as_nanos();
    let allocations = region.change();
    assert_eq!(metadata.get("Wide.field0").unwrap().scope.unwrap().name, "read");
    let start = std::time::Instant::now();
    for _ in 0..1000 { black_box(schema::directives::metadata().unwrap()); }
    json!({"cold_ns":cold_ns, "cold_allocations":stats(&allocations),
           "warm_ns_per_access": start.elapsed().as_nanos() as f64 / 1000.0})
}
'''


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    if not path.exists() or path.read_text() != text:
        path.write_text(text)


def write_json(path, value):
    write(path, json.dumps(value, indent=2) + "\n")


def archive_schema(generated, out, record):
    (out / "schema.rs.parts").mkdir(exist_ok=True)
    for path, key in [("schema.rs", "generated_sha256"), ("schema.rs.parts/objects.rs", "objects_sha256")]:
        record[key] = digest(generated / path)
        shutil.copyfile(generated / path, out / path)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def prepare(args):
    if (BASE / "state.json").exists():
        assert not json.loads((BASE / "state.json").read_text())["samples"], "a measured fixture already exists"
    spec = importlib.util.spec_from_file_location("schema_width", ROOT / "bench/schema-width/run.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    for count in args.fields:
        schema, operations, source = module.sources(count)
        schema = 'directive @scope(name: String!) on FIELD_DEFINITION\n' + schema.replace(
            'String!', 'String! @scope(name: "read")')
        # Adapt the original schema-width allocation probe to the current context API.
        source = source.replace("use gqlift::serde_json", "use gqlift::wiring::serde_json")
        source = source.replace("type Context = ();", "type Request = ();" + GUARD)
        source = source.replace("application:&()", "request:&()")
        source += COLD
        source = source.replace("fn main() {", "fn main() {\n    let annotations = annotation_setup();", 1)
        source = source.replace('"declared_fields":FIELD_COUNT,', '"declared_fields":FIELD_COUNT,"annotations":annotations,', 1)
        for name, value in [("schema.graphql", schema), ("operations.graphql", operations), ("main.rs", source)]:
            write(BASE / "inputs" / str(count) / name, value)
    write(FIXTURE / "Cargo.toml", f'''[package]
name = "{PACKAGE}"
version = "0.0.0"
edition = "2024"
publish = false
[workspace]
[dependencies]
gqlift = {{ path = "{ROOT / 'crates/gqlift'}", features = ["interpreter"] }}
futures = "0.3"
stats_alloc = "0.1.10"
[build-dependencies]
gqlift-build = {{ path = "{ROOT / 'crates/gqlift-build'}" }}
''')
    shutil.copyfile(ROOT / "Cargo.lock", FIXTURE / "Cargo.lock")
    write(FIXTURE / "build.rs", BUILD)
    paths = [*sorted((ROOT / "crates/gqlift-build/src").rglob("*.rs")),
             ROOT / "bench/schema-width/run.py", ROOT / "bench/schema-width/probe.rs.in", Path(__file__).resolve()]
    write_json(BASE / "state.json", {
        "rustc": subprocess.check_output(["rustc", "-Vv"], text=True), "platform": platform.platform(),
        "cargo": CARGO, "fields": args.fields, "samples": [],
        "source_sha256": {str(path.relative_to(ROOT)): digest(path) for path in paths},
        "environment": {key: os.environ.get(key) for key in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_TARGET")},
    })
    print("Prepared annotated schema-width fixtures:", args.fields)


def state():
    record = json.loads((BASE / "state.json").read_text())
    for name, expected in record["source_sha256"].items():
        assert digest(ROOT / name) == expected, f"source changed: {name}"
    return record


def select(args):
    record = state()
    assert args.fields in record["fields"]
    for src, dest in [("schema.graphql", "schema.graphql"), ("operations.graphql", "operations.graphql"), ("main.rs", "src/main.rs")]:
        source = (BASE / "inputs" / str(args.fields) / src).read_text()
        if src == "main.rs":
            if args.policy == "allow":
                replacement = "\n    #[cfg(field_guards)]\n    fn authorize_field(&self, _: &(), _: &'static schema::FieldInfo) -> gqlift::Result<()> { Ok(()) }\n"
                assert source.count(GUARD) == 1
                source = source.replace(GUARD, replacement)
            elif args.policy == "out-of-line":
                assert source.count(GUARD) == 1
                source = source.replace(GUARD, GUARD.replace("    fn authorize_field", "    #[inline(never)]\n    fn authorize_field", 1))
        write(FIXTURE / dest, source)
    write(FIXTURE / "guards.txt", "true" if args.guards == "on" else "false")
    record["selected"] = {"fields": args.fields, "guards": args.guards, "policy": args.policy}
    write_json(BASE / "state.json", record)
    print("Selected:", record["selected"])


def build(args):
    record = state()
    out = BASE / args.label
    out.mkdir(exist_ok=False)
    print("Building:", record["selected"], "logs:", out, flush=True)
    start = time.perf_counter()
    with (out / "cargo.stdout").open("w") as stdout, (out / "cargo.stderr").open("w") as stderr:
        result = subprocess.run(CARGO, cwd=ROOT, stdout=stdout, stderr=stderr, check=False)
    seconds = time.perf_counter() - start
    if result.returncode:
        diagnostics = [json.loads(line)["message"]["rendered"] for line in (out / "cargo.stdout").read_text().splitlines()
                       if line.startswith("{") and json.loads(line).get("reason") == "compiler-message"]
        raise RuntimeError((out / "cargo.stderr").read_text() + "\n".join(diagnostics))
    row = {"label": args.label, **record["selected"], "cargo_seconds": seconds}
    messages = [json.loads(line) for line in (out / "cargo.stdout").read_text().splitlines() if line.startswith("{")]
    row["rebuilt_dependencies"] = [message["package_id"] for message in messages if message.get("reason") == "compiler-artifact" and not message["fresh"] and PACKAGE not in message["package_id"]]
    for message in messages:
        if message.get("reason") == "build-script-executed" and PACKAGE in message["package_id"]:
            generated = Path(message["out_dir"])
            row["generation"] = json.loads((generated / "generation.json").read_text())
            generated_source = (generated / "schema.rs").read_text()
            row["descriptor_count"] = len(re.findall(r"static __GQLIFT_FIELD_\d+: FieldInfo", generated_source))
            archive_schema(generated, out, row)
        if message.get("reason") == "compiler-artifact" and message.get("executable") and PACKAGE in message["package_id"]:
            executable = Path(message["executable"])
    timing = TARGET / "cargo-timings/cargo-timing.html"
    if timing.exists():
        shutil.copyfile(timing, out / "cargo-timing.html")
        data = re.search(r"const UNIT_DATA = (.*?);", timing.read_text(), re.S)
        assert data, "Cargo timing format changed"
        row["compiler_units"] = [unit for unit in json.loads(data[1]) if unit.get("name") == PACKAGE]
    row["binary_bytes"] = executable.stat().st_size
    row["binary_sha256"] = digest(executable)
    run = subprocess.run([executable], capture_output=True, text=True, check=True)
    row["measurements"] = json.loads(run.stdout)
    assert row["measurements"]["declared_fields"] == row["fields"]
    assert all(result["measurements"]["verified"] for result in row["measurements"]["results"])
    record["samples"].append(row)
    write_json(BASE / "state.json", record)
    write_json(out / "result.json", row)
    print(json.dumps({key: value for key, value in row.items() if key != "measurements"}, indent=2))


def main():
    global BASE, FIXTURE
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--experiment-root", type=Path, default=BASE)
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("prepare").add_argument("--fields", type=int, nargs="+", default=[18, 180, 1800])
    choice = sub.add_parser("select")
    choice.add_argument("--fields", type=int, required=True)
    choice.add_argument("--guards", choices=["off", "on"], required=True)
    choice.add_argument("--policy", choices=["annotations", "allow", "out-of-line"], default="annotations")
    sub.add_parser("build").add_argument("--label", required=True)
    args = parser.parse_args()
    BASE = args.experiment_root.resolve()
    FIXTURE = BASE / "fixture"
    CARGO[3] = str(FIXTURE / "Cargo.toml")
    globals()[args.action](args)


if __name__ == "__main__":
    main()
