"""Regression checks for the quality and first-result measurements."""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import check
import metrics
from reviews import Review, direct


class MetricsTests(unittest.TestCase):
    def test_async_gaps_use_unicode_positions_and_skip_sync_bodies(self):
        sources = {
            "ok.py": (
                "async def run():\n"
                "    é = foo()\n"
                "    def sync(): return bar()\n"
                "    await baz()\n"
                "    return (lambda: foo())\n"
            ).encode(),
            "new.py": b"async def incomplete(",
        }
        coverage = {
            "analyzed_files": list(sources),
            "unresolved_sites": {
                "ok.py": [
                    {"line": 2, "column": 9},
                    {"line": 2, "column": 9},
                    {"line": 4, "column": 11, "implicit_operation": "__await__"},
                ]
            },
        }
        counts = metrics.async_coverage(sources, coverage)
        self.assertEqual(counts["async_call_positions"], 2)
        self.assertEqual(counts["unresolved_async_positions"], 1)
        self.assertEqual(counts["async_positions_without_gap_fraction"], 0.5)
        self.assertEqual(counts["unparsed_files"], ["new.py"])

    def test_timestamp_uses_last_byte_of_complete_diagnostic(self):
        one = '{"diagnostics": [{"message":"},{é"}'
        raw = (one + ', {"nested":{}}]}').encode()
        arrivals = [(len(one), 1000), (len(one.encode()), 2000), (len(raw), 3000)]
        self.assertEqual(metrics.first_ms(raw, arrivals, 0), 0.002)
        self.assertEqual(metrics.first_ms(raw, arrivals, 1), 0.003)
        self.assertIsNone(metrics.first_ms(raw, arrivals, None))

    def test_capture_drains_large_stdout_and_preserves_status(self):
        result, arrivals = metrics.capture(
            [
                sys.executable,
                "-I",
                "-S",
                "-c",
                "print('x' * 200000); raise SystemExit(1)",
            ],
            timeout=10,
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(len(result.stdout), 200001)
        self.assertEqual(arrivals[-1][0], len(result.stdout))
        self.assertGreater(arrivals[0][1], 0)

    def test_first_exact_match_excludes_unreviewed_and_quiet_false_alarms(self):
        files = {"a.py": b"async def read(): pass\nasync def safe(): pass\n"}
        review = Review(
            "a.py", {("read",): (direct(1, "builtins.open"),), ("safe",): ()}
        )
        location = {"file": "a.py", "line": 1, "column": 1}
        rows = [
            {
                "chain": [
                    {"file": "a.py", "function": name},
                    {"function": "builtins.open"},
                ],
                "intervention_location": location,
                "terminal_location": location,
                "code": "STRATO001",
            }
            for name in ("other", "safe", "safe", "read")
        ]
        raw = json.dumps(
            {
                "diagnostics": rows,
                "coverage": {"analyzed_files": ["a.py"], "unresolved_sites": {}},
            }
        ).encode()
        result = check.subprocess.CompletedProcess([], 1, raw, b"")
        with tempfile.TemporaryDirectory() as root, patch.object(
            metrics, "capture", return_value=(result, [(len(raw), 1000000)])
        ), patch.object(check, "validate_report"), patch("builtins.print"):
            values = {}
            self.assertFalse(
                check.scan(
                    Path("cli"), Path(root), files, [review], "demo", None, values
                )
            )
            self.assertEqual(values["demo"]["first_reviewed_rank"], 4)
            self.assertEqual(values["demo"]["distinct_interventions"], 1)
            self.assertEqual(values["demo"]["quiet_scope_false_positive_rate"], 1)
            self.assertEqual(values["demo"]["unexpected"], 2)

    def test_summary_reports_missing_matches_and_zero_denominators(self):
        files = {"a.py": b"async def read(): pass\n"}
        review = Review("a.py", {("read",): (direct(1, "builtins.open"),)})
        raw = json.dumps(
            {
                "diagnostics": [],
                "coverage": {"analyzed_files": ["a.py"], "unresolved_sites": {}},
            }
        ).encode()
        result = check.subprocess.CompletedProcess([], 0, raw, b"")
        with tempfile.TemporaryDirectory() as root, patch.object(
            metrics, "capture", return_value=(result, [(len(raw), 1000000)])
        ), patch.object(check, "validate_report"):
            values = {}
            with patch("builtins.print") as output:
                passed = check.scan(
                    Path("cli"),
                    Path(root),
                    files,
                    [review],
                    "app/original",
                    None,
                    values,
                )
                output.assert_called_once()
            self.assertFalse(passed)
            row = values["app/original"]
            self.assertEqual(row["missing"], 1)
            self.assertIsNone(row["first_reviewed_ms"])
            self.assertIsNone(row["quiet_scope_false_positive_rate"])
            self.assertIsNone(row["async_positions_without_gap_fraction"])
            dest = Path(root) / "summary.md"
            metrics.write_summary(dest, values, ("app", "absent"))
            self.assertIn("| app | 0 | 0 | 0 | 0 / 0 | 0 / 0 | — |", dest.read_text())
