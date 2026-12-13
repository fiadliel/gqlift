"""Measure independent Cargo dev edits with Gqlift's default generated file layout."""

import datetime
import json
import os
from pathlib import Path
import random
import shutil
import subprocess

from support import (ROOT, Run, cargo_build, digest, lock_experiment, snapshot_sources,
                     validate_environment, verify_output, write_if_changed, write_json)
from workloads import objects

PACKAGE = "gqlift-incremental"
EDITS = ["noop", "resolver", "field", "alias", "selection"]
BUILD = '''fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .runtime_dispatch(true)
        .build().compile().unwrap();
}
'''
MAIN = '''fn main() {
    let context = gqlift::ResolverContext::empty();
    let variables = serde_json::json!({});
    for i in 0..COUNT {
        let op = schema::registered::Operation::by_name(&format!("Q{i}")).unwrap();
        let mut bytes = Vec::new();
        futures::executor::block_on(op.run_into(&Api, &context, &variables, &mut bytes)).unwrap();
        println!("{}", std::str::from_utf8(&bytes).unwrap());
    }
}
'''


def fixture(count, edit="noop"):
    spec = objects(count, add_field=edit == "field")
    source = spec["resolver_source" if edit == "resolver" else "source"]
    source = source[:source.index("fn main() {")] + MAIN.replace("COUNT", str(count))
    operations, expected = [], []
    for i, (root, data) in enumerate(spec["expected"][0]["data"].items()):
        fields = list(data)
        if i == 0 and edit == "alias":
            fields[fields.index("label")] = "caption: label"
            data["caption"] = data.pop("label")
        if i == 0 and edit == "selection":
            fields.remove("active")
            del data["active"]
        operations.append(f"query Q{i} {{ {root} {{ {' '.join(fields)} }} }}\n")
        expected.append({"data": {root: data}})
    return {"src/main.rs": source, "schema.graphql": spec["schema"],
            "operations.graphql": "".join(operations)}, expected


def generated(out):
    parts = out / "schema.rs.parts"
    names = (parts / "manifest").read_text().splitlines()[1:]
    paths = [out / "schema.rs", *(parts / name for name in names)]
    return {path.relative_to(out).as_posix(): (digest(path), path.stat().st_mtime_ns)
            for path in paths}


def check_reuse(record, before, after, edit):
    changed = sorted(name for name in before.keys() | after.keys()
                     if before.get(name) != after.get(name))
    record["changed"] = changed
    if edit == "noop" and record.get("fixture_recompiled"):
        record["regression"] = "unchanged inputs rebuilt the fixture"
    elif edit != "noop" and not record.get("fixture_recompiled"):
        record["regression"] = "edit did not rebuild the fixture"
    elif edit in ("noop", "resolver") and changed:
        record["regression"] = "generated files changed without a GraphQL edit"
    elif edit in ("field", "alias", "selection") and not changed:
        record["regression"] = "GraphQL edit did not change generated files"
    else:
        for path in changed:
            name = Path(path).name
            if path.startswith("schema.rs.parts/operations/"):
                if edit in ("alias", "selection") and name.startswith("q0_"):
                    continue
                if edit == "selection" and name == "shared.rs":
                    continue
            elif path.startswith("schema.rs.parts/objects/"):
                if edit in ("field", "selection") and name.startswith("object0_"):
                    continue
            else:
                continue
            record["regression"] = f"unexpected generated file change: {path}"
            break


def add_arguments(parser):
    parser.add_argument("--count", type=int, default=12, help="number of objects and queries")
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--timeout", type=float, default=240)
    parser.add_argument("--experiment-dir", type=Path, default=ROOT / "target/compile-incremental")
    parser.add_argument("--reuse-source", action="store_true")
    parser.add_argument("--output", type=Path)


