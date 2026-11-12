"""Process CPU units, accounting boundaries, and PID-reuse protection."""

import os
import sys
import time
import unittest

import process_cpu as cpu


class ProcessCpuTests(unittest.TestCase):
    def test_linux_stat_handles_parentheses_in_process_name_and_clock_ticks(self):
        fields = ["0"] * 50
        fields[0], fields[11], fields[12], fields[19] = "S", "123", "45", "9876"
        sample = cpu.linux_sample("42 (worker with ) parentheses) " + " ".join(fields), 100)
        self.assertEqual((sample.user_ns, sample.system_ns, sample.identity), (1230000000, 450000000, "9876"))

    def test_accounting_includes_user_and_system_time_and_allows_multiple_cores(self):
        result = cpu.delta(cpu.Sample(0, 0, "one", "test"), cpu.Sample(1500000000, 500000000, "one", "test"), 1000, 1)
        self.assertEqual(result["microseconds_per_request"], 2000)
        self.assertEqual(result["average_cores"], 2)

    def test_counter_reset_and_pid_reuse_are_rejected(self):
        with self.assertRaises(RuntimeError):
            cpu.delta(cpu.Sample(0, 0, "one", "test"), cpu.Sample(1, 1, "two", "test"), 1, 1)
        with self.assertRaises(ValueError):
            cpu.delta(cpu.Sample(100, 0, "one", "test"), cpu.Sample(50, 0, "one", "test"), 1, 1)

    @unittest.skipUnless(sys.platform == "darwin" or sys.platform.startswith("linux"), "CPU reader supports macOS/Linux")
    def test_real_counter_cpu_units_match_process_time(self):
        before = cpu.read(os.getpid())
        started = time.process_time()
        while time.process_time() - started < .025:
            pass
        elapsed = time.process_time() - started
        after = cpu.read(os.getpid())
        seconds = ((after.user_ns - before.user_ns) + (after.system_ns - before.system_ns)) / 1e9
        # Detect wrong units or a wrong process. Linux accounting is quantized to ticks.
        self.assertGreater(seconds, elapsed * .4)
        self.assertLess(seconds, elapsed * 1.8)


if __name__ == "__main__":
    unittest.main()
