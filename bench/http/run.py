#!/usr/bin/env python3
"""Repeatable HTTP benchmarks using zrk 3.0.0; Python standard library only."""

import argparse
from collections import Counter
import datetime
import errno
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shlex
import signal
import socket
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request


from servers.config import JIT_SERVERS, JVM_SERVERS, NODE_SERVERS, SERVERS, cache_policies, default_cache, family


ROOT = Path(__file__).resolve().parents[2]
BUILD = ["cargo", "build", "-p", "gqlift-bench-http", "--features", "server,async-graphql-server,juniper-server",
         "--release", "--bin", "server", "--bin", "async-graphql-server", "--bin", "users-posts-server"]
REFERENCE_ROOT = ROOT.parent / "gqlift-reference"
REFERENCE_BUILD = ["cargo", "build", "--manifest-path", str(REFERENCE_ROOT / "Cargo.toml"),
                   "-p", "gqlift-users-posts-bench", "--release", "--offline", "--locked",
                   "--target-dir", str(ROOT / "target/reference-users-posts")]
HEADERS = {"Content-Type": "application/json", "Accept": "application/graphql-response+json"}
EXTERNAL_SERVERS = SERVERS
SERVERS_ROOT = ROOT / "bench/http/servers"


def external_config(args):
    engine = args.start_external
    cache = args.external_cache or default_cache(engine)
    if cache not in cache_policies(engine):
        reason = "; retain compiled queries" if engine == "mercurius-jit" else ""
        raise ValueError(engine + " requires --external-cache " + default_cache(engine) + reason)
    binaries = {
        "node": SERVERS_ROOT / "node/server.mjs",
        "gqlgen": ROOT / "target/http-servers/gqlgen-server",
        "hotchocolate": ROOT / "target/http-servers/hotchocolate/hotchocolate-server.dll",
        "caliban": ROOT / "target/http-servers/caliban.jar",
        "graphql-java": ROOT / "target/http-servers/graphql-java.jar",
    }
    binary = args.server_binary.resolve() if args.server_binary else binaries[family(engine)]
    if engine in NODE_SERVERS:
        command = ["mise", "exec", "--", "node", str(binary), engine]
    elif engine == "hotchocolate":
        command = ["mise", "exec", "--", "dotnet", str(binary)]
    elif engine in JVM_SERVERS:
        command = ["mise", "exec", "--", "java", "-XX:ActiveProcessorCount=" + str(args.server_threads), "-jar", str(binary)]
    else:
        command = [str(binary)]
    build = [sys.executable, str(SERVERS_ROOT / "build.py"), "--server", engine]
    return cache, binary, command, build


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def command_output(command):
    result = subprocess.run(command, cwd=ROOT, text=True, capture_output=True)
    return {"exit_code": result.returncode, "stdout": result.stdout.strip(),
            "stderr": result.stderr.strip()}


def managed_url(url, automatic_port):
    """Probe a requested port, or ask the OS for an unused local port."""
    target = urllib.parse.urlsplit(url)
    port = target.port if target.port is not None else 80
    with socket.socket() as probe:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            probe.bind((target.hostname, 0 if automatic_port else port))
        except OSError as error:
            if error.errno == errno.EADDRINUSE:
                raise ValueError("%s:%d is already in use; omit --url to choose a free port "
                                 "or specify another port" % (target.hostname, port)) from error
            raise
        if automatic_port or port == 0:
            return urllib.parse.urlunsplit(target._replace(
                netloc="%s:%d" % (target.hostname, probe.getsockname()[1])))
    return url


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def validate(url, body, expected, audit=False, capture_to=None, method="POST", headers=None):
    # Like zrk, contact the target directly, without environment proxy settings.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    headers = dict(HEADERS if headers is None else headers)
    if audit:
        headers["X-Benchmark-Loader-Stats"] = "1"
    request = urllib.request.Request(url, data=None if method in ("GET", "HEAD") else body,
                                     headers=headers, method=method)
    with opener.open(request, timeout=2) as response:
        raw = response.read()
        actual = json.loads(raw)
        stats = None
        if audit:
            extensions = actual.get("extensions", {})
            stats = extensions.pop("benchmarkLoader", None)
            if not isinstance(stats, dict):
                raise ValueError("target did not return benchmark loader diagnostics")
            if not extensions:
                actual.pop("extensions", None)
        if response.status != 200 or actual != expected or actual.get("errors"):
            raise ValueError("response differs from the workload's expected JSON: " + repr(actual))
        if capture_to is not None:
            capture_to.write_bytes(raw)
        return stats


def wait_ready(url, body, expected, server, seconds, method="POST", headers=None, ready_file=None):
    end = time.monotonic() + seconds
    while True:
        if server is not None and server.poll() is not None:
            raise RuntimeError("managed server exited; inspect server.log")
        if ready_file is not None and not ready_file.exists():
            if time.monotonic() >= end:
                raise RuntimeError("Node workers did not finish preflight; inspect server.log")
            time.sleep(0.2)
            continue
        try:
            validate(url, body, expected, method=method, headers=headers)
            return
        except (OSError, ValueError) as error:
            if time.monotonic() >= end:
                raise RuntimeError("target did not return the expected response: " + str(error)) from error
            time.sleep(0.2)


