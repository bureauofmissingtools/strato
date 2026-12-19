"""Paired stress test policy, matched observations and child process behavior."""

import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

try:
    import strato
except ModuleNotFoundError:
    PACKAGE_ROOT = Path(__file__).resolve().parents[1] / "python"
else:
    PACKAGE_ROOT = Path(strato.__file__).resolve().parents[1]


class PairedTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.output = self.root / "strato-stress.json"

    def cli(self, *args, status=0):
        result = subprocess.run(
            [sys.executable, "-m", "strato.runtime", *args],
            check=False,
            cwd=self.root,
            env=dict(os.environ, PYTHONPATH=str(PACKAGE_ROOT)),
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, status, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        return result

    def workload(self, script, *args, status=0):
        # The marker is outside the loop. Each process sees any earlier writes.
        (self.root / "app.py").write_text(
            """import asyncio, sys, time
from pathlib import Path
with open("runs", "a") as out:
    out.write("x")
run = len(Path("runs").read_text())
print(run)
"""
            + textwrap.dedent(script)
        )
        return self.cli(
            "stress", "--paired", *args, "--", sys.executable, "app.py", status=status
        )

    def test_injected_crossing_and_report(self):
        result = self.workload(
            """
            async def task():
                open(__file__).close()
                await asyncio.sleep(.02)
            asyncio.run(task())
            """,
            "--filesystem-delay",
            "100ms",
            "--max-lag-ms",
            "60",
            status=1,
        )
        self.assertEqual(result.stdout.splitlines(), ["1", "2", "3"])
        data = json.loads(self.output.read_text())
        pair = data["paired"]
        self.assertEqual(pair["outcome"], "injected_over_budget")
        self.assertTrue(pair["matched"])
        self.assertEqual(pair["control_calls"], 1)
        self.assertEqual(data["stress"]["injections"], 1)
        self.assertEqual(data["observations"][0]["calls"], 1)
        self.assertEqual(pair["injected_max_ms"], data["timer_lag"]["max_ms"])
        self.assertAlmostEqual(
            pair["delta_ms"], pair["injected_max_ms"] - pair["control_max_ms"]
        )
        self.assertGreater(pair["delta_ms"], 0)
        text = self.cli("report", self.output).stdout
        self.assertIn("Paired max lag", text)
        self.assertIn("injected_over_budget", text)
        report = self.cli("report", self.output, "--output", "json")
        self.assertEqual(json.loads(report.stdout)["paired"], pair)

    def test_no_injections_never_blames_stress_for_slow_workload(self):
        result = self.workload(
            """
            async def task():
                time.sleep(.03)
            asyncio.run(task())
            """,
            "--filesystem-delay",
            "5",
            "--max-lag-ms",
            "1",
        )
        self.assertIn("no delays injected", result.stderr)
        pair = json.loads(self.output.read_text())["paired"]
        self.assertGreater(pair["injected_max_ms"], 1)
        self.assertEqual(pair["outcome"], "no_injections")

    def test_existing_control_overrun_is_separate(self):
        self.workload(
            """
            async def task():
                open(__file__).close()
                time.sleep(.03)
            asyncio.run(task())
            """,
            "--filesystem-delay",
            "5",
            "--max-lag-ms",
            "1",
        )
        pair = json.loads(self.output.read_text())["paired"]
        self.assertEqual(pair["outcome"], "control_over_budget")

    def test_mismatched_sites_with_same_count_are_incomparable(self):
        self.workload(
            """
            async def task():
                if run == 3:
                    open(__file__).close()
                else:
                    open(__file__).close()
                await asyncio.sleep(.01)
            asyncio.run(task())
            """,
            "--filesystem-delay",
            "1",
            status=2,
        )
        pair = json.loads(self.output.read_text())["paired"]
        self.assertEqual(pair["outcome"], "mismatched_workload")
        self.assertFalse(pair["matched"])
        self.assertIsNone(pair["delta_ms"])

    def test_warmup_can_prime_shared_state(self):
        self.workload(
            """
            async def task():
                if run > 1:
                    open(__file__).close()
                await asyncio.sleep(.01)
            asyncio.run(task())
            """,
            "--filesystem-delay",
            "1",
        )
        pair = json.loads(self.output.read_text())["paired"]
        self.assertEqual(pair["outcome"], "measured")
        self.assertTrue(pair["matched"])

    def test_failing_control_prevents_further_execution(self):
        self.output.write_text("prior")
        result = self.workload(
            """
            asyncio.run(asyncio.sleep(.02))
            if run == 2:
                sys.exit(17)
            """,
            "--filesystem-delay",
            "1",
            status=17,
        )
        self.assertIn("control workload failed", result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["1", "2"])
        self.assertEqual(self.output.read_text(), "prior")

    def test_incomplete_warmup_stops_immediately(self):
        result = self.workload("pass", "--filesystem-delay", "1", status=2)
        self.assertIn("incomplete loop profiling", result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["1"])
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
