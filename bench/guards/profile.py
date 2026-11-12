#!/usr/bin/env python3
"""Profile only the schema-width fixture with the existing stable compiler and cache."""

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
BASE = ROOT / "target/guard-compiler-profile"
WIDTH = BASE / "width"
SUMMARY = os.environ.get("GQLIFT_PROFILE_SUMMARY", "summarize")
TRACE = os.environ.get("GQLIFT_PROFILE_TRACE", "crox")
spec = importlib.util.spec_from_file_location("guard_compile", Path(__file__).with_name("compile.py"))
width = importlib.util.module_from_spec(spec)
spec.loader.exec_module(width)
width.BASE = WIDTH
width.FIXTURE = WIDTH / "fixture"
width.CARGO[3] = str(width.FIXTURE / "Cargo.toml")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def seconds(value):
    return value["secs"] + value["nanos"] / 1e9


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def prepare(args):
    width.prepare(argparse.Namespace(fields=[18, 1800]))
    wrapper = BASE / "rustc-wrapper.py"
    wrapper.write_text('''#!/usr/bin/env python3
import json, os, sys
compiler, *arguments = sys.argv[1:]
env = os.environ.copy()
if '--crate-name' in arguments and arguments[arguments.index('--crate-name') + 1] == 'gqlift_guard_schema_width':
    env['RUSTC_BOOTSTRAP'] = 'gqlift_guard_schema_width'
    keys = ['OUT_DIR', 'CARGO_MANIFEST_DIR', 'CARGO_MANIFEST_PATH', 'CARGO_PKG_NAME', 'CARGO_PKG_VERSION', 'CARGO_CRATE_NAME', 'CARGO_BIN_NAME']
    with open(os.path.join(os.path.dirname(__file__), 'rustc-commands.jsonl'), 'a') as output:
        output.write(json.dumps({'command': [compiler, *arguments], 'environment': {key: env[key] for key in keys if key in env}}) + '\\n')
os.execvpe(compiler, [compiler, *arguments], env)
''')
    wrapper.chmod(0o755)
    write_json(BASE / "manifest.json", {
        "rustc": subprocess.check_output(["rustc", "-Vv"], text=True),
        "harness_sha256": digest(Path(__file__)), "wrapper_sha256": digest(wrapper),
        "tools": {tool: digest(Path(shutil.which(tool) or tool)) for tool in [SUMMARY, TRACE]}, "stages": {},
        "notes": ["Stable Rust 1.100.0; RUSTC_BOOTSTRAP is scoped to the final fixture crate only.",
                  "Profiling flags affect only the final package; dependency features, release profile, target and cache are unchanged.",
                  "Instrumented compiler timings are diagnostics, not ordinary build measurements.",
                  "Compiler phases can be nested or parallel; do not sum inclusive durations."],
    })


def select(args):
    width.select(argparse.Namespace(fields=args.fields, guards=args.guards, policy="annotations"))


