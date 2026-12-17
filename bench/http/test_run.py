"""Harness contracts: failure propagation, cleanup, and remote command isolation."""

import contextlib
import errno
import io
import json
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

import run as bench


class HarnessTests(unittest.TestCase):
    def test_wait_ready_requires_cluster_preflight_before_http(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(bench, "validate") as validate:
            marker = Path(temporary) / "workers.ready"
            with self.assertRaisesRegex(RuntimeError, "preflight"):
                bench.wait_ready("url", b"", {}, None, 0, ready_file=marker)
            validate.assert_not_called()
            marker.touch()
            bench.wait_ready("url", b"", {}, None, 0, ready_file=marker)
            validate.assert_called_once()

    def test_compare_all_keeps_cache_policies_separate_and_builds_before_timing(self):
        with tempfile.TemporaryDirectory() as temporary:
            args = bench.parser().parse_args(["compare", "--all", "--zrk", "/custom/zrk", "--output", temporary + "/comparison"])
            builds = []
            cases = []

            def measure(case):
                self.assertEqual(len(builds), 2)
                self.assertTrue(case.no_build)
                self.assertTrue(case.closed)
                self.assertEqual(case.zrk, "/custom/zrk")
                self.assertEqual(case.output.parent, args.output.resolve())
                cases.append(case)

            with patch.object(bench.subprocess, "run", side_effect=lambda *a, **kw: builds.append(a[0])), \
                 patch.object(bench, "run", side_effect=measure), \
                 patch.object(bench, "report", return_value=0) as report, \
                 contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(bench.compare(args), 0)
            self.assertEqual(builds[0], bench.BUILD)
            self.assertEqual(len(cases), 21)
            self.assertEqual({case.label for case in cases if case.start_external == "graphql-java"},
                             {"uncached-graphql-java", "cached-graphql-java"})
            self.assertEqual(len({case.output for case in cases}), len(cases))
            for case in cases:
                if case.start_external:
                    self.assertEqual(case.external_cache, "none" if case.label.startswith("uncached-") else "prepared")
                    if case.start_external == "mercurius-jit":
                        self.assertEqual(case.external_cache, "prepared")
            report.assert_called_once()
            self.assertEqual(report.call_args.args[0].paths, [args.output.resolve()])

    def test_compare_jit_warmup_defaults_and_overrides(self):
        for options, ordinary, jit in (([], ("3s", 1), ("5s", 12)),
                                      (["--warmup", "2s", "--warmup-rounds", "2",
                                        "--jit-warmup", "10s", "--jit-warmup-rounds", "20"], ("2s", 2), ("10s", 20))):
            with self.subTest(options=options), tempfile.TemporaryDirectory() as temporary:
                args = bench.parser().parse_args(["compare", "--all", "--no-build", "--output", temporary + "/result", *options])
                with patch.object(bench, "run", return_value=0) as run, patch.object(bench, "report", return_value=0), contextlib.redirect_stdout(io.StringIO()):
                    bench.compare(args)
                for call in run.call_args_list:
                    case = call.args[0]
                    self.assertEqual((case.warmup, case.warmup_rounds), jit if case.start_external in bench.JIT_SERVERS else ordinary)

    def test_compare_applies_load_settings_to_every_target(self):
        for options, expected in (([], (1, 2, 32)),
                                  (["--server-threads", "2", "--threads", "4", "--connections", "64"], (2, 4, 64))):
            with self.subTest(options=options), tempfile.TemporaryDirectory() as temporary:
                args = bench.parser().parse_args(["compare", "--all", "--no-build", "--output", temporary + "/result", *options])
                with patch.object(bench, "run", return_value=0) as run, patch.object(bench, "report", return_value=0), contextlib.redirect_stdout(io.StringIO()):
                    bench.compare(args)
                self.assertEqual(len(run.call_args_list), 21)
                for call in run.call_args_list:
                    case = call.args[0]
                    self.assertEqual((case.server_threads, case.threads, case.connections), expected)

    def test_compare_build_failure_prevents_measurements(self):
        with tempfile.TemporaryDirectory() as temporary:
            args = bench.parser().parse_args(["compare", "--output", temporary + "/comparison"])
            with patch.object(bench.subprocess, "run", side_effect=subprocess.CalledProcessError(1, bench.BUILD)), \
                 patch.object(bench, "run") as measure, contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaisesRegex(RuntimeError, "build failed; inspect"):
                    bench.compare(args)
            measure.assert_not_called()

    def test_compare_no_build_includes_shared_and_delayed_native_loaders(self):
        with tempfile.TemporaryDirectory() as temporary:
            args = bench.parser().parse_args(["compare", "--no-build", "--output", temporary + "/comparison"])
            with patch.object(bench.subprocess, "run") as build, \
                 patch.object(bench, "run", return_value=0) as measure, \
                 patch.object(bench, "report", return_value=0), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(bench.compare(args), 0)
            build.assert_not_called()
            self.assertEqual([call.args[0].start_users_posts for call in measure.call_args_list],
                             ["unprepared", "async-graphql", "async-graphql", "juniper", "juniper", "prepared", "async-graphql", "async-graphql"])
            self.assertEqual([call.args[0].async_graphql_cache for call in measure.call_args_list],
                             [None, None, None, None, None, None, "parsed", "parsed"])
            native = [call.args[0] for call in measure.call_args_list if call.args[0].async_graphql_loader == "native"]
            self.assertEqual({case.label for case in native},
                             {"uncached-async-graphql-native-1000us", "cached-async-graphql-native-1000us"})
            self.assertTrue(all(case.loader_delay_us == 1000 for case in native))
            dataloader = [call.args[0] for call in measure.call_args_list if call.args[0].juniper_loader == "dataloader"]
            self.assertEqual([case.label for case in dataloader], ["uncached-juniper-dataloader-10yields"])

    def test_preserved_binary_launches_without_building_and_records_its_hash(self):
        for options in (("--start-users-posts", "registered"),
                        ("--start-external", "gqlgen"),
                        ("--start-external", "grafast"),
                        ("--start-external", "graphql-java")):
            with self.subTest(options=options), tempfile.TemporaryDirectory() as temporary:
                binary = Path(temporary) / "preserved-server"
                binary.write_bytes(b"preserved executable")
                args = self.arguments(Path(temporary) / "result", *options,
                                      "--no-build", "--server-binary", str(binary))
                server = Mock()
                server.poll.return_value = None
                def command_output(command):
                    if command[-1] == "--benchmark-info":
                        return {"exit_code": 0, "stdout": json.dumps({"engine": options[1], "loader": "test-loader"})}
                    return {"exit_code": 0, "stdout": "zrk 3.0.0"}
                with patch.object(bench, "command_output", side_effect=command_output), \
                     patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), \
                     patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                     patch.object(bench.subprocess, "run") as build, \
                     patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                    with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                        bench.run(args)
                build.assert_not_called()
                self.assertIn(binary.resolve(), [Path(part).resolve() for part in launch.call_args.args[0]])
                manifest = json.loads((args.output / "manifest.json").read_text())
                self.assertEqual(manifest["server_binary_sha256"],
                                 bench.hashlib.sha256(binary.read_bytes()).hexdigest())
                self.assertFalse(manifest["build_performed"])
                self.assertIn("preserved binary", manifest["source"]["note"])
                server.send_signal.assert_called_once()

    def test_preserved_binary_requires_no_build_and_a_managed_target(self):
        for options in ((), ("--no-build",), ("--start-users-posts", "registered"),
                        ("--start-reference", "registered", "--no-build")):
            with self.subTest(options=options):
                args = self.arguments(Path("unused"), *options, "--server-binary", "/old/server")
                with patch.object(bench.subprocess, "run") as command:
                    with self.assertRaisesRegex(ValueError, "--server-binary requires"):
                        bench.run(args)
                command.assert_not_called()

    def test_managed_url_selects_an_os_assigned_port_and_preserves_endpoint(self):
        for automatic, port in ((True, 3000), (False, 0)):
            with self.subTest(automatic=automatic), patch.object(bench.socket, "socket") as factory:
                probe = factory.return_value.__enter__.return_value
                probe.getsockname.return_value = ("127.0.0.1", 49123)
                selected = bench.managed_url("http://127.0.0.1:%d/execute?test=1" % port, automatic)
                probe.bind.assert_called_once_with(("127.0.0.1", 0))
                self.assertEqual(selected, "http://127.0.0.1:49123/execute?test=1")

    def test_managed_url_keeps_explicit_ports_and_explains_conflicts(self):
        url = "http://127.0.0.1:4000/graphql"
        with patch.object(bench.socket, "socket") as factory:
            probe = factory.return_value.__enter__.return_value
            self.assertEqual(bench.managed_url(url, False), url)
            probe.bind.assert_called_once_with(("127.0.0.1", 4000))
            probe.bind.side_effect = OSError(errno.EADDRINUSE, "Address already in use")
            with self.assertRaisesRegex(ValueError, "127.0.0.1:4000 is already in use; omit --url"):
                bench.managed_url(url, False)

    def reference_command_output(self, command):
        info = {"gqlift_resolvers": "async-load", "async_graphql_cache": "none",
                "async_graphql_loader": "native"}
        return {"exit_code": 0, "stdout": json.dumps(info) if command[-1] == "--benchmark-info" else "zrk 3.0.0"}

    def arguments(self, output, *options):
        return bench.parser().parse_args([
            "run", "--output", str(output), "--warmup", "1s", "--repeats", "2", *options])

    def test_warmup_is_separate_and_all_measurements_validate(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "result"
            args = self.arguments(output)

            def measure(args, body_path, destination, duration):
                self.assertEqual(json.loads(body_path.read_text())["operationName"], "People")
                destination.mkdir()
                return {"path": destination.name, "passed": True, "exit_code": 0}

            with patch.object(bench, "command_output", return_value={"exit_code": 0, "stdout": "zrk 3.0.0"}), \
                 patch.object(bench, "wait_ready"), patch.object(bench, "validate") as validate, \
                 patch.object(bench, "measure", side_effect=measure), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(bench.run(args), 0)
            manifest = json.loads((output / "manifest.json").read_text())
            self.assertTrue(manifest["passed"])
            self.assertEqual(manifest["warmup_run"]["path"], "warmup")
            self.assertEqual([item["path"] for item in manifest["runs"]], ["run-01", "run-02"])
            self.assertEqual(validate.call_count, 6)

    def test_multiple_warmups_are_retained_and_failure_prevents_measurement(self):
        for fail_round in (None, 2):
            with self.subTest(fail_round=fail_round), tempfile.TemporaryDirectory() as temporary:
                output = Path(temporary) / "result"
                args = self.arguments(output, "--warmup-rounds", "3")
                calls = []

                def measure(args, body, destination, duration):
                    calls.append(destination.name)
                    return {"path": destination.name, "passed": len(calls) != fail_round, "exit_code": 0}

                with patch.object(bench, "command_output", return_value={"exit_code": 0, "stdout": "zrk 3.0.0"}), \
                     patch.object(bench, "wait_ready"), patch.object(bench, "validate"), \
                     patch.object(bench, "measure", side_effect=measure), contextlib.redirect_stdout(io.StringIO()):
                    if fail_round:
                        with self.assertRaisesRegex(RuntimeError, "warmup failed"):
                            bench.run(args)
                    else:
                        self.assertEqual(bench.run(args), 0)
                manifest = json.loads((output / "manifest.json").read_text())
                self.assertEqual([item["path"] for item in manifest["warmup_runs"]],
                                 ["warmup-%02d" % i for i in range(1, (fail_round or 3) + 1)])
                self.assertEqual(len(manifest["runs"]), 0 if fail_round else 2)
                self.assertEqual(manifest["passed"], fail_round is None)

    def test_users_posts_targets_select_reference_workload_and_runtime(self):
        targets = [("--start-users-posts", "prepared", "users-posts-server"),
                   ("--start-reference", "registered", "gqlift-users-posts-bench")]
        for flag, mode, executable in targets:
            with self.subTest(target=flag), tempfile.TemporaryDirectory() as temporary:
                output = Path(temporary) / "result"
                args = self.arguments(output, flag, mode, "--no-build")
                server = Mock()
                server.poll.return_value = None
                with patch.object(bench, "command_output", side_effect=self.reference_command_output), \
                     patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                     patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                    with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                        bench.run(args)
                command = launch.call_args.args[0]
                self.assertEqual(Path(command[0]).name, executable)
                self.assertTrue(args.url.endswith("/execute"))
                request = json.loads((output / "request.json").read_text())
                self.assertEqual(request["rows"], 10)
                self.assertEqual(request["operation"], "nested")
                env = launch.call_args.kwargs["env"]
                if flag == "--start-reference":
                    self.assertEqual(command[1], "gqlift-registered")
                    self.assertEqual(env["BENCH_RUNTIME_CPUS"], "1")
                    self.assertEqual(env["SOURCE_DELAYS"], "yield")
                    self.assertEqual(env["BENCH_FIXTURE"], "fresh")
                else:
                    self.assertEqual(env["GQLIFT_USERS_POSTS_MODE"], "prepared")
                manifest = json.loads((output / "manifest.json").read_text())
                self.assertTrue(manifest["reference_source_counters_in_timing"])
                self.assertEqual(manifest["resolver_integration"], "async-load")

    def test_reference_async_graphql_uses_shared_fixture_and_explicit_native_policy(self):
        for delay in (None, 0):
            with self.subTest(delay=delay), tempfile.TemporaryDirectory() as temporary:
                options = ["--start-reference", "async-graphql", "--no-build"]
                if delay is not None:
                    options += ["--reference-loader-delay-ms", str(delay)]
                args = self.arguments(Path(temporary) / "result", *options)
                server = Mock()
                server.poll.return_value = None
                with patch.object(bench, "command_output", side_effect=self.reference_command_output), \
                     patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                     patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                    with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                        bench.run(args)
                self.assertEqual(launch.call_args.args[0][-1], "async-graphql")
                env = launch.call_args.kwargs["env"]
                self.assertEqual(env["LOADER_DELAY_MS"], str(1 if delay is None else delay))
                self.assertEqual(env["SOURCE_DELAYS"], "yield")
                self.assertEqual(env["BENCH_FIXTURE"], "fresh")
                manifest = json.loads((args.output / "manifest.json").read_text())
                self.assertEqual(manifest["async_graphql_document_cache"], "none")
                self.assertEqual(manifest["async_graphql_loader"], "native")
                self.assertEqual(manifest["async_graphql_loader_delay_us"], 1000 if delay is None else 0)
                self.assertEqual(manifest["resolver_integration"], "native-dataloader")

    def test_reference_rejects_stale_or_prepared_resolver_binary_before_launch(self):
        for identity in ({"exit_code": 1, "stdout": ""},
                         {"exit_code": 0, "stdout": '{"gqlift_resolvers":"prepared"}'}):
            with self.subTest(identity=identity), tempfile.TemporaryDirectory() as temporary:
                args = self.arguments(Path(temporary) / "result", "--start-reference", "registered", "--no-build")
                def command_output(command):
                    return identity if command[-1] == "--benchmark-info" else self.reference_command_output(command)
                with patch.object(bench, "command_output", side_effect=command_output), \
                     patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench.subprocess, "Popen") as launch:
                    with self.assertRaisesRegex(ValueError, "ordinary async-load"):
                        bench.run(args)
                launch.assert_not_called()

    def test_users_posts_async_graphql_selects_each_loader_on_the_same_server(self):
        for loader, cache, delay in (("gqlift", "none", None), ("native", "none", None),
                                     ("native", "none", 1000), ("native", "parsed", 1000)):
            with self.subTest(loader=loader, cache=cache, delay=delay), tempfile.TemporaryDirectory() as temporary:
                args = self.arguments(Path(temporary) / "result", "--start-users-posts", "async-graphql",
                                      "--async-graphql-loader", loader, "--async-graphql-cache", cache,
                                      "--no-build", *(["--loader-delay-us", str(delay)] if delay is not None else []))
                server = Mock()
                server.poll.return_value = None
                with patch.object(bench, "command_output", side_effect=self.reference_command_output), \
                     patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                     patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                    with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                        bench.run(args)
                self.assertEqual(Path(launch.call_args.args[0][0]).name, "users-posts-server")
                env = launch.call_args.kwargs["env"]
                self.assertEqual(env["GQLIFT_USERS_POSTS_MODE"], "async-graphql")
                self.assertEqual(env["GQLIFT_USERS_POSTS_LOADER"], loader)
                self.assertEqual(env["ASYNC_GRAPHQL_DOCUMENT_CACHE"], cache)
                if loader == "native":
                    self.assertEqual(env["ASYNC_GRAPHQL_LOADER_DELAY_US"], "1000")
                manifest = json.loads((args.output / "manifest.json").read_text())
                self.assertEqual(manifest["async_graphql_document_cache"], cache)
                self.assertEqual(manifest["async_graphql_loader"], loader)
                self.assertEqual(manifest["async_graphql_loader_delay_us"], 1000 if loader == "native" else None)

    def test_juniper_loader_selection_records_policy_and_reaches_the_server(self):
        for loader, count in ((None, None), ("gqlift", None), ("dataloader", None), ("dataloader", 100)):
            with self.subTest(loader=loader, count=count), tempfile.TemporaryDirectory() as temporary:
                options = ["--juniper-loader", loader] if loader else []
                if count is not None:
                    options += ["--juniper-yield-count", str(count)]
                args = self.arguments(Path(temporary) / "result", "--start-users-posts", "juniper", "--no-build", *options)
                server = Mock()
                server.poll.return_value = None
                with patch.object(bench, "command_output", side_effect=self.reference_command_output), \
                     patch.object(bench, "managed_url", return_value="http://127.0.0.1:49123/execute"), \
                     patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                     patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                    with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                        bench.run(args)
                selected = loader or "gqlift"
                self.assertEqual(launch.call_args.kwargs["env"]["GQLIFT_USERS_POSTS_LOADER"], selected)
                manifest = json.loads((args.output / "manifest.json").read_text())
                self.assertEqual(manifest["juniper_loader"], selected)
                self.assertEqual(manifest["juniper_dataloader_yield_count"], (10 if count is None else count) if loader == "dataloader" else None)
                if loader == "dataloader":
                    self.assertEqual(launch.call_args.kwargs["env"]["JUNIPER_DATALOADER_YIELD_COUNT"], str(10 if count is None else count))
                self.assertEqual(manifest["juniper_dataloader_version"], "0.18.0" if loader == "dataloader" else None)
                self.assertEqual(manifest["juniper_dataloader_max_batch_size"], 200 if loader == "dataloader" else None)
                self.assertEqual(manifest["resolver_integration"], "dataloader-cached" if loader == "dataloader" else "gqlift-loader")
                server.send_signal.assert_called_once()

    def test_failure_retains_manifest_and_stops_owned_server(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "failed"
            args = self.arguments(output, "--start-people", "--no-build")
            server = Mock()
            server.poll.return_value = None
            with patch.object(bench, "command_output", return_value={"exit_code": 0, "stdout": "zrk 3.0.0"}), \
                 patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), patch.object(bench.subprocess, "Popen", return_value=server), \
                 patch.object(bench.platform, "platform", return_value="test-platform"), \
                 patch.object(bench, "wait_ready"), patch.object(bench, "validate"), \
                 patch.object(bench, "measure", side_effect=RuntimeError("load failed")), \
                 contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaisesRegex(RuntimeError, "load failed"):
                    bench.run(args)
            server.send_signal.assert_called_once()
            self.assertFalse(json.loads((output / "manifest.json").read_text())["passed"])
            self.assertEqual(json.loads((output / "manifest.json").read_text())["failure"], "load failed")

    def test_external_servers_use_http_fixture_and_record_identity(self):
        for engine in bench.EXTERNAL_SERVERS:
            with self.subTest(engine=engine), tempfile.TemporaryDirectory() as temporary:
                args = self.arguments(Path(temporary) / "result", "--start-external", engine, "--no-build")
                server = Mock()
                server.poll.return_value = None
                def command_output(command):
                    if command[-1] == "--benchmark-info":
                        info = {"engine": engine, "loader": "test-loader"}
                        if engine == "hotchocolate":
                            info["batch_settle_us"] = 250
                        return {"exit_code": 0, "stdout": json.dumps(info)}
                    return {"exit_code": 0, "stdout": "zrk 3.0.0"}
                with patch.object(bench, "command_output", side_effect=command_output), \
                     patch.object(bench, "managed_url", return_value="http://127.0.0.1:49123/execute") as select_url, \
                     patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                     patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                    with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                        bench.run(args)
                select_url.assert_called_once_with("http://127.0.0.1:3000/execute", True)
                self.assertEqual(args.url, "http://127.0.0.1:49123/execute")
                self.assertEqual(json.loads((args.output / "request.json").read_text())["rows"], 10)
                manifest = json.loads((args.output / "manifest.json").read_text())
                self.assertEqual(manifest["url"], args.url)
                self.assertEqual(launch.call_args.kwargs["env"]["GQLIFT_ADDR"], "127.0.0.1:49123")
                self.assertEqual(args.warmup_rounds, 12 if engine in bench.JIT_SERVERS else 1)
                self.assertEqual(launch.call_args.kwargs["env"]["DOTNET_PROCESSOR_COUNT"], "1")
                if engine in bench.JVM_SERVERS:
                    self.assertIn("-XX:ActiveProcessorCount=1", launch.call_args.args[0])
                self.assertEqual(manifest["external_engine"], engine)
                self.assertEqual(manifest["external_document_cache"], bench.default_cache(engine))
                self.assertEqual(manifest["external_benchmark_info"]["loader"], "test-loader")
                self.assertIn("build.py", " ".join(manifest["build_command"]))
                self.assertIsNone(manifest["rustc"])
                self.assertEqual(launch.call_args.kwargs["env"]["NODE_ENV"], "production")
                server.send_signal.assert_called_once()

    def test_hotchocolate_settling_is_forwarded_and_stale_binaries_are_rejected(self):
        for requested, reported in ((None, 250), (0, 0), (250, 250), (0, 250), (0, None)):
            with self.subTest(requested=requested, reported=reported), tempfile.TemporaryDirectory() as temporary:
                options = ["--hotchocolate-settle-us", str(requested)] if requested is not None else []
                args = self.arguments(Path(temporary) / "result", "--start-external", "hotchocolate", "--no-build", *options)
                expected = 250 if requested is None else requested
                server = Mock()
                server.poll.return_value = None

                def command_output(command):
                    if command[-1] == "--benchmark-info":
                        self.assertIn("BENCH_BATCH_SETTLE_US=" + str(expected), command)
                        return {"exit_code": 0, "stdout": json.dumps({"engine": "hotchocolate", "loader": "GreenDonut",
                                                                     "batch_settle_us": reported})}
                    return {"exit_code": 0, "stdout": "zrk 3.0.0"}

                with patch.object(bench, "command_output", side_effect=command_output), \
                     patch.object(bench, "managed_url", return_value="http://127.0.0.1:49123/execute"), \
                     patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                     patch.object(bench.platform, "platform", return_value="test-platform"), \
                     patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                    if reported == expected:
                        with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                            bench.run(args)
                        self.assertEqual(launch.call_args.kwargs["env"]["BENCH_BATCH_SETTLE_US"], str(expected))
                        server.send_signal.assert_called_once()
                    else:
                        with self.assertRaisesRegex(ValueError, "rebuild the server"):
                            bench.run(args)
                        launch.assert_not_called()
                manifest = json.loads((args.output / "manifest.json").read_text())
                self.assertEqual(manifest["hotchocolate_batch_settle_us"], expected)
                self.assertTrue(manifest["target"].endswith("settle-%dus" % expected))

    def test_external_servers_reject_incompatible_options_before_building(self):
        for options, message in [
            (["--start-external", "mercurius-jit", "--external-cache", "none"], "retain compiled"),
            (["--start-external", "hotchocolate", "--external-cache", "none"], "requires --external-cache prepared"),
            (["--start-external", "caliban", "--external-cache", "prepared"], "requires --external-cache none"),
            (["--external-cache", "prepared"], "requires --start-external"),
            (["--juniper-loader", "dataloader"], "requires --start-users-posts juniper"),
            (["--start-users-posts", "juniper", "--juniper-yield-count", "100"], "requires --start-users-posts juniper --juniper-loader dataloader"),
            (["--start-users-posts", "async-graphql", "--juniper-loader", "dataloader"], "requires --start-users-posts juniper"),
            (["--hotchocolate-settle-us", "0"], "requires --start-external hotchocolate"),
            (["--start-external", "grafast", "--hotchocolate-settle-us", "0"], "requires --start-external hotchocolate"),
            (["--start-external", "hotchocolate", "--hotchocolate-settle-us", "10000001"], "at most 10000000"),
        ]:
            with self.subTest(options=options), tempfile.TemporaryDirectory() as temporary:
                args = self.arguments(Path(temporary) / "result", *options)
                with patch.object(bench.subprocess, "run") as command:
                    with self.assertRaisesRegex(ValueError, message):
                        bench.run(args)
                command.assert_not_called()

    def test_response_errors_and_wrong_data_are_rejected(self):
        for actual in ({"data": None, "errors": [{"message": "failed"}]}, {"data": {"people": []}}):
            response = io.BytesIO(json.dumps(actual).encode())
            response.status = 200
            opener = Mock()
            opener.open.return_value = response
            with patch.object(bench.urllib.request, "build_opener", return_value=opener):
                with self.assertRaisesRegex(ValueError, "expected JSON"):
                    bench.validate("http://example/graphql", b"{}", {"data": {"people": [1]}})

    def test_http_and_socket_failures_fail_even_if_tool_exits_zero(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "run-01"
            args = self.arguments(Path(temporary) / "batch")

            def failed_load(command, **kwargs):
                destination = Path(command[command.index("-o") + 1])
                bench.write_json(destination, {"requests": 10, "error_rate": 0.1})
                return subprocess.CompletedProcess(command, 0)

            with patch.object(bench.subprocess, "run", side_effect=failed_load), contextlib.redirect_stdout(io.StringIO()):
                result = bench.measure(args, Path("request.json"), output, "1s")
            self.assertFalse(result["passed"])

    def test_remote_launch_quotes_arguments_and_uses_explicit_session(self):
        args = bench.parser().parse_args([
            "remote", "--host", "loadbox", "--session", "session:example",
            "--directory", "/srv/benchmark checkout", "--", "--label", "value; $(touch bad)",
            "--url", "http://server.tailnet:3000/graphql"])
        command = bench.remote_command(args)
        self.assertEqual(command[:6], ["rex", "-S", "loadbox", "run", "-s", "session:example"])
        remote_script = command[-1]
        self.assertTrue(remote_script.startswith("cd '/srv/benchmark checkout' && exec "))
        remote_argv = shlex.split(remote_script.split(" && exec ", 1)[1])
        self.assertEqual(remote_argv[4], "value; $(touch bad)")

    def test_remote_fallback_to_local_is_rejected(self):
        args = bench.parser().parse_args([
            "remote", "--host", "missing", "--session", "session:example", "--directory", "/srv/gqlift"])
        identity = {"exit_code": 0, "stdout": '{"host_id": "same-host"}'}
        with patch.object(bench, "command_output", return_value=identity), patch.object(bench.subprocess, "run") as launch:
            with self.assertRaisesRegex(ValueError, "this machine"):
                bench.remote(args)
            launch.assert_not_called()

    def test_report_keeps_batches_and_distributions_separate(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            (output / "run-01").mkdir()
            bench.write_json(output / "manifest.json", {
                "target": "other", "workload": "dynamic", "passed": True,
                "url": "http://example/graphql", "generator": {"hostname": "loadbox"},
                "runs": [{"path": "run-01"}], "settings": {
                    "closed": False, "rate": "1000", "connections": 32, "threads": 2, "duration": "30s"}})
            bench.write_json(output / "run-01/summary.json", {
                "achieved_rate": 999, "rate_ratio": 0.999, "max_schedule_lag_us": 12,
                "latency_us": {"p50": 100, "p90": 200, "p99": 300}})
            stream = io.StringIO()
            with contextlib.redirect_stdout(stream):
                bench.report(bench.parser().parse_args(["report", str(output)]))
            self.assertIn("other | dynamic | scheduled-send | 1000 | 1 | 999.0", stream.getvalue())
            self.assertIn("0.100/0.200/0.300 | 0.999 | 0.012 | PASS", stream.getvalue())

    def test_async_graphql_managed_target_selects_binary_and_cache_policy(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "async-graphql"
            args = self.arguments(output, "--start-async-graphql", "--async-graphql-cache", "parsed", "--no-build")
            server = Mock()
            server.poll.return_value = None
            with patch.object(bench, "command_output", return_value={"exit_code": 0, "stdout": "zrk 3.0.0"}), \
                 patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                 patch.object(bench.platform, "platform", return_value="test-platform"), \
                 patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                    bench.run(args)
            self.assertEqual(Path(launch.call_args.args[0][0]).name, "async-graphql-server")
            self.assertEqual(launch.call_args.kwargs["env"]["ASYNC_GRAPHQL_DOCUMENT_CACHE"], "parsed")
            self.assertEqual(launch.call_args.kwargs["env"]["GQLIFT_SERVER_THREADS"], "1")
            manifest = json.loads((output / "manifest.json").read_text())
            self.assertEqual(manifest["target"], "async-graphql-parsed-gqlift")
            self.assertEqual(manifest["async_graphql_document_cache"], "parsed")
            self.assertFalse(manifest["build_performed"])
            self.assertEqual(manifest["server_threads"], 1)

    def test_native_loader_delay_and_dataset_are_passed_to_owned_server(self):
        with tempfile.TemporaryDirectory() as temporary:
            args = self.arguments(Path(temporary) / "native", "--start-async-graphql", "--no-build",
                                  "--async-graphql-loader", "native", "--loader-delay-us", "0", "--people-rows", "64")
            server = Mock()
            server.poll.return_value = None
            with patch.object(bench, "command_output", return_value={"exit_code": 0, "stdout": "zrk 3.0.0"}), \
                 patch.object(bench, "managed_url", side_effect=lambda url, automatic: url), patch.object(bench.subprocess, "Popen", return_value=server) as launch, \
                 patch.object(bench.platform, "platform", return_value="test-platform"), \
                 patch.object(bench, "wait_ready", side_effect=RuntimeError("stop after launch")):
                with self.assertRaisesRegex(RuntimeError, "stop after launch"):
                    bench.run(args)
            env = launch.call_args.kwargs["env"]
            self.assertEqual(env["ASYNC_GRAPHQL_LOADER"], "native")
            self.assertEqual(env["ASYNC_GRAPHQL_LOADER_DELAY_US"], "0")
            self.assertEqual(env["GQLIFT_PEOPLE_ROWS"], "64")

    def test_audit_extension_is_checked_separately_from_expected_data(self):
        stats = {"calls": 2, "keys": 4, "unique_keys": 2, "batch_sizes": [2, 2]}
        response = io.BytesIO(json.dumps({"data": {"people": []}, "extensions": {"benchmarkLoader": stats}}).encode())
        response.status = 200
        opener = Mock()
        opener.open.return_value = response
        with patch.object(bench.urllib.request, "build_opener", return_value=opener):
            self.assertEqual(bench.validate("http://example/graphql", b"{}", {"data": {"people": []}}, audit=True), stats)
        request = opener.open.call_args.args[0]
        self.assertEqual(request.get_header("X-benchmark-loader-stats"), "1")

    def test_timed_requests_do_not_enable_loader_diagnostics(self):
        args = self.arguments(Path("output"), "--audit-loaders")
        command = bench.zrk_command(args, Path("body.json"), Path("run-01"), "1s")
        self.assertNotIn("X-Benchmark-Loader-Stats", " ".join(command))

    def test_async_graphql_refuses_named_only_workload(self):
        with tempfile.TemporaryDirectory() as temporary:
            args = self.arguments(Path(temporary) / "invalid", "--start-async-graphql", "--workload",
                                  str(bench.ROOT / "bench/http/workloads/registered.json"))
            with patch.object(bench, "command_output", return_value={"exit_code": 0, "stdout": "zrk 3.0.0"}):
                with self.assertRaisesRegex(ValueError, "query document"):
                    bench.run(args)


if __name__ == "__main__":
    unittest.main()
