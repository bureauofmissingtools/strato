"""End-to-end joins of static reports with aggregated runtime observations."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


def observation(line, calls=1, file="app.py"):
    return {
        "line": line,
        "file": file,
        "operation": "builtins.open",
        "calls": calls,
        "max_ms": 2.5,
        "total_ms": 2.5 * calls,
        "over_threshold": 0,
    }


def diagnostic(line, column=1, operation="builtins.open"):
    return {
        "terminal_location": {"file": "app.py", "line": line, "column": column},
        "chain": [{"function": "handler"}, {"function": operation}],
    }


class Reconcile(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.check = {
            "version": "1.1",
            "exit_code": 1,
            "scan": {"all_paths": True, "full_project": True, "baseline": False},
            "diagnostics": [diagnostic(1), diagnostic(2), diagnostic(2, 12)],
            "coverage": {
                "analyzed_files": ["app.py"],
                "failed_files": [],
                "unresolved_sites": {"app.py": [{"line": 4, "column": 7}]},
                "waived": 0,
                "baselined": 0,
            },
        }
        self.record = {
            "version": "1.0",
            "dropped_calls": 0,
            "profiled_runs": 1,
            "loop_runs": 1,
            "threshold_ms": 10,
            "timer_lag": {"ticks": 2, "over_threshold": 0, "max_ms": 0},
            "observations": [
                observation(1),
                observation(2),
                observation(None, file=None),
                observation(3, file="other.py"),
            ],
        }

    def report(self, *args, status=0, check=True, text=False):
        (self.directory / "check.json").write_text(json.dumps(self.check))
        (self.directory / "strato-runtime.json").write_text(json.dumps(self.record))
        cmd = [sys.executable, "-m", "strato.runtime", "report", *args]
        if check:
            cmd.extend(["--check", "check.json"])
        if not text:
            cmd.extend(["--output", "json"])
        package = Path(__file__).resolve().parents[1] / "python"
        result = subprocess.run(
            cmd,
            check=False,
            cwd=self.directory,
            timeout=10,
            capture_output=True,
            text=True,
            env=dict(os.environ, PYTHONPATH=str(package)),
        )
        self.assertEqual(result.returncode, status, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        if status == 2:
            return result.stderr
        return result.stdout if text else json.loads(result.stdout)

    def test_only_observed_gaps_in_analyzed_files_trip_policy(self):
        result = self.report("--fail-on-unmatched")["reconciliation"]
        self.assertEqual(result["matched_sites"], 1)
        self.assertEqual(result["ambiguous_sites"], 1)
        self.assertEqual(result["unobserved_sites"], 2)
        self.assertEqual(result["outside_scan_sites"], 1)
        self.assertEqual(result["external_sites"], 1)
        self.assertEqual(result["gaps"], [])
        self.assertEqual(result["limitations"], [])
        self.assertNotIn("reconciliation", self.report(check=False))
        self.assertIn(
            "requires --check",
            self.report("--fail-on-unmatched", check=False, status=2),
        )

    def test_gaps_rank_by_time_and_report_evidence_without_guessing_callers(self):
        self.check["diagnostics"].append(diagnostic(5, operation="os.stat"))
        self.record["observations"].extend(
            [observation(6), observation(5, 2), observation(4, 4)]
        )
        result = self.report()["reconciliation"]
        self.assertEqual(result["unmatched_sites"], 3)
        self.assertEqual(result["unmatched_calls"], 7)
        a, b, c = result["gaps"]
        self.assertEqual(
            (a["reason"], a["unresolved_columns"]), ("unresolved_line", [7])
        )
        self.assertEqual(
            (b["reason"], b["static_operations"]), ("different_operation", ["os.stat"])
        )
        self.assertEqual(b["static_callers"], [])
        self.assertEqual((c["reason"], c["line"]), ("no_terminal", 6))
        self.record["observations"].reverse()
        self.check["diagnostics"].reverse()
        self.assertEqual(
            self.report("--fail-on-unmatched", status=1)["reconciliation"], result
        )
        summary = self.report(text=True)
        self.assertIn("app.py:4 builtins.open", summary)
        self.assertIn("no reported terminal on this line", summary)

    def test_limited_inputs_are_advisory_only(self):
        for section, field, value in (
            (self.check["scan"], "all_paths", False),
            (self.check["scan"], "full_project", False),
            (self.check["scan"], "baseline", True),
            (self.check["coverage"], "waived", 1),
            (self.check["coverage"], "failed_files", ["broken.py"]),
            (self.record, "dropped_calls", 1),
            (self.record, "profiled_runs", 0),
        ):
            with self.subTest(field=field):
                old = section[field]
                section[field] = value
                self.assertTrue(self.report()["reconciliation"]["limitations"])
                self.assertIn(
                    "--fail-on-unmatched", self.report("--fail-on-unmatched", status=2)
                )
                section[field] = old


if __name__ == "__main__":
    unittest.main()
