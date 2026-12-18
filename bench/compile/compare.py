#!/usr/bin/env python3
"""Compare equivalent gqlift and async-graphql schemas with warm dependencies."""

import argparse
import datetime
import json
import os
from pathlib import Path
import platform
import random
import shutil
import subprocess

from comparison_workloads import ENGINES, fixture, schema_signature
from support import (ROOT, Run, bump_mtime, cargo_build, digest, invoke, lock_experiment,
                     snapshot_sources, validate_environment, verify_output, write_if_changed, write_json)


BUILD = '''fn main() {
    println!("cargo:rerun-if-changed=schema.graphql");
    println!("cargo:rerun-if-changed=operations.graphql");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let start = std::time::Instant::now();
    // Keep the two-file layout measured and copied by this benchmark.
    gqlift_build::Compiler::builder().schema("schema.graphql").split_files(false)
        .operations("operations.graphql").runtime_dispatch(DYNAMIC)
        .output(out.join("schema.rs")).build().compile().unwrap();
    std::fs::write(out.join("generation.json"), format!(
        "{{\\\"seconds\\\":{},\\\"bytes\\\":{}}}", start.elapsed().as_secs_f64(),
        std::fs::metadata(out.join("schema.rs")).unwrap().len()
        + std::fs::metadata(out.join("schema.rs.parts/objects.rs")).unwrap().len())).unwrap();
}
'''


def prepare(parent):
    snapshot = parent / "source"
    snapshot_sources(snapshot)
    workspace = parent / "fixture"
    workspace.mkdir()
    members = [*ENGINES, *(f"fresh-{engine}" for engine in ENGINES)]
    (workspace / "Cargo.toml").write_text(
        '[workspace]\nresolver = "3"\nmembers = ' + json.dumps(members)
        + '\n\n[profile.dev-fresh]\ninherits = "dev"\nincremental = false\n'
    )
    shutil.copyfile(ROOT / "Cargo.lock", workspace / "Cargo.lock")
    for engine in ENGINES:
        package = workspace / engine
        (package / "src").mkdir(parents=True)
        fresh = workspace / f"fresh-{engine}"
        (fresh / "src").mkdir(parents=True)
        if engine in ("object", "simple"):
            deps = 'async-graphql = { version = "=7.2.1", default-features = false }\n'
            build_deps = ""
        else:
            features = ', features = ["interpreter"]' if engine == "interpreted" else ""
            deps = f'gqlift = {{ path = {json.dumps(str(snapshot / "crates/gqlift"))}{features} }}\n'
            build_deps = f'[build-dependencies]\ngqlift-build = {{ path = {json.dumps(str(snapshot / "crates/gqlift-build"))} }}\n'
            (package / "build.rs").write_text(BUILD.replace("DYNAMIC", str(engine == "interpreted").lower()))
        common = '''version = "0.0.0"
edition = "2024"
publish = false
[dependencies]
futures = "0.3"
serde_json = "1"
''' + deps
        (package / "Cargo.toml").write_text(f'[package]\nname = "compare-{engine}"\n' + common + build_deps)
        (fresh / "Cargo.toml").write_text(f'[package]\nname = "fresh-{engine}"\n' + common)
    return snapshot, workspace


def install(package, spec):
    for name, content in (("src/main.rs", spec["source"]), ("schema.graphql", spec["schema"]),
                          ("operations.graphql", spec["operations"]), ("src/query.graphql", spec["query"])):
        write_if_changed(package / name, content)


def add_arguments(parser):
    parser.add_argument("--counts", type=int, nargs="+", default=[10, 50, 100])
    parser.add_argument("--engines", choices=ENGINES, nargs="+", default=list(ENGINES))
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--timeout", type=float, default=240)
    parser.add_argument("--reuse-source", action="store_true")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--experiment-dir", type=Path,
                        default=ROOT / "target/compile-comparison",
                        help="isolated source snapshot, fixtures, and persistent Cargo cache")