def zrk_command(args, body_path, output, duration):
    method = getattr(args, "method", "POST")
    command = [args.zrk, "-t", str(args.threads), "-c", str(args.connections),
               "-d", duration, "-m", method, "--plain",
               "--format", "json", "-o", str(output / "summary.json"),
               "--timeseries", str(output / "intervals.ndjson"),
               "--hdr", str(output / "latency.hgrm"), "--max-error-rate", "0"]
    if method not in ("GET", "HEAD"):
        command += ["-b", "@" + str(body_path)]
    command += ["--closed"] if args.closed else ["-R", args.rate]
    if args.slo_p99:
        command += ["--slo-p99", args.slo_p99]
    for key, value in getattr(args, "headers", HEADERS).items():
        command += ["-H", key + ": " + value]
    return command + [args.url or "http://127.0.0.1:3000/graphql"]


def measure(args, body_path, output, duration):
    output.mkdir()
    command = zrk_command(args, body_path, output, duration)
    print(shlex.join(command), flush=True)
    with (output / "zrk.log").open("w") as log:
        result = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT)
    if not (output / "summary.json").exists():
        raise RuntimeError("zrk produced no summary; inspect " + str(output / "zrk.log"))
    summary = json.loads((output / "summary.json").read_text())
    ok = result.returncode == 0 and summary["requests"] > 0 and summary["error_rate"] == 0
    return {"path": output.name, "command": command, "exit_code": result.returncode,
            "passed": ok}


def stop_server(server):
    if server is None or server.poll() is not None:
        return
    server.send_signal(signal.SIGINT)
    try:
        server.wait(timeout=5)
    except subprocess.TimeoutExpired:
        server.kill()
        server.wait()


def reference_info(binary):
    result = command_output([str(binary), "--benchmark-info"])
    try:
        info = json.loads(result["stdout"])
    except (ValueError, KeyError):
        info = None
    required = {"gqlift_resolvers": "async-load", "async_graphql_cache": "none",
                "async_graphql_loader": "native"}
    if result["exit_code"] or not isinstance(info, dict) or any(info.get(key) != value for key, value in required.items()):
        raise ValueError("reference binary must identify ordinary async-load resolvers; "
                         "apply ../gqlift-development-notes/bench/http/reference-async.patch in ../gqlift-reference and rebuild")
    return info


