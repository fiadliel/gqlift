"""REST wire methods and cumulative CPU accounting on the timed interval."""

import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import process_cpu
import rest
import run as bench


class RestTests(unittest.TestCase):
    def test_get_load_and_validation_send_no_request_body(self):
        args = bench.parser().parse_args(["run", "--closed"])
        args.method, args.headers = "GET", rest.HEADERS
        command = bench.zrk_command(args, Path("request.json"), Path("run"), "10s")
        self.assertEqual(command[command.index("-m") + 1], "GET")
        self.assertNotIn("-b", command)
        response = io.BytesIO(b'{"id":"1"}')
        response.status = 200
        opener = Mock()
        opener.open.return_value = response
        with patch.object(bench.urllib.request, "build_opener", return_value=opener):
            bench.validate("http://example/people/1", b"{}", {"id": "1"}, method="GET", headers=rest.HEADERS)
        request = opener.open.call_args.args[0]
        self.assertEqual(request.get_method(), "GET")
        self.assertIsNone(request.data)
        self.assertEqual(request.get_header("Accept"), "application/json")

    def test_cpu_samples_bracket_only_the_timed_generator_and_use_completed_requests(self):
        args = bench.parser().parse_args(["run", "--duration", "10s"])
        order = []
        readings = iter([process_cpu.Sample(100, 200, "pid", "test"), process_cpu.Sample(1000000100, 500000200, "pid", "test")])
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "run-01"
            def cpu_read(pid):
                self.assertEqual(pid, 42)
                order.append("cpu")
                return next(readings)
            def measure(*unused):
                order.append("timed")
                output.mkdir()
                bench.write_json(output / "summary.json", {"requests": 10000, "duration_s": 10})
                return {"passed": True}
            with patch.object(rest.process_cpu, "read", side_effect=cpu_read), patch.object(bench, "measure", side_effect=measure):
                rest.measured(args, Path("body.json"), output, Mock(pid=42))
            summary = json.loads((output / "summary.json").read_text())
        self.assertEqual(order, ["cpu", "timed", "cpu"])
        self.assertEqual(summary["server_cpu"]["microseconds_per_request"], 150)


if __name__ == "__main__":
    unittest.main()
