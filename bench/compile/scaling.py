#!/usr/bin/env python3
"""Measure gqlift compile scaling and Cargo edit latency; standard library only."""

import argparse
import datetime
import difflib
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import shutil
import subprocess


from support import (ROOT, Run, cargo_build, invoke, lock_experiment, snapshot_sources,
                     validate_environment, verify_output, write_if_changed, write_json)
SCHEMA_CFG = '''    if schema.contains("suffix:") {
        println!("cargo:rustc-cfg=schema_edited");
    }
'''
BUILD_RS = r'''
fn main() {
    println!("cargo:rerun-if-changed=schema.graphql");
    println!("cargo:rerun-if-changed=operations.graphql");
    let schema = std::fs::read_to_string("schema.graphql").unwrap();
    let operations = std::fs::read_to_string("operations.graphql").unwrap();
    println!("cargo:rustc-check-cfg=cfg(schema_edited)");
SCHEMA_CFG
    let start = std::time::Instant::now();
    let source = gqlift_build::generate(&schema, &operations).unwrap();
    let seconds = start.elapsed().as_secs_f64();
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("generation.json"), format!(
        "{{\"seconds\":{seconds},\"bytes\":{}}}", source.len()
    )).unwrap();
    gqlift_build::write_if_changed(out.join("schema.rs"), source).unwrap();
}
'''
SOURCE = r'''
use std::{borrow::Cow, future::poll_fn, task::Poll};
mod schema { include!(concat!(env!("OUT_DIR"), "/schema.rs")); }
struct Api;
impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_value<'a>(
        &'a self, _cx: schema::objects::query::context::Value<'a, Self>,
    ) -> Result<Cow<'a, str>, gqlift::ResolverError> {
        let mut pending = true;
        poll_fn(|cx| {
            if std::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else { Poll::Ready(()) }
        }).await;
        Ok(Cow::Borrowed(VALUE))
    }
}
fn main() {
    let context = gqlift::ResolverContext::new((), ());
    CALLS
}
'''


def operations(fields, count, edited=False):
    return "\n".join(
        f"query Q{op} {{ " + " ".join(
            f"{'edited' if edited and op == 0 and field == 0 else 'field'}{field}: value"
            for field in range(fields)) + " }" for op in range(count)) + "\n"


def source(count):
    calls = []
    for op in range(count):
        calls.append(f'''
    {{
        let mut storage = schema::operations::q{op}::Storage::default();
        #[cfg(not(schema_edited))]
        let future = schema::operations::q{op}::execute(
            &Api, &context, &mut storage);
        #[cfg(schema_edited)]
        let inputs = schema::operations::q{op}::bind(Default::default()).unwrap();
        #[cfg(schema_edited)]
        let future = schema::operations::q{op}::execute(
            &Api, &context, &inputs, &mut storage);
        let response = futures::executor::block_on(future);
        assert!(response.errors().is_empty());
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        println!("{{}}", std::str::from_utf8(&bytes).unwrap());
    }}''')
    return SOURCE.replace("VALUE", '"value"').replace("CALLS", "\n".join(calls))


def scalar_expected(fields, count, edited=False):
    return [{"data": {
        f"{'edited' if edited and op == 0 and field == 0 else 'field'}{field}": "value"
        for field in range(fields)}} for op in range(count)]


def workload(axis, fields, count):
    if axis not in ("fields", "operations"):
        from workloads import make
        return make(axis, fields)
    return dict(schema="type Query { value: String! }\n", operations=operations(fields, count),
        source=source(count), resolver_source=source(count).replace(
            'Cow::Borrowed("value")', 'Cow::Owned(String::from("value"))'),
        operation_edit=operations(fields, count, True),
        schema_edit="type Query { value(suffix: String): String! }\n",
        expected=scalar_expected(fields, count), edited_expected=scalar_expected(fields, count, True),
        description=f"{count} registered operations, each selecting {fields} aliases of one root scalar")


def execute(binary, log, timeout, fields, count, edited=False, expected=None):
    if expected is None:
        expected = scalar_expected(fields, count, edited)
    return verify_output([binary], log, timeout, expected)


def add_arguments(parser):
    parser.add_argument("--widths", type=int, nargs="+", default=[1, 10, 100])
    parser.add_argument("--operation-counts", type=int, nargs="+", default=[10])
    parser.add_argument("--object-counts", type=int, nargs="+",
                        help="distinct object/model types with mixed fields; selects shape cases instead of scalar cases")
    parser.add_argument("--chain-depths", type=int, nargs="+",
                        help="distinct types in a dependency chain, with a shallow registered operation")
    parser.add_argument("--deep-chain", action="store_true",
                        help="also select every level of each --chain-depths schema")
    parser.add_argument("--nested-widths", type=int, nargs="+",
                        help="argument-bearing sibling selections inside one nested object")
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--schema-max-width", type=int, default=200,
                        help="skip schema edits above this width; argument binding can be expensive")
    parser.add_argument("--reuse-source", action="store_true",
                        help="reuse the previous immutable source snapshot for follow-up probes")
    parser.add_argument("--isolated-edits", action="store_true",
                        help="also measure schema comments and unused types without changing Rust cfg; requires object/nested shapes")
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--experiment-dir", type=Path, default=ROOT / "target/compile-scaling",
                        help="stable source snapshot, fixture paths, and Cargo cache")


