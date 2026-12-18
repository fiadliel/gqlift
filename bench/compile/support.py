"""Shared fixture, process, and result handling for compile benchmarks."""

import datetime
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import signal
import statistics
import subprocess
import time


ROOT = Path(__file__).resolve().parents[2]
STAGES = {
    "generation": "generation", "check": "fresh_check", "compile": "fresh_compile",
    "noop": "noop_build", "resolver": "resolver_edit", "schema": "schema_edit",
    "operation": "query_edit", "schema_comment": "schema_comment_edit",
    "schema_unused": "unused_type_edit",
    "field": "field_addition", "alias": "nested_alias_edit", "selection": "selection_edit",
}


def timestamp():
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def source_digest(directory):
    hashes = {str(path.relative_to(directory)): digest(path)
              for path in sorted(directory.rglob("*"))
              if path.is_file() and path != directory / "provenance.json"}
    return hashlib.sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest()


def vcs_context():
    """Record a base revision without claiming it identifies the copied files."""
    if (ROOT / ".jj").is_dir():
        kind = "jj"
        command = ["jj", "--ignore-working-copy", "log", "-r", "@-", "--no-graph", "-T", "commit_id"]
    elif (ROOT / ".git").exists():
        kind, command = "git", ["git", "rev-parse", "HEAD"]
    else:
        return {"vcs": None, "base_revision": None}
    context = {"vcs": kind, "base_revision": None}
    try:
        result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, timeout=10)
        if result.returncode == 0 and result.stdout.strip():
            context["base_revision"] = result.stdout.strip()
        else:
            context["vcs_error"] = result.stderr.strip() or f"{kind} exited with status {result.returncode}"
    except (OSError, subprocess.TimeoutExpired) as error:
        context["vcs_error"] = str(error)
    return context


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def write_if_changed(path, content):
    if not path.exists() or path.read_text() != content:
        path.write_text(content)


def bump_mtime(path):
    """Advance mtime so Cargo treats the source file as modified."""
    now = time.time_ns()
    previous = path.stat().st_mtime_ns
    target = max(now, previous + 1_000_000)
    os.utime(path, ns=(target, target))


def lock_experiment(parent):
    parent.mkdir(parents=True, exist_ok=True)
    lock = (parent / "run.lock").open("a")
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        lock.close()
        raise ValueError(f"another benchmark is using {parent}") from None
    return lock


def validate_environment():
    """Keep Cargo profile measurements free of external compiler overrides."""
    overrides = [key for key, value in os.environ.items() if value and (
        key in {"RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET",
                "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER", "RUSTC_BOOTSTRAP"}
        or key.startswith("CARGO_PROFILE_"))]
    if overrides:
        raise ValueError("unset compiler/profile overrides: " + ", ".join(sorted(overrides)))


def snapshot_sources(destination):
    """Freeze library sources once at paths retained across benchmark runs."""
    import shutil

    destination.mkdir()
    shutil.copytree(ROOT / "crates", destination / "crates")
    for name in ("Cargo.lock", "README.md"):
        shutil.copyfile(ROOT / name, destination / name)
    manifest = (ROOT / "Cargo.toml").read_text()
    manifest = re.sub(r"(?m)^members = \[.*?\]",
                      'members = ["crates/gqlift", "crates/gqlift-loader", '
                      '"crates/gqlift-build", "crates/gqlift-frontend"]', manifest, count=1)
    (destination / "Cargo.toml").write_text(manifest)
    write_json(destination / "provenance.json", {"checkout": str(ROOT),
               "content_sha256": source_digest(destination),
               "captured_at": timestamp(), **vcs_context()})