def run_suite(args, parser):
    if min([*args.counts, args.samples, args.timeout]) <= 0:
        parser.error("counts, samples, and timeout must be positive")
    try:
        validate_environment()
        parent = args.experiment_dir.resolve()
        lock = lock_experiment(parent)
    except ValueError as error:
        parser.error(str(error))
    if args.reuse_source:
        snapshot, workspace = parent / "source", parent / "fixture"
        if not (snapshot.exists() and workspace.exists()):
            parser.error("--reuse-source requires an existing snapshot and fixture")
    else:
        if (parent / "source").exists():
            parser.error("snapshot exists; use --reuse-source to retain its exact sources and cache")
        snapshot, workspace = prepare(parent)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    out = (args.output or parent / stamp).resolve()
    out.mkdir(parents=True, exist_ok=False)
    write_json(out / "source-hashes.json", {str(p.relative_to(snapshot)): digest(p)
               for p in sorted(snapshot.rglob("*")) if p.is_file()})
    target = parent / "cargo-cache"
    rustc = os.environ.get("RUSTC", "rustc")
    version = subprocess.check_output([rustc, "-Vv"], text=True).strip()
    env = os.environ.copy()
    env["CARGO_LOG"] = ",".join(filter(None, [env.get("CARGO_LOG"),
                                              "cargo::core::compiler::fingerprint=info"]))
    manifest = {"rustc": version, "platform": platform.platform(), "profile": "host dev, default compiler limits",
                "async_graphql": "=7.2.1, default-features=false, no optional features",
                "gqlift_features": {"registered": "default", "interpreted": "default + interpreter"},
                "introspection": "default enabled; gqlift registered emits it only when selected",
                "source": str(snapshot), "source_hashes_sha256": digest(out / "source-hashes.json"),
                "target": str(target), "samples": args.samples, "timeout": args.timeout,
                "environment": {key: os.environ.get(key) for key in ("RUSTC", "RUSTUP_TOOLCHAIN", "CARGO_BUILD_JOBS")},
                "warmups": {}, "cases": [], "order_seeds": list(range(args.samples)),
                "engines": args.engines, "counts": args.counts,
                "expected_cases": len(args.engines) * len(args.counts) * args.samples,
                "arguments": {key: str(value) if isinstance(value, Path) else value for key, value in vars(args).items()}}
    with Run(out, manifest, "comparison") as run:
        print(f"Results: {out}", flush=True)

        def save():
            run.save()

        def build(engine, directory, label, warmup=False):
            command = ["cargo", "build", "--manifest-path", str(workspace / "Cargo.toml"),
                       "-p", f"compare-{engine}", "--bin", f"compare-{engine}", "--offline",
                       "--target-dir", str(target), "--message-format=json"]
            return cargo_build(command, directory / label, args.timeout, env, target,
                               f"compare-{engine}", warmup=warmup)

        def fresh_build(engine, directory, label, subcommand="build", warmup=False):
            command = ["cargo", subcommand, "--manifest-path", str(workspace / "Cargo.toml"),
                       "-p", f"fresh-{engine}", "--bin", f"fresh-{engine}",
                       "--profile", "dev-fresh", "--offline",
                       "--target-dir", str(target), "--message-format=json"]
            return cargo_build(command, directory / label, args.timeout, env, target,
                               f"fresh-{engine}", warmup=warmup)

        def verify(binary, directory, label, spec, check_sdl=False):
            query = directory / (label + "-query.graphql")
            query.write_text(spec["query"])
            record = verify_output([binary, str(query)], directory / label, args.timeout, spec["expected"])
            if record["exit_code"] == 0:
                if check_sdl:
                    sdl_record, sdl = invoke([binary, "--sdl"], directory / (label + "-sdl"), args.timeout)
                    record["schema_verified"] = (sdl_record["exit_code"] == 0 and
                        schema_signature(sdl) == schema_signature(spec["schema"]))
                    record["verified"] &= record["schema_verified"]
                if not record["verified"]:
                    record["exit_code"] = 1
            return record

        # Fix each package/feature scope before the first Cargo command, and prime
        # dependencies outside measured samples. Every Cargo command is sequential.
        # Cargo loads every member manifest, including unselected packages.
        for engine in ENGINES:
            install(workspace / engine, fixture(engine, 1))
            write_if_changed(workspace / f"fresh-{engine}" / "src/main.rs", "fn main() {}\n")
        for engine in args.engines:
            record, _ = build(engine, out, "warmup-" + engine, warmup=True)
            manifest["warmups"][engine] = record
            save()
            if record["exit_code"] != 0:
                raise SystemExit(f"Warmup failed for {engine}; inspect {out}")
            for stage, subcommand in (("check", "check"), ("compile", "build")):
                fresh_record, _ = fresh_build(engine, out, f"warmup-{engine}-{stage}",
                                              subcommand=subcommand, warmup=True)
                manifest["warmups"][f"{engine}_{stage}"] = fresh_record
                save()
                if fresh_record["exit_code"] != 0:
                    raise SystemExit(f"Fresh {stage} warmup failed for {engine}; inspect {out}")
        shutil.copyfile(workspace / "Cargo.lock", out / "Cargo.lock")
        manifest["lockfile_sha256"] = digest(out / "Cargo.lock")
        failed = set()
        for sample in range(args.samples):
            order = [(engine, size) for engine in args.engines for size in args.counts]
            random.Random(sample).shuffle(order)
            for engine, size in order:
                if (engine, size) in failed:
                    continue
                print(f"sample {sample + 1}/{args.samples}: {engine}, {size} objects", flush=True)
                directory = out / f"{engine}-{size}-s{sample}"
                directory.mkdir()
                spec = fixture(engine, size)
                package = workspace / engine
                install(package, spec)
                (directory / "main.rs").write_text(spec["source"])
                (directory / "query.graphql").write_text(spec["query"])
                (directory / "schema.graphql").write_text(spec["schema"])
                write_json(directory / "expected.json", spec["expected"])
                if engine in ("registered", "interpreted"):
                    # Measure a new generator invocation even if the fixture bytes match warmup.
                    os.utime(package / "schema.graphql", None)
                base, messages = build(engine, directory, "base")
                row = {"engine": engine, "size": size, "sample": sample, "base": base,
                       "source_sha256": digest(directory / "main.rs"), "schema_sha256": digest(directory / "schema.graphql"),
                       "query_sha256": digest(directory / "query.graphql")}
                manifest["cases"].append(row)
                save()
                if base["exit_code"] != 0 or base["contaminated"]:
                    failed.add((engine, size))
                    continue
                fresh_src = workspace / f"fresh-{engine}" / "src"
                src = spec["source"]
                if base.get("out_dir"):
                    generated = Path(base["out_dir"]) / "schema.rs"
                    objects = generated.parent / "schema.rs.parts" / "objects.rs"
                    for dest in (directory, fresh_src):
                        shutil.copyfile(generated, dest / "schema.rs")
                        (dest / "schema.rs.parts").mkdir(exist_ok=True)
                        shutil.copyfile(objects, dest / "schema.rs.parts" / "objects.rs")
                    row["objects_sha256"] = digest(objects)
                    # Archive and compile the identical generated bytes without a
                    # mutable OUT_DIR dependency on subsequent incremental edits.
                    src = src.replace('concat!(env!("OUT_DIR"), "/schema.rs")', '"schema.rs"')
                    (directory / "main.rs").write_text(src)
                    row["generated_sha256"] = digest(generated)
                    row["generation"] = base["last_generation"]
                fresh_main = fresh_src / "main.rs"
                fresh_main.write_text(src)
                row["compiled_source_sha256"] = digest(directory / "main.rs")
                for stage, subcommand in (("check", "check"), ("compile", "build")):
                    bump_mtime(fresh_main)
                    row[stage], _ = fresh_build(engine, directory, stage, subcommand=subcommand)
                    save()
                    if row[stage]["exit_code"] != 0 or row[stage]["contaminated"]:
                        break
                if (row.get("compile", {}).get("exit_code") != 0
                        or row.get("compile", {}).get("contaminated")):
                    failed.add((engine, size))
                    continue
                row["execute"] = verify(row["compile"]["executable"], directory, "execute", spec,
                                        engine in ("object", "simple"))
                if row["execute"]["exit_code"] != 0:
                    failed.add((engine, size))
                    save()
                    continue
                # Independent edits: restore baseline and its incremental artifacts
                # between changes; never clear, copy, or fork the Cargo cache.
                edits = ["resolver", "schema", "operation"]
                random.Random(sample).shuffle(edits)
                for edit in ["noop", *edits]:
                    if edit != "noop":
                        install(package, spec)
                        restore, _ = build(engine, directory, "restore-" + edit)
                        row["restore-" + edit] = restore
                        if restore["exit_code"] != 0 or restore["contaminated"]:
                            break
                    variant = fixture(engine, size, None if edit == "noop" else edit)
                    install(package, variant)
                    record, _ = build(engine, directory, edit)
                    row[edit] = record
                    if record["exit_code"] == 0 and not record["contaminated"]:
                        record["execute"] = verify(record["executable"], directory, edit + "-execute", variant,
                                                   engine in ("object", "simple"))
                    save()
                save()
        shutil.copytree(workspace, out / "fixture")
        save()
        run.finish()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    add_arguments(parser)
    return run_suite(parser.parse_args(argv), parser)


if __name__ == "__main__":
    main()
