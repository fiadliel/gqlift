"""Check result validity, failure retention, and process handling without Cargo."""

import contextlib
import copy
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import incremental
import run as runner
import support
from support import Run, invoke, lock_experiment, measurements, summarize, verify_output


def case(suite):
    row = {"size": 1, "sample": 0,
           "base": {"exit_code": 0, "build_script_ran": True},
           "generation": {"seconds": 0.1, "bytes": 100},
           "check": {"seconds": 0.2, "exit_code": 0},
           "compile": {"seconds": 0.3, "exit_code": 0},
           "execute": {"verified": True}}
    row.update({"engine": "registered"} if suite == "comparison" else {"axis": "types", "operations": 1})
    for stage in ("noop", "resolver", "schema", "operation"):
        row[stage] = {"seconds": 0.4, "exit_code": 0}
        if suite == "comparison":
            row[stage]["execute"] = {"verified": True}
        else:
            row[stage + "_execute"] = {"verified": True}
    return row


class ResultTests(unittest.TestCase):
    def test_suites_share_names_and_units(self):
        metrics = []
        for suite in ("scaling", "comparison"):
            observations = list(measurements({"cases": [case(suite)]}, suite))
            self.assertTrue(all(sample["status"] == "passed" for sample in observations))
            metrics.append({(sample["name"], sample["unit"]) for sample in observations})
        self.assertEqual(metrics[0], metrics[1])
        self.assertIn(("fresh_check", "s"), metrics[0])
        self.assertIn(("generated_source_size", "bytes"), metrics[0])

    def test_bad_samples_never_enter_statistics(self):
        valid = case("comparison")
        for failure in ("timeout", "contamination", "wrong_response"):
            with self.subTest(failure=failure):
                invalid = copy.deepcopy(valid)
                invalid["sample"] = 1
                if failure == "timeout":
                    invalid["schema"].update(exit_code=None, timeout=True)
                elif failure == "contamination":
                    invalid["schema"]["contaminated"] = True
                else:
                    invalid["schema"]["execute"]["verified"] = False
                observations = list(measurements({"cases": [valid, invalid]}, "comparison"))
                metric = next(item for item in summarize(observations, 2) if item["name"] == "schema_edit")
                self.assertEqual(metric["samples"], [0.4])
                self.assertEqual(metric["failed_samples"], 1)

    def test_unverified_baseline_invalidates_all_timings(self):
        row = case("scaling")
        row["execute"]["verified"] = False
        observations = list(measurements({"cases": [row]}, "scaling"))
        self.assertTrue(all(sample["status"] == "failed" for sample in observations))

    def test_stale_generation_is_not_a_new_sample(self):
        row = case("comparison")
        row["base"]["build_script_ran"] = False
        observations = list(measurements({"cases": [row]}, "comparison"))
        generation = next(sample for sample in observations if sample["name"] == "generation")
        self.assertEqual(generation["status"], "failed")
        self.assertNotIn("value", generation)

    def test_skipped_stage_is_distinct_from_failure(self):
        row = case("scaling")
        row["schema"] = {"skipped": "above limit"}
        observations = list(measurements({"cases": [row]}, "scaling"))
        metric = next(item for item in summarize(observations, 1) if item["name"] == "schema_edit")
        self.assertEqual(metric["samples"], [])
        self.assertEqual(metric["failed_samples"], 0)
        self.assertEqual(metric["skipped_samples"], 1)

    def test_failure_retains_partial_results_and_report_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            manifest = {"source": directory, "samples": 1, "cases": []}
            with self.assertRaisesRegex(RuntimeError, "interrupted"):
                with Run(output, manifest, "scaling"):
                    raise RuntimeError("interrupted")
            saved = json.loads((output / "metrics.json").read_text())
            self.assertEqual(saved["status"], "failed")
            self.assertEqual(saved["failure"], "interrupted")
            self.assertTrue((output / "manifest.json").exists())
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(runner.report([output]), 1)

    def test_missing_samples_and_failed_restore_fail_the_run(self):
        for failure in ("missing_sample", "restore"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as directory:
                row = case("comparison")
                manifest = {"source": directory, "samples": 2 if failure == "missing_sample" else 1,
                            "cases": [row]}
                if failure == "restore":
                    row["restore-schema"] = {"exit_code": 0, "contaminated": True}
                with self.assertRaises(SystemExit):
                    with Run(Path(directory), manifest, "comparison") as run:
                        run.finish()
                self.assertEqual(json.loads((Path(directory) / "metrics.json").read_text())["status"], "failed")


class IncrementalTests(unittest.TestCase):
    def test_isolated_edits(self):
        base, expected = incremental.fixture(3)
        for edit, paths in {
            "resolver": {"src/main.rs"},
            "field": {"schema.graphql", "src/main.rs"},
            "alias": {"operations.graphql"},
            "selection": {"operations.graphql"},
        }.items():
            files, rows = incremental.fixture(3, edit)
            self.assertEqual({name for name in base if base[name] != files[name]}, paths)
            self.assertEqual(rows[1:], expected[1:])
            self.assertEqual(rows == expected, edit in ("resolver", "field"))

    def test_selection_reuse_detects_timestamp_only_changes_and_excludes_timings(self):
        prefix = "schema.rs.parts/operations/"
        first, second, shared = (prefix + f for f in ("q0_a.rs", "q1_b.rs", "shared.rs"))
        before = {name: ("hash", 1) for name in (first, second, shared)}
        after = {**before, first: ("changed", 2), shared: ("changed", 2)}
        row = {"sample": 0, "base": {"exit_code": 0}, "execute": {"verified": True}}
        record = row["selection"] = {"seconds": 1, "exit_code": 0, "fixture_recompiled": True}
        row["selection_execute"] = {"verified": True}
        manifest = {"cases": [row], "edit_stages": ["selection"]}
        incremental.check_reuse(record, before, after, "selection")
        samples = list(measurements(manifest, "incremental"))
        self.assertEqual([item["value"] for item in samples], [1, 2])
        after[second] = ("hash", 2)
        incremental.check_reuse(record, before, after, "selection")
        failed, = measurements(manifest, "incremental")
        self.assertEqual(failed["status"], "failed")
        self.assertIn(second, failed["reason"])

    def test_unexpected_changes_fail(self):
        for edit in incremental.EDITS:
            for path in ("operations/q1_b.rs", "objects/object1_b.rs"):
                with self.subTest(edit=edit, path=path):
                    record = {"fixture_recompiled": edit != "noop"}
                    incremental.check_reuse(record, {"schema.rs.parts/" + path: ("a", 1)}, {}, edit)
                    self.assertIn("regression", record)


class ProcessTests(unittest.TestCase):
    def test_wrong_json_response_fails_even_when_process_succeeds(self):
        with tempfile.TemporaryDirectory() as directory:
            result = verify_output([sys.executable, "-c", "print('{}')"], Path(directory) / "output", 5,
                                   [{"data": {"value": "expected"}}])
            self.assertFalse(result["verified"])
            self.assertNotEqual(result["exit_code"], 0)
            self.assertIn("binary_sha256", result)

    def test_timeout_terminates_child_processes(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            marker = output / "child-finished"
            child = "import time; from pathlib import Path; time.sleep(0.5); Path(%r).touch()" % str(marker)
            parent = "import subprocess, sys, time; subprocess.Popen([sys.executable, '-c', %r]); print('started', flush=True); time.sleep(60)" % child
            record, stdout = invoke([sys.executable, "-c", parent], output / "timeout", 0.2)
            self.assertTrue(record["timeout"])
            self.assertIsNone(record["exit_code"])
            self.assertEqual(stdout.strip(), "started")
            time.sleep(0.6)
            self.assertFalse(marker.exists())
            self.assertTrue((output / "timeout.stderr").exists())

    def test_experiment_lock_prevents_concurrent_fixture_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            lock = lock_experiment(Path(directory))
            try:
                with self.assertRaisesRegex(ValueError, "another benchmark"):
                    lock_experiment(Path(directory))
            finally:
                lock.close()
            lock_experiment(Path(directory)).close()


class ProvenanceTests(unittest.TestCase):
    def checkout(self, directory, vcs=None):
        root = Path(directory) / "checkout"
        source = root / "crates/gqlift/src/lib.rs"
        source.parent.mkdir(parents=True)
        source.write_text("copied working-tree contents")
        for name, contents in (("Cargo.toml", '[workspace]\nmembers = []\n'),
                               ("Cargo.lock", "locked dependencies"), ("README.md", "readme")):
            (root / name).write_text(contents)
        if vcs:
            (root / ("." + vcs)).mkdir()
        return root

    def test_hash_identifies_copied_contents_even_if_checkout_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = self.checkout(directory, "jj")
            snapshot = Path(directory) / "source"

            def revision(command, **kwargs):
                # The VCS query happens after copying. Its revision cannot identify these bytes.
                (root / "crates/gqlift/src/lib.rs").write_text("a newer working-tree edit")
                return Mock(returncode=0, stdout="parent-revision\n", stderr="")

            with patch.object(support, "ROOT", root), patch("support.subprocess.run", side_effect=revision) as query:
                support.snapshot_sources(snapshot)
            provenance = json.loads((snapshot / "provenance.json").read_text())
            self.assertEqual((snapshot / "crates/gqlift/src/lib.rs").read_text(), "copied working-tree contents")
            self.assertEqual(provenance["content_sha256"], support.source_digest(snapshot))
            self.assertEqual(provenance["base_revision"], "parent-revision")
            self.assertNotIn("revision", provenance)
            command = query.call_args.args[0]
            self.assertEqual(command[0], "jj")
            self.assertEqual(command[command.index("-r") + 1], "@-")
            self.assertIn("--ignore-working-copy", command)

    def test_vcs_failures_do_not_abort_snapshot_or_fall_back_to_git(self):
        failures = [FileNotFoundError("jj not on PATH"),
                    subprocess.TimeoutExpired(["jj"], 10),
                    Mock(returncode=1, stdout="", stderr="jj failed")]
        for failure in failures:
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as directory:
                root = self.checkout(directory, "jj")
                (root / ".git").mkdir()
                snapshot = Path(directory) / "source"
                with patch.object(support, "ROOT", root), patch("support.subprocess.run") as query:
                    if isinstance(failure, Exception):
                        query.side_effect = failure
                    else:
                        query.return_value = failure
                    support.snapshot_sources(snapshot)
                provenance = json.loads((snapshot / "provenance.json").read_text())
                self.assertEqual(provenance["vcs"], "jj")
                self.assertIsNone(provenance["base_revision"])
                self.assertTrue(provenance["vcs_error"])
                self.assertEqual(provenance["content_sha256"], support.source_digest(snapshot))
                self.assertEqual(query.call_count, 1)

    def test_git_and_unversioned_checkouts(self):
        for vcs in ("git", None):
            with self.subTest(vcs=vcs), tempfile.TemporaryDirectory() as directory:
                root = self.checkout(directory, vcs)
                snapshot = Path(directory) / "source"
                with patch.object(support, "ROOT", root), patch("support.subprocess.run") as query:
                    query.return_value = Mock(returncode=0, stdout="git-head\n", stderr="")
                    support.snapshot_sources(snapshot)
                provenance = json.loads((snapshot / "provenance.json").read_text())
                self.assertEqual(provenance["vcs"], vcs)
                self.assertEqual(provenance["base_revision"], "git-head" if vcs else None)
                if vcs:
                    self.assertEqual(query.call_args.args[0], ["git", "rev-parse", "HEAD"])
                else:
                    query.assert_not_called()

    def test_old_snapshot_revisions_are_labeled_as_context(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "provenance.json").write_text(json.dumps({"revision": "old-snapshot"}))
            run = Run(root, {"source": directory, "samples": 1, "cases": []}, "scaling")
            self.assertEqual(run.info["source"]["last_snapshot_revision"], "old-snapshot")
            self.assertNotIn("revision", run.info["source"])
            self.assertEqual(run.info["source"]["content_sha256"], support.source_digest(root))


class CliTests(unittest.TestCase):
    def result(self):
        return {"schema_version": 1, "suite": "scaling", "status": "passed", "metrics": [{
            "name": "fresh_check", "unit": "s", "dimensions": {"size": 1},
            "samples": [3, 1, 2], "requested_samples": 3, "successful_samples": 3,
            "failed_samples": 0, "skipped_samples": 0}]}

    def test_argparse_dispatches_both_suites_with_parsed_options(self):
        for command, module, option, field in (("scaling", "scaling", "--widths", "widths"),
                                               ("compare", "compare", "--counts", "counts")):
            with self.subTest(command=command), patch(module + ".run_suite", return_value=0) as execute:
                self.assertEqual(runner.main([command, option, "1", "10", "--samples", "2"]), 0)
                args, parser = execute.call_args.args
                self.assertEqual(getattr(args, field), [1, 10])
                self.assertEqual(args.samples, 2)
                self.assertTrue(parser.prog.endswith(command))

    def test_invalid_options_and_help_never_start_a_suite(self):
        for command, option in (("scaling", "--widths"), ("compare", "--counts"), ("incremental", "--count")):
            for arguments, expected in ((["--unknown-option"], 2), ([option, "bad"], 2), (["--help"], 0)):
                with self.subTest(command=command, arguments=arguments), patch(command + ".run_suite") as execute:
                    output = io.StringIO()
                    with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output), self.assertRaises(SystemExit) as error:
                        runner.main([command, *arguments])
                    self.assertEqual(error.exception.code, expected)
                    execute.assert_not_called()
                    if expected == 0:
                        self.assertIn(option, output.getvalue())

    def test_report_derives_statistics_from_samples(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "metrics.json"
            result = self.result()
            for summary in ({}, {"median": 999, "min": 999, "max": 999}):
                result["metrics"][0].update(summary)
                path.write_text(json.dumps(result))
                output = io.StringIO()
                with contextlib.redirect_stdout(output):
                    self.assertEqual(runner.main(["report", str(path)]), 0)
                self.assertIn("2 [1, 3]", output.getvalue())

    def test_malformed_reports_have_path_specific_errors_without_tracebacks(self):
        malformed = [None, [], {"schema_version": 2}, {"schema_version": True}]
        for field, value in (("samples", [1, "bad", 3]), ("samples", [float("nan"), 1, 2]),
                             ("samples", [True, 1, 2]), ("dimensions", []),
                             ("requested_samples", "3"), ("requested_samples", 0), ("successful_samples", 99)):
            result = self.result()
            result["metrics"][0][field] = value
            malformed.append(result)
        result = self.result()
        del result["metrics"][0]["failed_samples"]
        malformed.append(result)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "metrics.json"
            for result in malformed:
                with self.subTest(result=result):
                    path.write_text(json.dumps(result))
                    output = io.StringIO()
                    with contextlib.redirect_stderr(output), self.assertRaises(SystemExit) as error:
                        runner.main(["report", str(path)])
                    self.assertEqual(error.exception.code, 2)
                    self.assertIn(str(path), output.getvalue())
                    self.assertNotIn("Traceback", output.getvalue())
            path.write_text("{broken JSON")
            output = io.StringIO()
            with contextlib.redirect_stderr(output), self.assertRaises(SystemExit) as error:
                runner.main(["report", str(path)])
            self.assertEqual(error.exception.code, 2)
            self.assertIn(str(path), output.getvalue())
            self.assertIn("line 1", output.getvalue())

    def test_incomplete_samples_fail_even_if_run_claims_success(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "metrics.json"
            result = self.result()
            result["metrics"][0]["requested_samples"] = 4
            path.write_text(json.dumps(result))
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(runner.main(["report", str(path)]), 1)


if __name__ == "__main__":
    unittest.main()