def invoke(command, log, timeout, env=None, cwd=ROOT):
    """Time one process, retain its output, and terminate its children on timeout."""
    started = time.perf_counter()
    record = {"command": [str(arg) for arg in command], "cwd": str(cwd),
              "stdout": str(log.with_suffix(".stdout")),
              "stderr": str(log.with_suffix(".stderr"))}
    try:
        process = subprocess.Popen(command, cwd=cwd, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, env=env,
                                   start_new_session=True)
        try:
            stdout, stderr = process.communicate(timeout=timeout)
            record["exit_code"] = process.returncode
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            stdout, stderr = process.communicate()
            record.update(exit_code=None, timeout=True)
        except BaseException:
            os.killpg(process.pid, signal.SIGKILL)
            stdout, stderr = process.communicate()
            log.with_suffix(".stdout").write_text(stdout)
            log.with_suffix(".stderr").write_text(stderr)
            raise
    except OSError as error:
        stdout, stderr = "", str(error)
        record["exit_code"] = 1
    record["seconds"] = time.perf_counter() - started
    log.with_suffix(".stdout").write_text(stdout)
    log.with_suffix(".stderr").write_text(stderr)
    return record, stdout


def cargo_build(command, log, timeout, env, target, package, warmup=False):
    before = {str(path): path.stat().st_mtime_ns
              for path in target.glob("debug/build/**/out/generation.json")}
    record, stdout = invoke(command, log, timeout, env)
    messages = [json.loads(line) for line in stdout.splitlines() if line.startswith("{")]
    record["rebuilt_dependencies"] = []
    for message in messages:
        if message.get("reason") == "build-script-executed" and package in message["package_id"]:
            record["out_dir"] = message["out_dir"]
            generation = Path(message["out_dir"]) / "generation.json"
            if generation.exists():
                record["last_generation"] = json.loads(generation.read_text())
                record["build_script_ran"] = before.get(str(generation)) != generation.stat().st_mtime_ns
        if message.get("reason") == "compiler-artifact":
            if message["target"]["name"] == package:
                if message.get("executable"):
                    record["executable"] = message["executable"]
                record["fixture_recompiled"] = not message["fresh"]
            if not message["fresh"] and package not in message["package_id"]:
                record["rebuilt_dependencies"].append(message["package_id"])
    record["diagnostics"] = [message["message"] for message in messages
                             if message.get("reason") == "compiler-message"
                             and message["message"]["level"] == "error"]
    record["contaminated"] = bool((record["rebuilt_dependencies"] and not warmup)
        or "Blocking waiting for file lock" in log.with_suffix(".stderr").read_text())
    return record, messages


def verify_output(command, log, timeout, expected):
    record, stdout = invoke(command, log, timeout)
    record["verified"] = False
    if record["exit_code"] == 0:
        try:
            record["verified"] = [json.loads(line) for line in stdout.splitlines()] == expected
        except ValueError:
            pass
        if not record["verified"]:
            record["exit_code"] = 1
    binary = Path(command[0])
    if binary.is_file():
        record["binary_sha256"] = digest(binary)
        record["binary_bytes"] = binary.stat().st_size
    return record


def measurements(manifest, suite):
    """Normalize stage results without admitting failed or unverified timings."""
    stages = [] if suite == "incremental" else ["generation", "check", "compile"]
    stages.extend(manifest.get("edit_stages", ["noop", "resolver", "schema", "operation"]))
    for case in manifest["cases"]:
        dimensions = {key: case[key] for key in ("engine", "axis", "size", "operations") if key in case}
        baseline = case.get("base", {})
        baseline_valid = (baseline.get("exit_code") == 0 and not baseline.get("contaminated")
                          and case.get("execute", {}).get("verified", False))
        for stage in stages:
            if stage == "generation" and case.get("engine") in ("object", "simple"):
                continue
            record = case.get(stage, {})
            observation = {"name": STAGES[stage], "unit": "s", "dimensions": dimensions,
                           "sample": case["sample"], "status": "failed"}
            if record.get("skipped"):
                observation.update(status="skipped", reason=record["skipped"])
            elif not baseline_valid:
                observation["reason"] = "baseline build or response validation failed"
            elif record.get("contaminated"):
                observation["reason"] = "dependency rebuild or Cargo lock wait"
            elif record.get("regression"):
                observation["reason"] = record["regression"]
            elif stage == "generation" and not baseline.get("build_script_ran"):
                observation["reason"] = "generator did not run for this sample"
            elif record.get("exit_code", 0) != 0 or "seconds" not in record:
                observation["reason"] = "stage failed, timed out, or did not run"
            elif stage not in ("generation", "check", "compile") and not (
                record.get("execute", {}) if suite == "comparison"
                else case.get(stage + "_execute", {})).get("verified"):
                observation["reason"] = "edited response validation failed"
            elif suite == "incremental" and "changed" not in record:
                observation["reason"] = "generated file validation incomplete"
            else:
                observation.update(status="passed", value=record["seconds"])
            yield observation
            if suite == "incremental" and observation["status"] == "passed":
                yield {**observation, "name": "generated_files_changed", "unit": "files",
                       "dimensions": {**dimensions, "edit": stage}, "value": len(record["changed"])}
        if baseline_valid and "bytes" in case.get("generation", {}):
            yield {"name": "generated_source_size", "unit": "bytes", "dimensions": dimensions,
                   "sample": case["sample"], "status": "passed", "value": case["generation"]["bytes"]}