def profile(args):
    state = width.state()
    assert state["selected"]["fields"] == args.fields
    manifest = json.loads((BASE / "manifest.json").read_text())
    assert manifest["harness_sha256"] == digest(Path(__file__))
    assert manifest["wrapper_sha256"] == digest(BASE / "rustc-wrapper.py")
    assert args.label not in manifest["stages"]
    out = BASE / args.label
    out.mkdir(exist_ok=False)
    profiles = out / "profiles"
    profiles.mkdir()
    flags = ["-Ztime-passes", "-Ztime-passes-format=json"]
    if not args.passes_only:
        events = "default,query-keys,function-args" if args.query_keys else "default"
        flags += [f"-Zself-profile={profiles}", f"-Zself-profile-events={events}"]
    cargo = width.CARGO.copy()
    cargo[1] = "rustc"
    cargo += ["--config", "build.rustc-wrapper=" + json.dumps(str(BASE / "rustc-wrapper.py")), "--", *flags]
    start = time.perf_counter()
    print("Profiling:", state["selected"], "logs:", out, flush=True)
    with (out / "cargo.stdout").open("w") as stdout, (out / "cargo.stderr").open("w") as stderr:
        result = subprocess.run(cargo, cwd=ROOT, stdout=stdout, stderr=stderr, check=False)
    record = {"selected": state["selected"], "command": cargo, "cargo_seconds": time.perf_counter() - start,
              "exit_code": result.returncode, "flags": flags, "source_sha256": state["source_sha256"]}
    messages = [json.loads(line) for line in (out / "cargo.stdout").read_text().splitlines() if line.startswith("{")]
    record["rebuilt_dependencies"] = [message["package_id"] for message in messages if message.get("reason") == "compiler-artifact"
                                        and not message["fresh"] and width.PACKAGE not in message["package_id"]]
    for message in messages:
        if message.get("reason") == "build-script-executed" and width.PACKAGE in message["package_id"]:
            generated = Path(message["out_dir"])
            record["generation"] = json.loads((generated / "generation.json").read_text())
            record["generated_sha256"] = digest(generated / "schema.rs")
            record["out_dir"] = str(generated)
            (out / "schema.rs").write_bytes((generated / "schema.rs").read_bytes())
        if message.get("reason") == "compiler-artifact" and message.get("executable") and width.PACKAGE in message["package_id"]:
            record["executable"] = message["executable"]
    passes = [json.loads(line[6:]) for line in (out / "cargo.stderr").read_text().splitlines() if line.startswith("time: {")]
    grouped = {}
    for item in passes:
        phase = grouped.setdefault(item["pass"], {"pass":item["pass"], "time":0.0, "count":0, "rss_max":0})
        phase["time"] += item["time"]
        phase["count"] += 1
        phase["rss_max"] = max(phase["rss_max"], item.get("rss_start", 0), item.get("rss_end", 0))
    record["passes"] = list(grouped.values())
    record["profiles"] = [str(path) for path in profiles.glob("*.mm_profdata")]
    manifest["stages"][args.label] = record
    write_json(BASE / "manifest.json", manifest)
    if result.returncode:
        for message in messages:
            if message.get("reason") == "compiler-message": print(message["message"]["rendered"])
        raise RuntimeError((out / "cargo.stderr").read_text())
    assert len(record["profiles"]) == (0 if args.passes_only else 1)
    if args.fields != 18:
        assert record["rebuilt_dependencies"] == [], "unexpected dependency rebuild; inspect fingerprints"
    run = subprocess.run([record["executable"]], capture_output=True, text=True, check=True)
    record["measurements"] = json.loads(run.stdout)
    assert all(row["measurements"]["verified"] for row in record["measurements"]["results"])
    record["binary_sha256"] = digest(Path(record["executable"]))
    write_json(BASE / "manifest.json", manifest)
    print(json.dumps({key:record[key] for key in ["cargo_seconds", "rebuilt_dependencies", "profiles"]}, indent=2))
    print(json.dumps(sorted(record["passes"], key=lambda row: row["time"], reverse=True)[:15], indent=2))


def summarize(args):
    manifest = json.loads((BASE / "manifest.json").read_text())
    record = manifest["stages"][args.label]
    for profile in record["profiles"]:
        subprocess.run([SUMMARY, "summarize", profile, "--json"], check=True, capture_output=True, text=True)
        source = Path(profile).with_suffix(".json")
        summary = json.loads(source.read_text())
        record["summary_sha256"] = digest(source)
        record["total_profile_seconds"] = seconds(summary["total_time"])
        rows = [{"label":row["label"], "self_seconds":seconds(row["self_time"]),
                 "inclusive_seconds":seconds(row["time"]), "invocations":row["invocation_count"],
                 "cache_misses":row["number_of_cache_misses"], "cache_hits":row["number_of_cache_hits"]}
                for row in summary["query_data"]]
        record["query_times"] = sorted(rows, key=lambda row:row["self_seconds"], reverse=True)
    write_json(BASE / "manifest.json", manifest)
    print(json.dumps(record["query_times"][:25], indent=2))


def trace(args):
    manifest = json.loads((BASE / "manifest.json").read_text())
    record = manifest["stages"][args.label]
    out = BASE / args.label / "trace"
    out.mkdir(exist_ok=False)
    subprocess.run([TRACE, "--minimum-duration", str(args.minimum_us), *record["profiles"]], cwd=out, check=True)
    path = out / "chrome_profiler.json"
    record["trace"] = {"path":str(path), "sha256":digest(path), "minimum_us":args.minimum_us}
    write_json(BASE / "manifest.json", manifest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("prepare")
    p = sub.add_parser("select")
    p.add_argument("--fields", type=int, required=True, choices=[18, 1800])
    p.add_argument("--guards", required=True, choices=["off", "on"])
    for name in ["profile", "summarize", "trace"]:
        p = sub.add_parser(name)
        p.add_argument("--label", required=True)
        if name == "profile":
            p.add_argument("--fields", type=int, required=True, choices=[18, 1800])
            p.add_argument("--passes-only", action="store_true", help="Omit expensive query-key recording.")
            p.add_argument("--query-keys", action="store_true", help="Record item/type names; can write several GiB.")
        if name == "trace": p.add_argument("--minimum-us", type=int, default=1000)
    args = parser.parse_args()
    if getattr(args, "passes_only", False) and args.query_keys:
        parser.error("--query-keys requires self profiling; omit --passes-only")
    globals()[args.action](args)


if __name__ == "__main__":
    main()