def run_suite(args, parser):
    shape_sizes = [*(args.object_counts or []), *(args.chain_depths or []), *(args.nested_widths or [])]
    if min([args.samples, args.timeout, args.schema_max_width, *args.widths, *args.operation_counts, *shape_sizes]) <= 0:
        parser.error("counts, samples, and timeout must be positive")
    if args.deep_chain and not args.chain_depths:
        parser.error("--deep-chain requires --chain-depths")
    if args.isolated_edits and (not (args.object_counts or args.nested_widths) or args.chain_depths):
        parser.error("--isolated-edits requires --object-counts and/or --nested-widths, without --chain-depths")
    try:
        validate_environment()
        parent = args.experiment_dir.resolve()
        lock = lock_experiment(parent)
    except ValueError as error:
        parser.error(str(error))
    snapshot = parent / "source"
    if args.reuse_source:
        if not snapshot.is_dir():
            parser.error("--reuse-source requires an existing source snapshot")
    else:
        if snapshot.exists():
            parser.error("snapshot exists; use --reuse-source or choose a new --experiment-dir")
        snapshot_sources(snapshot)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    out = (args.output or parent / stamp).resolve()
    out.mkdir(parents=True, exist_ok=False)
    write_json(out / "source-hashes.json", {
        str(path.relative_to(snapshot)): hashlib.sha256(path.read_bytes()).hexdigest()
        for path in sorted(snapshot.rglob("*")) if path.is_file()})
    # Keep source paths stable as well as the target directory across runs, so
    # Cargo's dependency tracking cannot refer to another run's fixture files.
    fixture = parent / "fixture"
    (fixture / "src").mkdir(parents=True, exist_ok=True)
    (fixture / "Cargo.toml").write_text(f'''
[package]
name = "gqlift-compile-scaling-fixture"
version = "0.0.0"
edition = "2024"
publish = false
[workspace]
[dependencies]
gqlift = {{ path = {json.dumps(str(snapshot / 'crates/gqlift'))} }}
futures = "0.3"
[build-dependencies]
gqlift-build = {{ path = {json.dumps(str(snapshot / 'crates/gqlift-build'))} }}
''')
    if not (fixture / "Cargo.lock").exists():
        shutil.copyfile(ROOT / "Cargo.lock", fixture / "Cargo.lock")
    (fixture / "build.rs").write_text(BUILD_RS.replace(
        "SCHEMA_CFG", "" if args.isolated_edits else SCHEMA_CFG))
    # Resolve the active compiler once. Direct rustc invocations reuse the exact
    # libraries reported by Cargo, rather than guessing among cached artifacts.
    rustc = os.environ.get("RUSTC", "rustc")
    version = subprocess.check_output([rustc, "-Vv"], text=True).strip()
    sysroot = subprocess.check_output([rustc, "--print", "sysroot"], text=True).strip()
    rustc = str(Path(sysroot) / "bin/rustc")
    target = parent / "cargo-cache"
    cargo = ["cargo", "build", "--manifest-path", str(fixture / "Cargo.toml"),
             "--bin", "gqlift-compile-scaling-fixture", "--target-dir", str(target),
             "--offline", "--message-format=json"]
    cargo_env = os.environ.copy()
    cargo_env["CARGO_LOG"] = ",".join(filter(None, [
        cargo_env.get("CARGO_LOG"), "cargo::core::compiler::fingerprint=info"]))
    edit_stages = (["noop", "resolver", "operation", "schema_comment", "schema_unused", "schema"]
                   if args.isolated_edits else ["noop", "resolver", "operation", "schema"])
    manifest = {"rustc": version, "platform": platform.platform(), "cargo": cargo,
                "profile": "host dev, default compiler limits", "arguments": {key: str(value) if isinstance(value, Path) else value for key, value in vars(args).items()},
                "fixture": str(fixture), "source": str(snapshot),
                "target": str(target),
                "source_hashes_sha256": hashlib.sha256((out / "source-hashes.json").read_bytes()).hexdigest(),
                "samples": args.samples, "timeout": args.timeout,
                "schema_max_width": args.schema_max_width,
                "isolated_edits": args.isolated_edits, "edit_stages": edit_stages,
                "cargo_log": cargo_env.get("CARGO_LOG"),
                "environment": {key: value for key, value in os.environ.items()
                                if key in {"RUSTC", "RUSTFLAGS", "RUSTUP_TOOLCHAIN",
                                           "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET"}
                                or key.startswith("CARGO_PROFILE_")},
                "cases": [], "order_seed": 0}
    with Run(out, manifest, "scaling") as run:
        print(f"Results: {out}", flush=True)

        def build(label, directory):
            return cargo_build(cargo, directory / label, args.timeout, cargo_env, target,
                               "gqlift-compile-scaling-fixture", warmup=label == "warmup")

        if shape_sizes:
            cases = [("types", size, 1) for size in args.object_counts or []]
            cases += [("type-chain", size, 1) for size in args.chain_depths or []]
            if args.deep_chain:
                cases += [("deep-chain", size, 1) for size in args.chain_depths]
            cases += [("nested", size, 1) for size in args.nested_widths or []]
        else:
            cases = [("fields", width, 1) for width in args.widths]
            cases += [("operations", 10, count) for count in args.operation_counts]
        manifest["workloads"] = [{"axis": axis, "size": size, "operations": count}
                                 for axis, size, count in cases]
        manifest["expected_cases"] = len(cases) * args.samples
        # Warm dependencies once, outside measurements. No artifact cleaning.
        (fixture / "schema.graphql").write_text("type Query { value: String! }\n")
        (fixture / "operations.graphql").write_text(operations(1, 1))
        (fixture / "src/main.rs").write_text(source(1))
        warm, artifacts = build("warmup", out)
        manifest["warmup"] = warm
        run.save()
        if warm["exit_code"] != 0:
            raise SystemExit(f"Warmup failed: inspect {out}/warmup.stdout and .stderr")
        shutil.copyfile(fixture / "Cargo.lock", out / "Cargo.lock")
        manifest["lockfile_sha256"] = hashlib.sha256((out / "Cargo.lock").read_bytes()).hexdigest()
        libraries = {}
        dependency_dirs = {str(target / "debug/deps")}
        linked_paths = set()
        for artifact in artifacts:
            if artifact.get("reason") == "build-script-executed":
                linked_paths.update(artifact.get("linked_paths", []))
            if artifact.get("reason") == "compiler-artifact":
                dependency_dirs.update(str(Path(filename).parent) for filename in artifact["filenames"])
            if artifact.get("reason") == "compiler-artifact" and artifact["target"]["name"] in ("gqlift", "futures"):
                for filename in artifact["filenames"]:
                    if filename.endswith(".rlib"):
                        libraries[artifact["target"]["name"]] = filename
        if libraries.keys() != {"gqlift", "futures"}:
            raise SystemExit("Cargo did not report the required runtime libraries")
        manifest["libraries"] = libraries
        manifest["dependency_dirs"] = sorted(dependency_dirs)

        # Interleave sizes across rounds to reduce order/temperature bias.
        failed_cases = set()
        for sample in range(args.samples):
            order = cases.copy()
            random.Random(sample).shuffle(order)
            for axis, fields, count in order:
                if (axis, fields, count) in failed_cases:
                    print(f"Skipping repeated failure: {axis}, size={fields}, operations={count}", flush=True)
                    continue
                spec = workload(axis, fields, count)
                name = f"{axis}-f{fields}-o{count}-s{sample}"
                directory = out / name
                directory.mkdir()
                for path, content in [("schema.graphql", spec["schema"]),
                                      ("operations.graphql", spec["operations"]), ("src/main.rs", spec["source"])]:
                    (fixture / path).write_text(content)
                    (directory / Path(path).name).write_text(content)
                write_json(directory / "expected.json", spec["expected"])
                base, _ = build("base", directory)
                row = {"axis": axis, "fields": fields, "size": fields, "operations": count,
                       "description": spec["description"], "sample": sample, "base": base}
                manifest["cases"].append(row)
                run.save()
                if base.get("out_dir"):
                    generated = Path(base["out_dir"])
                    row["generation"] = base["last_generation"]
                    if (generated / "schema.rs").exists():
                        shutil.copyfile(generated / "schema.rs", directory / "schema.rs")
                if base["exit_code"] == 0 and not base["contaminated"]:
                    src = spec["source"].replace(
                        'concat!(env!("OUT_DIR"), "/schema.rs")', '"schema.rs"')
                    (directory / "main.rs").write_text(src)
                    compiler = [rustc, str(directory / "main.rs"), "--edition=2024",
                                "--crate-name", "compile_scaling", "-C", "opt-level=0",
                                "-C", "debuginfo=2", "-C", "debug-assertions=yes",
                                "-C", "codegen-units=256"]
                    for path in sorted(dependency_dirs):
                        compiler += ["-L", f"dependency={path}"]
                    for path in sorted(linked_paths):
                        compiler += ["-L", path]
                    for lib, path in libraries.items():
                        compiler += ["--extern", f"{lib}={path}"]
                    row["rustc_command"] = compiler
                    for stage, emit in [("check", "metadata"), ("compile", "link")]:
                        command = compiler + [f"--emit={emit}", "--out-dir", str(directory)]
                        row[stage], _ = invoke(command, directory / stage, args.timeout)
                        run.save()
                        if row[stage]["exit_code"] != 0:
                            break
                    if row.get("compile", {}).get("exit_code") == 0:
                        row["execute"] = execute(str(directory / "compile_scaling"), directory / "execute", args.timeout, fields, count, expected=spec["expected"])
                    edits = edit_stages.copy()
                    random.Random(sample).shuffle(edits)
                    edits.remove("noop")
                    edits.insert(0, "noop")
                    for edit in (edits
                                 if row.get("execute", {}).get("exit_code") == 0 else []):
                        if edit == "schema" and fields > args.schema_max_width:
                            row[edit] = {"skipped": "above --schema-max-width"}
                            continue
                        if args.isolated_edits:
                            edit_schema = (spec["schema_edit"] if edit == "schema" else spec["schema"])
                            if edit == "schema_comment":
                                edit_schema += "\n# An application schema comment.\n"
                            elif edit == "schema_unused":
                                edit_schema += "\ntype Unused { ignored: String }\n"
                            for path, content in [
                                ("src/main.rs", spec["resolver_source"] if edit == "resolver" else spec["source"]),
                                ("operations.graphql", spec["operation_edit"] if edit == "operation" else spec["operations"]),
                                ("schema.graphql", edit_schema),
                            ]:
                                write_if_changed(fixture / path, content)
                        elif edit == "resolver":
                            write_if_changed(fixture / "src/main.rs", spec["resolver_source"])
                        elif edit == "operation":
                            (fixture / "operations.graphql").write_text(spec["operation_edit"])
                        elif edit == "schema":
                            (fixture / "schema.graphql").write_text(spec["schema_edit"])
                        row[edit], _ = build(edit, directory)
                        if args.isolated_edits and row[edit].get("out_dir"):
                            generated = (Path(row[edit]["out_dir"]) / "schema.rs").read_text()
                            original = (directory / "schema.rs").read_text()
                            row[edit]["generated_source_changed"] = generated != original
                            row[edit]["generated_sha256"] = hashlib.sha256(generated.encode()).hexdigest()
                            diff = list(difflib.unified_diff(original.splitlines(), generated.splitlines()))
                            row[edit]["generated_lines_added"] = sum(line.startswith("+") and not line.startswith("+++") for line in diff)
                            row[edit]["generated_lines_removed"] = sum(line.startswith("-") and not line.startswith("---") for line in diff)
                            if generated != original:
                                (directory / f"generated-{edit}.rs").write_text(generated)
                        run.save()
                        if row[edit]["exit_code"] != 0 or row[edit]["contaminated"]:
                            break
                        expected = spec["edited_expected"] if edit == "operation" else spec["expected"]
                        row[edit + "_execute"] = execute(row[edit]["executable"], directory / (edit + "_execute"), args.timeout, fields, count, expected=expected)
                        if row[edit + "_execute"]["exit_code"] != 0:
                            break
                        if edit != "noop":
                            for path, content in [("src/main.rs", spec["source"]),
                                                  ("operations.graphql", spec["operations"]),
                                                  ("schema.graphql", spec["schema"])]:
                                write_if_changed(fixture / path, content)
                            restore = f"restore_{edit}"
                            row[restore], _ = build(restore, directory)
                            if row[restore]["exit_code"] != 0 or row[restore]["contaminated"]:
                                break
                            row[restore + "_execute"] = execute(row[restore]["executable"], directory / (restore + "_execute"), args.timeout, fields, count, expected=spec["expected"])
                            if row[restore + "_execute"]["exit_code"] != 0:
                                break
                failed_stages = [stage for stage, result in row.items() if isinstance(result, dict)
                                 and "exit_code" in result and (result["exit_code"] != 0 or result.get("contaminated"))]
                if failed_stages:
                    failed_cases.add((axis, fields, count))
                run.save()
                stages = [f"{key}={row[key]['seconds']:.3f}s" for key in
                          ["check", "compile", *edit_stages] if key in row and "seconds" in row[key]]
                print(f"{name}: " + ", ".join(stages), flush=True)
                if failed_stages:
                    print(f"  Failed stages: {', '.join(failed_stages)}; inspect {directory}", flush=True)

        shutil.copytree(fixture, out / "fixture")
        run.save()
        run.finish()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    add_arguments(parser)
    return run_suite(parser.parse_args(argv), parser)


if __name__ == "__main__":
    main()