def run(args):
    if args.warmup_rounds is None:
        args.warmup_rounds = 12 if args.start_external in JIT_SERVERS else 1
    people_managed = args.start_people or args.start_async_graphql
    users_posts_async_graphql = args.start_users_posts == "async-graphql"
    users_posts_juniper = args.start_users_posts == "juniper"
    juniper_loader = args.juniper_loader or "gqlift"
    juniper_yield_count = args.juniper_yield_count if args.juniper_yield_count is not None else 10
    async_graphql_managed = args.start_async_graphql or users_posts_async_graphql
    reference_async_graphql = args.start_reference == "async-graphql"
    managed = bool(people_managed or args.start_users_posts or args.start_reference or args.start_external)
    users_posts = args.start_users_posts or args.start_reference or args.start_external
    automatic_port = managed and args.url is None
    args.url = args.url or ("http://127.0.0.1:3000/execute" if users_posts else "http://127.0.0.1:3000/graphql")
    args.workload = args.workload or ROOT / ("bench/http/workloads/users-posts-small.json" if users_posts else "bench/http/workloads/document.json")
    cache = args.async_graphql_cache or "none"
    loader = "native" if reference_async_graphql else args.async_graphql_loader or "gqlift"
    reference_delay_ms = args.reference_loader_delay_ms if args.reference_loader_delay_ms is not None else 1
    delay_us = None
    if reference_async_graphql:
        delay_us = reference_delay_ms * 1000
    elif loader == "native":
        delay_us = args.loader_delay_us if args.loader_delay_us is not None else 1000
    rows = args.people_rows or 2
    executable = "users-posts-server" if args.start_users_posts else "async-graphql-server" if args.start_async_graphql else "server"
    build = REFERENCE_BUILD if args.start_reference else BUILD
    binary = (args.reference_binary or ROOT / "target/reference-users-posts/release/gqlift-users-posts-bench") if args.start_reference else ROOT / "target/release" / executable
    if args.server_binary:
        if not managed or not args.no_build or args.start_reference:
            raise ValueError("--server-binary requires a managed non-reference server and --no-build")
        binary = args.server_binary.resolve()
    external_cache, external_command = None, None
    if args.start_external:
        external_cache, binary, external_command, build = external_config(args)
    elif args.external_cache:
        raise ValueError("--external-cache requires --start-external")
    if args.external_loader_delay_us is not None and args.start_external != "gqlgen":
        raise ValueError("--external-loader-delay-us requires --start-external gqlgen")
    external_delay_us = (args.external_loader_delay_us if args.external_loader_delay_us is not None else 1000) if args.start_external == "gqlgen" else None
    if args.hotchocolate_settle_us is not None:
        if args.start_external != "hotchocolate":
            raise ValueError("--hotchocolate-settle-us requires --start-external hotchocolate")
        if args.hotchocolate_settle_us > 10_000_000:
            raise ValueError("--hotchocolate-settle-us must be at most 10000000")
    settle_us = (args.hotchocolate_settle_us if args.hotchocolate_settle_us is not None else 250) if args.start_external == "hotchocolate" else None
    if args.reference_binary and (not args.start_reference or not args.no_build):
        raise ValueError("--reference-binary requires --start-reference and --no-build")
    url = urllib.parse.urlsplit(args.url)
    if url.scheme not in ("http", "https") or not url.hostname or url.username or url.password:
        raise ValueError("--url must be an HTTP(S) URL without credentials")
    if managed and (url.scheme != "http" or url.hostname not in ("localhost", "127.0.0.1")):
        raise ValueError("managed servers require an http://localhost or http://127.0.0.1 target")
    if args.connections < args.threads:
        raise ValueError("connections must be at least threads")
    if args.no_build and not managed:
        raise ValueError("--no-build requires a managed server")
    if args.async_graphql_cache and not async_graphql_managed:
        raise ValueError("--async-graphql-cache requires --start-async-graphql or --start-users-posts async-graphql")
    if args.juniper_loader and not users_posts_juniper:
        raise ValueError("--juniper-loader requires --start-users-posts juniper")
    if args.juniper_yield_count is not None and (not users_posts_juniper or juniper_loader != "dataloader"):
        raise ValueError("--juniper-yield-count requires --start-users-posts juniper --juniper-loader dataloader")
    if args.async_graphql_loader and not async_graphql_managed:
        raise ValueError("--async-graphql-loader requires --start-async-graphql or --start-users-posts async-graphql")
    if args.loader_delay_us is not None and (not async_graphql_managed or loader != "native"):
        raise ValueError("--loader-delay-us requires the native async-graphql loader")
    if args.reference_loader_delay_ms is not None and not reference_async_graphql:
        raise ValueError("--reference-loader-delay-ms requires --start-reference async-graphql")
    if args.people_rows is not None and (not people_managed or rows < 2):
        raise ValueError("--people-rows requires a managed server and at least 2 records")
    if args.audit_loaders and users_posts:
        raise ValueError("users/posts matches the reference's existing source counters; omit --audit-loaders")
    if args.server_cpu is not None:
        if not managed or not hasattr(os, "sched_setaffinity"):
            raise ValueError("--server-cpu requires a managed server on Linux; macOS has no equivalent strict affinity API")
        if args.server_cpu not in os.sched_getaffinity(0):
            raise ValueError("--server-cpu is outside this process's allowed CPU set")
    version = command_output([args.zrk, "--version"])
    if version["exit_code"] or version["stdout"] != "zrk 3.0.0":
        raise ValueError("expected zrk 3.0.0: " + repr(version))
    fixture = json.loads(args.workload.read_text())
    if not isinstance(fixture, dict) or not isinstance(fixture.get("request"), dict) or "expected" not in fixture:
        raise ValueError("workload must contain request and expected JSON objects")
    if (async_graphql_managed or users_posts_juniper or reference_async_graphql or args.start_external) and not fixture["request"].get("query"):
        raise ValueError("selected engine requires a workload with a query document")
    expected = fixture["expected"]
    if not isinstance(expected, dict) or expected.get("errors") or "data" not in expected:
        raise ValueError("workload must expect a successful GraphQL data response")
    body = json.dumps(fixture["request"], separators=(",", ":")).encode()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    body_path = output / "request.json"
    body_path.write_bytes(body)
    write_json(output / "workload.json", fixture)
    if args.start_external:
        target = "users-posts-" + args.start_external + "-" + external_cache
        if external_delay_us is not None:
            target += "-%dus" % external_delay_us
        if settle_us is not None:
            target += "-settle-%dus" % settle_us
    elif reference_async_graphql:
        target = "reference-async-graphql-native-%dus" % delay_us
    elif users_posts_async_graphql:
        target = "users-posts-async-graphql-" + loader
        if delay_us is not None:
            target += "-%dus" % delay_us
    elif users_posts_juniper:
        target = "users-posts-juniper-" + juniper_loader
        if juniper_loader == "dataloader":
            target += "-%dyields" % juniper_yield_count
    elif args.start_reference:
        target = "reference-async-" + args.start_reference
    elif args.start_users_posts:
        target = "current-async-" + args.start_users_posts
    elif args.start_async_graphql:
        target = "async-graphql-" + cache + "-" + loader
        if delay_us is not None:
            target += "-%dus" % delay_us
    else:
        target = "gqlift-people"
    manifest = {
        "schema_version": 1, "started_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "target": args.label or target,
        "url": args.url, "workload": args.workload.stem,
        "workload_sha256": hashlib.sha256(args.workload.read_bytes()).hexdigest(),
        "generator": {"hostname": platform.node(), "platform": platform.platform(),
                      "cpu_count": os.cpu_count(), "python": platform.python_version(),
                      "zrk": version, "zrk_command": args.zrk},
        "server_metadata": args.server_metadata,
        "external_engine": args.start_external,
        "external_document_cache": external_cache,
        "external_loader_delay_us": external_delay_us,
        "hotchocolate_batch_settle_us": settle_us,
        "juniper_loader": juniper_loader if users_posts_juniper else None,
        "juniper_dataloader_version": "0.18.0" if users_posts_juniper and juniper_loader == "dataloader" else None,
        "juniper_dataloader_yield_count": juniper_yield_count if users_posts_juniper and juniper_loader == "dataloader" else None,
        "juniper_dataloader_max_batch_size": 200 if users_posts_juniper and juniper_loader == "dataloader" else None,
        "async_graphql_document_cache": cache if async_graphql_managed or reference_async_graphql else None,
        "async_graphql_loader": loader if async_graphql_managed or reference_async_graphql else None,
        "async_graphql_loader_delay_us": delay_us,
        "resolver_integration": ("gqlift-loader" if loader == "gqlift" else "native-dataloader") if users_posts_async_graphql else ("dataloader-cached" if juniper_loader == "dataloader" else "gqlift-loader") if users_posts_juniper else "async-load" if args.start_users_posts else None,
        "people_rows": rows if people_managed else None,
        "users_posts_mode": users_posts,
        "reference_source_counters_in_timing": bool(users_posts),
        "server_threads": args.server_threads if managed else None,
        "server_cpu": args.server_cpu,
        "loader_audits": [],
        "source": {}, "build_command": build if managed else None,
        "build_performed": managed and not args.no_build,
        "rustc": command_output(["rustc", "-Vv"]) if managed and not args.start_external else None,
        "build_environment": {key: os.environ.get(key) for key in (
            "RUSTUP_TOOLCHAIN", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET",
            "CARGO_BUILD_RUSTFLAGS", "CARGO_TARGET_DIR", "CARGO_HOME")},
        "settings": {key: getattr(args, key) for key in (
            "rate", "closed", "connections", "threads", "duration", "warmup", "warmup_rounds", "repeats", "slo_p99")},
        "argv": sys.argv, "warmup_runs": [], "runs": [], "passed": False,
        "validation": "exact JSON before and after each phase; HTTP errors checked during load",
    }
    server = None
    ready_file = None
    try:
        # jj may need to snapshot the working copy; retain diagnostics if unavailable.
        source_root = REFERENCE_ROOT if args.start_reference else ROOT
        if (source_root / ".jj").exists():
            jj = ["jj", "-R", str(source_root)]
            manifest["source"] = {
                "revision": command_output(jj + ["log", "-r", "@", "--no-graph", "-T", "commit_id"]),
                "status": command_output(jj + ["status"]),
                "diff": command_output(jj + ["diff", "--git"]),
            }
        else:
            manifest["source"] = {"note": "no Jujutsu checkout; supply revision via --server-metadata"}
        if args.server_binary:
            manifest["harness_source"] = manifest["source"]
            manifest["source"] = {"note": "preserved binary; see server_metadata and server_binary_sha256"}
        if managed:
            args.url = managed_url(args.url, automatic_port)
            url = urllib.parse.urlsplit(args.url)
            manifest["url"] = args.url
            if not args.no_build:
                print("Building: " + shlex.join(build), flush=True)
                with (output / "build.log").open("w") as log:
                    subprocess.run(build, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
            if args.start_reference:
                manifest["reference_benchmark_info"] = reference_info(binary)
                manifest["resolver_integration"] = "native-dataloader" if reference_async_graphql else "async-load"
            if args.start_external:
                identity_env = ["env", "BENCH_DOCUMENT_CACHE=" + external_cache,
                                "GRAPHILE_ENV=production", "NODE_ENV=production",
                                "DOTNET_PROCESSOR_COUNT=" + str(args.server_threads),
                                "GQLIFT_SERVER_THREADS=" + str(args.server_threads)]
                if external_delay_us is not None:
                    identity_env.append("BENCH_LOADER_DELAY_US=" + str(external_delay_us))
                if settle_us is not None:
                    identity_env.append("BENCH_BATCH_SETTLE_US=" + str(settle_us))
                identity = command_output(identity_env +
                                          external_command + ["--benchmark-info"])
                if identity["exit_code"]:
                    raise ValueError("external server identity failed: " + repr(identity))
                manifest["external_benchmark_info"] = json.loads(identity["stdout"])
                if manifest["external_benchmark_info"].get("engine") != args.start_external:
                    raise ValueError("external server identity does not match the selected engine")
                if settle_us is not None and manifest["external_benchmark_info"].get("batch_settle_us") != settle_us:
                    raise ValueError("Hot Chocolate did not report the requested settling value; rebuild the server")
                manifest["resolver_integration"] = manifest["external_benchmark_info"]["loader"]
                files = [ROOT / "mise.toml", ROOT / "bench/http/servers/rust/users-posts/schema.graphql"]
                files += [path for path in (SERVERS_ROOT / family(args.start_external)).rglob("*")
                          if path.is_file() and not {"node_modules", "bin", "obj", ".scala-build", ".bsp", "__pycache__"}.intersection(path.parts)]
                manifest["harness_server_source_sha256" if args.server_binary else "server_source_sha256"] = {
                    str(path.relative_to(ROOT)): hashlib.sha256(path.read_bytes()).hexdigest() for path in sorted(files)}
            env = dict(os.environ, GQLIFT_ADDR="%s:%d" % (url.hostname, url.port or 80),
                       GQLIFT_PEOPLE_ROWS=str(rows), GQLIFT_SERVER_THREADS=str(args.server_threads))
            if async_graphql_managed:
                env["ASYNC_GRAPHQL_DOCUMENT_CACHE"] = cache
                env["ASYNC_GRAPHQL_LOADER"] = loader
                if delay_us is not None:
                    env["ASYNC_GRAPHQL_LOADER_DELAY_US"] = str(delay_us)
            if args.start_users_posts:
                env["GQLIFT_USERS_POSTS_MODE"] = args.start_users_posts
                if users_posts_async_graphql:
                    env["GQLIFT_USERS_POSTS_LOADER"] = loader
                elif users_posts_juniper:
                    env["GQLIFT_USERS_POSTS_LOADER"] = juniper_loader
                    if juniper_loader == "dataloader":
                        env["JUNIPER_DATALOADER_YIELD_COUNT"] = str(juniper_yield_count)
            server_command = [str(binary)]
            if args.start_external:
                server_command = external_command
                if args.start_external in NODE_SERVERS and args.server_threads > 1:
                    env["BENCH_PREFLIGHT_DIR"] = str(output)
                    ready_file = output / "workers.ready"
                env.update(BENCH_DOCUMENT_CACHE=external_cache, GRAPHILE_ENV="production", NODE_ENV="production",
                           DOTNET_PROCESSOR_COUNT=str(args.server_threads))
                if external_delay_us is not None:
                    env["BENCH_LOADER_DELAY_US"] = str(external_delay_us)
                if settle_us is not None:
                    env["BENCH_BATCH_SETTLE_US"] = str(settle_us)
            if args.start_reference:
                env.update(BENCH_ADDR="%s:%d" % (url.hostname, url.port or 80),
                           BENCH_RUNTIME_CPUS=str(args.server_threads), SOURCE_DELAYS="yield", BENCH_FIXTURE="fresh")
                if reference_async_graphql:
                    env["LOADER_DELAY_MS"] = str(reference_delay_ms)
                server_command.append("async-graphql" if reference_async_graphql else "gqlift-" + args.start_reference)
            manifest["server_binary_sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest() if binary.is_file() else None
            manifest["server_command"] = server_command
            with (output / "server.log").open("w") as log:
                launch_options = {}
                if args.server_cpu is not None:
                    # The runner is single-threaded. Affinity set before exec is
                    # inherited by every server thread, including timer threads.
                    launch_options["preexec_fn"] = lambda: os.sched_setaffinity(0, {args.server_cpu})
                server = subprocess.Popen(server_command,
                                          cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, **launch_options)
        wait_ready(args.url, body, expected, server, args.ready_timeout, ready_file=ready_file)
        validate(args.url, body, expected, capture_to=output / "response.json")
        if (output / "response.json").exists():
            payload = (output / "response.json").read_bytes()
            manifest["response_bytes"] = len(payload)
            manifest["response_sha256"] = hashlib.sha256(payload).hexdigest()
        print("Artifacts: " + str(output), flush=True)
        if args.audit_loaders:
            manifest["loader_audits"].extend(validate(args.url, body, expected, audit=True) for _ in range(10))
        if args.warmup != "0":
            for index in range(args.warmup_rounds):
                name = "warmup" if args.warmup_rounds == 1 else "warmup-%02d" % (index + 1)
                result = measure(args, body_path, output / name, args.warmup)
                manifest["warmup_runs"].append(result)
                if index == 0:
                    manifest["warmup_run"] = result  # Retain the original manifest field.
                write_json(output / "manifest.json", manifest)
                if not result["passed"]:
                    raise RuntimeError("warmup failed; inspect " + name + "/zrk.log and summary.json")
                validate(args.url, body, expected)
        for index in range(args.repeats):
            validate(args.url, body, expected)
            result = measure(args, body_path, output / ("run-%02d" % (index + 1)), args.duration)
            manifest["runs"].append(result)
            write_json(output / "manifest.json", manifest)
            validate(args.url, body, expected)
            if not result["passed"]:
                raise RuntimeError("measurement failed; inspect " + result["path"])
            if args.audit_loaders:
                manifest["loader_audits"].extend(validate(args.url, body, expected, audit=True) for _ in range(10))
        manifest["passed"] = True
        return 0
    except BaseException as error:
        manifest["failure"] = str(error) or type(error).__name__
        raise
    finally:
        stop_server(server)
        manifest["finished_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
        write_json(output / "manifest.json", manifest)


def report(args):
    print("target | workload | latency clock | load | runs | req/s median [min,max] | p50/p90/p99 ms (median of runs) | rate ratio | max lag ms | checks")
    for root in args.paths:
        manifests = [root / "manifest.json"] if (root / "manifest.json").exists() else sorted(root.rglob("manifest.json"))
        if not manifests:
            raise ValueError("no benchmark manifests under " + str(root))
        for path in manifests:
            manifest = json.loads(path.read_text())
            samples = [json.loads((path.parent / run["path"] / "summary.json").read_text())
                       for run in manifest["runs"]]
            if not samples:
                print(str(path.parent) + " | no completed measurements | FAILED")
                continue
            rates = [sample["achieved_rate"] for sample in samples]
            percentiles = [statistics.median(sample["latency_us"][p] for sample in samples) / 1000
                           for p in ("p50", "p90", "p99")]
            settings = manifest["settings"]
            load = "closed" if settings["closed"] else settings["rate"]
            clock = "round-trip" if settings["closed"] else "scheduled-send"
            ratio = "n/a" if settings["closed"] else "%.3f" % statistics.median(sample["rate_ratio"] for sample in samples)
            lag = max(sample["max_schedule_lag_us"] for sample in samples) / 1000
            print("%s | %s | %s | %s | %d | %.1f [%.1f,%.1f] | %.3f/%.3f/%.3f | %s | %.3f | %s" % (
                manifest["target"], manifest["workload"], clock, load, len(samples),
                statistics.median(rates), min(rates), max(rates), *percentiles,
                ratio, lag,
                "PASS" if manifest["passed"] else "FAILED"))
            print("  " + str(path.parent))
            print("  %s; connections=%s; threads=%s; duration=%s; generator=%s" % (
                manifest["url"], settings["connections"], settings["threads"], settings["duration"],
                manifest["generator"]["hostname"]))
            if manifest.get("async_graphql_document_cache") is not None:
                print("  async-graphql document cache=" + manifest["async_graphql_document_cache"] + "; validation runs per request")
                print("  loader=%s; batching delay us=%s" % (
                    manifest.get("async_graphql_loader", "gqlift"), manifest.get("async_graphql_loader_delay_us")))
            if manifest.get("server_threads") is not None:
                print("  server execution threads/processor budget=%s; CPU affinity=%s" % (
                    manifest["server_threads"], manifest.get("server_cpu")))
            if manifest.get("juniper_loader") is not None:
                print("  Juniper loader=%s; dataloader version=%s; scheduler yields=%s; maximum batch size=%s" % (
                    manifest["juniper_loader"], manifest.get("juniper_dataloader_version"),
                    manifest.get("juniper_dataloader_yield_count"), manifest.get("juniper_dataloader_max_batch_size")))
            if settings.get("warmup_rounds") is not None:
                print("  warmup=%s x %s; warmup samples excluded" % (settings["warmup_rounds"], settings["warmup"]))
            if manifest.get("external_engine"):
                info = manifest.get("external_benchmark_info", {})
                print("  engine=%s; document cache=%s; loader=%s; runtime=%s" % (
                    manifest["external_engine"], manifest["external_document_cache"],
                    info.get("loader"), info.get("runtime")))
                if "batch_settle_us" in info:
                    print("  batch settling us=%s; maximum batch wait us=%s" % (
                        info["batch_settle_us"], info.get("max_batch_wait_us")))
            if manifest.get("reference_source_counters_in_timing"):
                print("  users/posts: reference source counters included in both implementations; payload bytes=%s" % manifest.get("response_bytes"))
                print("  resolver integration=%s" % manifest.get("resolver_integration", "not recorded (historical run)"))
            audits = manifest.get("loader_audits", [])
            if audits:
                calls = [sample["calls"] for sample in audits]
                sizes = Counter(size for sample in audits for size in sample["batch_sizes"])
                print("  separate audits (%d requests): calls/request median %.1f [%d,%d]; keys/request %.1f; unique keys/request %.1f; batch size counts %s" % (
                    len(audits), statistics.median(calls), min(calls), max(calls),
                    statistics.median(sample["keys"] for sample in audits),
                    statistics.median(sample["unique_keys"] for sample in audits), dict(sorted(sizes.items()))))
    return 0


def compare(args):
    """Build once, measure matching policies, and report this comparison only."""
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    print("Comparison artifacts: " + str(output), flush=True)
    if not args.no_build:
        builds = [BUILD]
        if args.all:
            builds.append([sys.executable, str(SERVERS_ROOT / "build.py")])
        for index, command in enumerate(builds):
            print("Building: " + shlex.join(command), flush=True)
            log_path = output / ("build-%d.log" % (index + 1))
            with log_path.open("w") as log:
                try:
                    subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
                except subprocess.CalledProcessError as error:
                    raise RuntimeError("build failed; inspect " + str(log_path)) from error

    targets = [
        ("uncached-gqlift", ["--start-users-posts", "unprepared"]),
        ("uncached-async-graphql", ["--start-users-posts", "async-graphql"]),
        ("uncached-async-graphql-native-1000us", ["--start-users-posts", "async-graphql",
                                               "--async-graphql-loader", "native", "--loader-delay-us", "1000"]),
        ("uncached-juniper", ["--start-users-posts", "juniper"]),
        ("uncached-juniper-dataloader-10yields", ["--start-users-posts", "juniper", "--juniper-loader", "dataloader"]),
        ("cached-gqlift", ["--start-users-posts", "prepared"]),
        ("cached-async-graphql", ["--start-users-posts", "async-graphql", "--async-graphql-cache", "parsed"]),
        ("cached-async-graphql-native-1000us", ["--start-users-posts", "async-graphql",
                                             "--async-graphql-cache", "parsed",
                                             "--async-graphql-loader", "native", "--loader-delay-us", "1000"]),
    ]
    if args.all:
        targets += [("uncached-" + engine, ["--start-external", engine, "--external-cache", "none"])
                    for engine in EXTERNAL_SERVERS if "none" in cache_policies(engine)]
        targets += [("cached-" + engine, ["--start-external", engine, "--external-cache", "prepared"])
                    for engine in EXTERNAL_SERVERS if "prepared" in cache_policies(engine)]

    cli = parser()
    for label, options in targets:
        print("Comparing: " + label, flush=True)
        jit = options[1] in JIT_SERVERS
        case = cli.parse_args([
            "run", *options, "--no-build", "--label", label,
            "--closed", "--connections", str(args.connections), "--threads", str(args.threads),
            "--server-threads", str(args.server_threads),
            "--warmup", args.jit_warmup if jit else args.warmup,
            "--warmup-rounds", str(args.jit_warmup_rounds if jit else args.warmup_rounds),
            "--duration", "10s", "--repeats", "3",
            "--zrk", args.zrk,
            "--output", str(output / label),
        ])
        run(case)
    return report(argparse.Namespace(paths=[output]))


def remote_command(args):
    options = args.options[1:] if args.options[:1] == ["--"] else args.options
    if not Path(args.directory).is_absolute():
        raise ValueError("--directory must be an absolute path on the remote host")
    script = "cd " + shlex.quote(args.directory) + " && exec " + shlex.join(
        ["python3", "bench/http/run.py", "run", *options])
    return ["rex", "-S", args.host, "run", "-s", args.session, "--label", "HTTP load test",
            "--keep-open", "--focus=false", "--json", "--", "sh", "-c", script]


def remote(args):
    command = remote_command(args)
    if args.dry_run:
        print(shlex.join(command))
        return 0
    # A stale label must never silently launch load on this machine instead.
    local = command_output(["rex", "whoami", "--json"])
    distant = command_output(["rex", "-S", args.host, "whoami", "--json"])
    if local["exit_code"] or distant["exit_code"]:
        raise RuntimeError("cannot verify Rex hosts: " + repr([local, distant]))
    local_id = json.loads(local["stdout"])["host_id"]
    distant_id = json.loads(distant["stdout"])["host_id"]
    if not local_id or not distant_id or local_id == distant_id:
        raise ValueError("remote host resolved to this machine; refusing to launch")
    print("Launching on %s; artifacts remain in that host's checkout." % args.host, flush=True)
    return subprocess.run(command, cwd=ROOT).returncode


def positive(value):
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return number


def rate(value):
    if not re.fullmatch(r"[1-9]\d*(?::[1-9]\d*)?", value):
        raise argparse.ArgumentTypeError("expected a positive rate or START:END ramp")
    return value


def nonnegative(value):
    number = int(value)
    if number < 0:
        raise argparse.ArgumentTypeError("must be nonnegative")
    return number


def parser():
    cli = argparse.ArgumentParser(description=__doc__)
    commands = cli.add_subparsers(dest="command", required=True)
    local = commands.add_parser("run", help="run from this machine against an HTTP target")
    local.add_argument("--url", help="target URL; managed servers default to a free localhost port; existing servers default to port 3000")
    local.add_argument("--label", help="target label; defaults to the selected managed server")
    local.add_argument("--workload", type=Path, help="request/expected JSON fixture; defaults to the selected server's workload")
    local.add_argument("--output", type=Path, default=ROOT / "target/http-bench" / datetime.datetime.now().strftime("%Y%m%d-%H%M%S-%f"))
    local.add_argument("--zrk", default="zrk")
    load = local.add_mutually_exclusive_group()
    load.add_argument("--rate", type=rate, default="1000")
    load.add_argument("--closed", action="store_true")
    local.add_argument("--threads", type=positive, default=2)
    local.add_argument("--connections", type=positive, default=32)
    local.add_argument("--duration", default="30s")
    local.add_argument("--warmup", default="5s", help="duration of each warmup round, or 0 to skip")
    local.add_argument("--warmup-rounds", type=positive, help="warmup rounds; default 12 for JVM/.NET, 1 otherwise")
    local.add_argument("--repeats", type=positive, default=3)
    local.add_argument("--slo-p99")
    local.add_argument("--ready-timeout", type=positive, default=10)
    server = local.add_mutually_exclusive_group()
    server.add_argument("--start-people", action="store_true", help="manage the release Gqlift People server")
    server.add_argument("--start-async-graphql", action="store_true", help="manage the release async-graphql People server")
    server.add_argument("--start-users-posts", choices=("registered", "prepared", "unprepared", "async-graphql", "juniper"), help="current engine, async-graphql, or juniper with the reference-shaped /execute workload")
    server.add_argument("--start-reference", choices=("registered", "prepared", "unprepared", "async-graphql"), help="reference users/posts engine from ../gqlift-reference; requires the ordinary async resolver patch")
    server.add_argument("--start-external", choices=EXTERNAL_SERVERS, help="manage an external users/posts HTTP server (mise dependencies)")
    local.add_argument("--external-cache", choices=("none", "prepared"), help="document cache; defaults: none for graphql-js/Caliban/graphql-java, prepared otherwise; Caliban supports only none; Mercurius/Hot Chocolate support only prepared")
    local.add_argument("--external-loader-delay-us", type=nonnegative, help="gqlgen dataloadgen batching window; default 1000 us; zero can fragment batches")
    local.add_argument("--hotchocolate-settle-us", type=nonnegative, help="Hot Chocolate batch settling time, 0..10000000 us; default 250; 0 disables the timed quiet period")
    local.add_argument("--reference-binary", type=Path, help="with --start-reference --no-build, use this preserved executable")
    local.add_argument("--server-binary", type=Path, help="with a managed server and --no-build, use this executable, Node entry point, .NET DLL, or JVM JAR")
    local.add_argument("--reference-loader-delay-ms", type=nonnegative, help="reference users/posts async-graphql native batching window; default 1 ms")
    local.add_argument("--async-graphql-cache", choices=("none", "parsed"), help="async-graphql document cache; default none; validation always runs")
    local.add_argument("--async-graphql-loader", choices=("gqlift", "native"), help="People or users/posts async-graphql's request loader; default gqlift (shared)")
    local.add_argument("--juniper-loader", choices=("gqlift", "dataloader"), help="Juniper request loader; default gqlift; dataloader uses the cached loader from the Juniper Book")
    local.add_argument("--juniper-yield-count", type=nonnegative, help="dataloader coalescing yields; default 10 (crate default); the Juniper Book example uses 100")
    local.add_argument("--loader-delay-us", type=nonnegative, help="native loader batching delay; default 1000 us; zero changes batching")
    local.add_argument("--people-rows", type=positive, help="seed this many demo-tenant people; default 2; ID 3 stays in another tenant")
    local.add_argument("--audit-loaders", action="store_true", help="collect loader diagnostics in separate requests outside timed runs")
    local.add_argument("--server-threads", type=positive, default=1, help="executor threads or runtime processor budget; default 1; Node forks one worker process per thread")
    local.add_argument("--server-cpu", type=nonnegative, help="Linux only: restrict all server threads to this allowed logical CPU; generator is not restricted")
    local.add_argument("--no-build", action="store_true", help="reuse the selected managed server's release binary")
    local.add_argument("--server-metadata", default="", help="server revision, CPU budget, cache policy, network path, etc.")
    local.set_defaults(func=run)
    comparison = commands.add_parser("compare", help="build, compare Gqlift with async-graphql, and print a report")
    comparison.add_argument("--all", action="store_true", help="also compare Node, Go, .NET, and JVM engines with supported cache policies")
    comparison.add_argument("--warmup", default="3s", help="duration per warmup round for Rust, Node, and Go; 0 skips")
    comparison.add_argument("--warmup-rounds", type=positive, default=1)
    comparison.add_argument("--jit-warmup", default="5s", help="duration per JVM/.NET warmup round; 0 skips")
    comparison.add_argument("--jit-warmup-rounds", type=positive, default=12)
    comparison.add_argument("--server-threads", type=positive, default=1, help="executor threads or runtime processor budget for every target; default 1")
    comparison.add_argument("--threads", type=positive, default=2, help="load generator threads; default 2")
    comparison.add_argument("--connections", type=positive, default=32, help="closed-loop connections; default 32")
    comparison.add_argument("--no-build", action="store_true", help="reuse previously built Rust and external servers")
    comparison.add_argument("--zrk", default="zrk", help="load generator executable, including a patched build")
    comparison.add_argument("--output", type=Path, default=ROOT / "target/http-bench" / datetime.datetime.now().strftime("compare-%Y%m%d-%H%M%S-%f"))
    comparison.set_defaults(func=compare)
    summary = commands.add_parser("report", help="summarize saved runs without merging percentile values")
    summary.add_argument("paths", nargs="+", type=Path)
    summary.set_defaults(func=report)
    distant = commands.add_parser("remote", help="launch run on an existing Rex host/session/checkout")
    distant.add_argument("--host", required=True)
    distant.add_argument("--session", required=True)
    distant.add_argument("--directory", required=True)
    distant.add_argument("--dry-run", action="store_true")
    distant.add_argument("options", nargs=argparse.REMAINDER, help="run options after --")
    distant.set_defaults(func=remote)
    return cli


def main():
    try:
        args = parser().parse_args()
        return args.func(args)
    except KeyboardInterrupt:
        print("Interrupted; artifacts retained.", file=sys.stderr)
        return 130
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
        print("http-bench: " + str(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