def summarize(observations, requested):
    groups = {}
    for sample in observations:
        key = sample["name"], sample["unit"], json.dumps(sample["dimensions"], sort_keys=True)
        groups.setdefault(key, []).append(sample)
    metrics = []
    for (name, unit, dimensions), samples in sorted(groups.items()):
        values = [sample["value"] for sample in samples if sample["status"] == "passed"]
        metric = {"name": name, "unit": unit, "dimensions": json.loads(dimensions),
                  "requested_samples": requested, "successful_samples": len(values),
                  "failed_samples": sum(sample["status"] == "failed" for sample in samples),
                  "skipped_samples": sum(sample["status"] == "skipped" for sample in samples),
                  "samples": values}
        if values:
            metric.update(median=statistics.median(values), min=min(values), max=max(values))
        metrics.append(metric)
    return metrics


class Run:
    """Save partial results on failure and use one metrics schema across suites."""

    def __init__(self, output, manifest, suite):
        self.output, self.manifest, self.suite = output, manifest, suite
        self.info = {"schema_version": 1, "suite": suite, "status": "running",
                     "started_at": timestamp(),
                     "host": {"os": platform.platform(), "machine": platform.machine(),
                              "cpu_count": os.cpu_count()}}
        self.info["harness_sha256"] = {path.name: digest(path)
                                      for path in sorted(Path(__file__).parent.glob("*.py"))}
        provenance = Path(manifest["source"]) / "provenance.json"
        source = json.loads(provenance.read_text()) if provenance.exists() else {
            "checkout": manifest["source"]}
        if "revision" in source:
            source["last_snapshot_revision"] = source.pop("revision")
        source["content_sha256"] = source_digest(Path(manifest["source"]))
        self.info["source"] = source
        self.manifest["run"] = self.info

    def __enter__(self):
        self.save()
        return self

    def save(self):
        observations = list(measurements(self.manifest, self.suite))
        metrics = summarize(observations, self.manifest["samples"])
        write_json(self.output / "manifest.json", self.manifest)
        configuration = {key: value for key, value in self.manifest.items()
                         if key not in ("cases", "warmup", "warmups", "run")}
        write_json(self.output / "metrics.json", {**self.info, "configuration": configuration,
                                                  "metrics": metrics, "measurements": observations})

    def finish(self):
        observations = list(measurements(self.manifest, self.suite))
        failed = [sample for sample in observations if sample["status"] == "failed"]
        incomplete = [metric for metric in summarize(observations, self.manifest["samples"])
                      if metric["successful_samples"] + metric["skipped_samples"] < metric["requested_samples"]]
        failed_commands = [record for case in self.manifest["cases"] for record in case.values()
                           if isinstance(record, dict) and "exit_code" in record
                           and (record["exit_code"] != 0 or record.get("contaminated"))]
        if (failed or failed_commands or incomplete or not self.manifest["cases"]
                or len(self.manifest["cases"]) != self.manifest.get("expected_cases", len(self.manifest["cases"]))):
            raise SystemExit(f"benchmark failed; inspect {self.output / 'manifest.json'}")

    def __exit__(self, exc_type, error, traceback):
        self.info.update(status="failed" if exc_type else "passed", finished_at=timestamp())
        if error is not None:
            self.info["failure"] = str(error) or type(error).__name__
        self.save()
