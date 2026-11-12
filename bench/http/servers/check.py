#!/usr/bin/env python3
"""Check built external adapters over HTTP, including warm-cache request isolation."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run as harness


def check(engine, cache=None, settle_us=None):
    if settle_us is not None and (engine != "hotchocolate" or settle_us > 10_000_000):
        raise ValueError("settling override requires Hot Chocolate and at most 10000000 us")
    options = ["--external-cache", cache] if cache else []
    args = harness.parser().parse_args(["run", "--start-external", engine, "--no-build", *options])
    cache, _, command, _ = harness.external_config(args)
    url = harness.managed_url("http://127.0.0.1:3000/execute", True)
    env = dict(os.environ, GQLIFT_ADDR=url.split("/")[2], GQLIFT_SERVER_THREADS="1",
               DOTNET_PROCESSOR_COUNT="1", BENCH_DOCUMENT_CACHE=cache,
               GRAPHILE_ENV="production", NODE_ENV="production")
    if engine == "hotchocolate":
        env["BENCH_BATCH_SETTLE_US"] = str(250 if settle_us is None else settle_us)
    workload = json.loads((harness.ROOT / "bench/http/workloads/users-posts-small.json").read_text())
    original = workload["request"]
    with tempfile.TemporaryFile(mode="w+") as log:
        server = subprocess.Popen(command, cwd=harness.ROOT, env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            harness.wait_ready(url, json.dumps(original).encode(), workload["expected"], server, 30)
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

            def send(payload, expected_status=200):
                request = urllib.request.Request(url, data=json.dumps(payload).encode(), headers=harness.HEADERS)
                try:
                    response = opener.open(request, timeout=10)
                except urllib.error.HTTPError as error:
                    response = error
                with response:
                    result = json.load(response)
                    assert response.status == expected_status, (engine, response.status, result)
                    return result

            for _ in range(4):
                assert send(original) == workload["expected"], engine

            def fresh(pattern):
                response = send(dict(original, pattern=pattern))
                expected_title = "00000000" + (pattern * 8)[:8]
                assert response["data"]["people"][0]["entries"][0]["title"] == expected_title, response
                # Timer-based schedulers can fragment batches under contention.
                # Keys must still be deduplicated and data must remain request-local.
                stats = dict(response["extensions"])
                assert stats.pop("loads") >= 2, response
                assert stats == {key: value for key, value in workload["expected"]["extensions"].items() if key != "loads"}, response

            with ThreadPoolExecutor(max_workers=4) as pool:
                list(pool.map(fresh, ["z", "🌍é", "x", "abc"] * 3))
            query = "query Limited($first: Int!) { users { id posts(first: $first) { id score active title } } }"
            for first in (0, 1, 2):
                response = send(dict(original, query=query, variables={"first": first}, operationName="Limited"))
                posts = response["data"]["users"][0]["posts"]
                assert len(posts) == first, response
                if first:
                    assert posts[0] == dict(id="0", score=0, active=True,
                                           title=workload["expected"]["data"]["people"][0]["entries"][0]["title"]), response
            ids = send(dict(original, query="{ users { id } }"))
            assert ids["extensions"]["loads"] == 0, ids
            for changes in ({"rows": 0}, {"unique_keys": 11}, {"query": "{ users { missing } }"},
                            {"query": query, "variables": {"first": "bad"}}, {"query": query, "variables": {}}):
                assert send(dict(original, **changes), 400).get("errors"), engine
            # Reuse a multi-operation document with different operation names and
            # variables, then verify the original fixture after rejected inputs.
            if engine == "graphql-java":
                query = "query Ids { users { id } } query Posts($first: Int!) { users { posts(first: $first) { title } } }"
                assert send(dict(original, query=query, operationName="Ids")) == ids
                for first in (1, 0, 3):
                    result = send(dict(original, query=query, operationName="Posts", variables={"first": first}))
                    assert len(result["data"]["users"][0]["posts"]) == first, result
                for changes in ({"query": "query {"}, {"variables": []}, {"operationName": 7}):
                    assert send(dict(original, **changes), 400).get("errors")
                assert send(original) == workload["expected"]
            print(engine + " (" + cache + "): PASS", flush=True)
        except BaseException:
            log.seek(0)
            print(log.read(), file=sys.stderr)
            raise
        finally:
            harness.stop_server(server)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", choices=harness.EXTERNAL_SERVERS)
    parser.add_argument("--cache", choices=("none", "prepared"), help="override the engine's default document cache policy")
    parser.add_argument("--hotchocolate-settle-us", type=harness.nonnegative, help="Hot Chocolate batch settling time in microseconds")
    args = parser.parse_args()
    for engine in [args.server] if args.server else harness.EXTERNAL_SERVERS:
        check(engine, args.cache, args.hotchocolate_settle_us)