def run_suite(args, parser):
    if args.count < 2 or args.samples < 1 or args.timeout <= 0:
        parser.error("use at least two objects and positive samples and timeout")
    validate_environment()
    parent = args.experiment_dir.resolve()
    lock = lock_experiment(parent)
    source, package, target = parent / "source", parent / "fixture", parent / "cargo-cache"
    if args.reuse_source:
        if not (source / "Cargo.toml").exists() or not (package / "Cargo.lock").exists():
            parser.error("--reuse-source requires an existing benchmark snapshot and fixture")
    else:
        if source.exists():
            parser.error("snapshot exists; use --reuse-source or a new --experiment-dir")
        snapshot_sources(source)
        (package / "src").mkdir(parents=True)
        shutil.copyfile(source / "Cargo.lock", package / "Cargo.lock")
    write_if_changed(package / "Cargo.toml", f'''[workspace]
resolver = "3"
[package]
name = "{PACKAGE}"
version = "0.0.0"
edition = "2024"
[dependencies]
gqlift = {{ path = "../source/crates/gqlift", features = ["interpreter"] }}
serde_json = "1"
futures = "0.3"
[build-dependencies]
gqlift-build = {{ path = "../source/crates/gqlift-build" }}
''')
    write_if_changed(package / "build.rs", BUILD)
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    output = (args.output or parent / stamp).resolve()
    output.mkdir(parents=True, exist_ok=False)
    env = os.environ.copy()
    env["CARGO_LOG"] = ",".join(filter(None, [env.get("CARGO_LOG"), "cargo::core::compiler::fingerprint=info"]))
    command = ["cargo", "build", "--manifest-path", str(package / "Cargo.toml"),
               "-p", PACKAGE, "--bin", PACKAGE, "--offline", "--target-dir", str(target),
               "--message-format=json"]
    manifest = {"source": str(source), "samples": args.samples, "expected_cases": args.samples,
                "edit_stages": EDITS, "cases": [], "profile": "dev", "features": ["interpreter"],
                "rustc": subprocess.check_output([env.get("RUSTC", "rustc"), "-Vv"], text=True).strip()}
    inputs = {edit: fixture(args.count, edit) for edit in EDITS}
    for edit, (files, expected) in inputs.items():
        dest = output / "inputs" / edit
        (dest / "src").mkdir(parents=True)
        for name, text in files.items():
            (dest / name).write_text(text)
        write_json(dest / "expected.json", expected)

    with Run(output, manifest, "incremental") as run:
        print(f"Results: {output}", flush=True)

        def build(row, directory, label, edit="noop"):
            files, expected = inputs[edit]
            for name, text in files.items():
                write_if_changed(package / name, text)
            record, _ = cargo_build(command, directory / label, args.timeout, env, target,
                                    PACKAGE, warmup=label == "warmup")
            row[label] = record
            run.save()
            if record["exit_code"] != 0 or record["contaminated"]:
                raise SystemExit(f"{label} failed or contaminated; inspect {directory}")
            verified = verify_output([record["executable"]], directory / (label + "-execute"),
                                     args.timeout, expected)
            row["execute" if label == "base" else label + "_execute"] = verified
            if not verified["verified"]:
                raise SystemExit(f"{label} response mismatch; inspect {directory}")
            return generated(Path(record["out_dir"]))

        initial = build(manifest, output, "warmup")
        manifest["generated_files"] = len(initial)
        for group, prefix in (("operations", "q"), ("objects", "object")):
            if sum(p.startswith(f"schema.rs.parts/{group}/{prefix}") for p in initial) != args.count:
                raise SystemExit(f"expected {args.count} split files for {group}")
        shutil.copytree(package, output / "fixture")
        for sample in range(args.samples):
            directory = output / f"sample-{sample}"
            directory.mkdir()
            edits = EDITS[1:]
            random.Random(sample).shuffle(edits)
            row = {"sample": sample, "size": args.count, "operations": args.count,
                   "order": ["noop", *edits]}
            manifest["cases"].append(row)
            before = build(row, directory, "base")
            for edit in row["order"]:
                if edit != "noop":
                    before = build(row, directory, "restore-" + edit)
                after = build(row, directory, edit, edit)
                record = row[edit]
                check_reuse(record, before, after, edit)
                run.save()
                print(f"{sample + 1}/{args.samples} {edit}: {record['seconds']:.3f}s, "
                      f"{len(record['changed'])} generated files changed", flush=True)
                if record.get("regression"):
                    raise SystemExit(record["regression"])
        run.finish()
    lock.close()
