"""Offline failures the pinned source checks must catch."""

from __future__ import annotations

import unittest
from unittest.mock import patch

import check
from reviews import INLINE, ORIGINAL, Review, direct


class AccuracyTests(unittest.TestCase):
    def test_pin_drift_requires_review(self):
        check.check_pins()
        self.enterContext(
            patch.dict(check.workloads.PACKAGES["flower"], sha256="0" * 64)
        )
        with self.assertRaisesRegex(ValueError, "flower changed"):
            check.check_pins()

    def test_controls_are_additive_and_preserve_line_numbers(self):
        for project, control in INLINE.items():
            self.assertLessEqual(control.paths.keys(), ORIGINAL[project].paths.keys())
            for before, after in control.edits:
                self.assertNotEqual(before, after)
                self.assertEqual(before.count("\n"), after.count("\n"))
        for src in (b"other", b"x x"):
            with self.assertRaisesRegex(ValueError, "one line-preserving"):
                check.edit(src, "x", "y")

    def test_missing_safe_function_is_not_a_pass(self):
        review = Review("app.py", {("Worker.wait",): ()})
        with self.assertRaisesRegex(ValueError, "missing async definition"):
            check.validate_sources(review, {"app.py": b"async def wait(): pass"})

    def test_exact_path_and_multiplicity(self):
        review = Review("app.py", {("run",): (direct(3, "time.sleep"),), ("safe",): ()})
        finding = {
            "code": "STRATO001",
            "chain": [
                {"function": "run", "file": "app.py"},
                {"function": "time.sleep"},
            ],
            "terminal_location": {"file": "app.py", "line": 3},
            "intervention_location": {"file": "app.py", "line": 3},
        }
        check.compare(review, [finding])
        with self.assertRaisesRegex(ValueError, "missing.*time.sleep"):
            check.compare(review, [])
        with self.assertRaisesRegex(ValueError, "unexpected.*time.sleep"):
            check.compare(review, [finding, finding])
        with self.assertRaisesRegex(ValueError, "unexpected.*safe"):
            check.compare(
                review,
                [
                    finding,
                    {
                        **finding,
                        "chain": [
                            {"function": "safe", "file": "app.py"},
                            {"function": "time.sleep"},
                        ],
                    },
                ],
            )
        for change in (
            {"code": "STRATO002"},
            {
                "chain": [
                    finding["chain"][0],
                    {"function": "helper"},
                    finding["chain"][1],
                ]
            },
            {"terminal_location": {"file": "other.py", "line": 3}},
            {"intervention_location": {"file": "app.py", "line": 4}},
        ):
            with self.assertRaisesRegex(ValueError, "missing.*time.sleep"):
                check.compare(review, [finding | change])

    def test_incomplete_or_suppressed_output_fails(self):
        files = {"main.py": b"", "api.pyi": b""}
        coverage = {
            "source_files": 1,
            "analyzed_files": ["main.py"],
            "stub_files": ["api.pyi"],
            "failed_files": [],
            "findings": 0,
            "warning_count": 1,
            "waived": 0,
            "baselined": 0,
        }
        report = {
            "version": "2.0",
            "exit_code": 0,
            "summary": {"paths": 0},
            "diagnostics": [],
            "coverage": coverage,
            "warnings": [{"kind": "import"}],
        }
        check.validate_report(report, files, 0)
        for change in (
            {"failed_files": ["main.py"]},
            {"stub_files": []},
            {"analyzed_files": []},
            {"findings": 1},
            {"waived": 1},
            {"baselined": 1},
        ):
            with self.assertRaises(ValueError):
                check.validate_report(
                    report | {"coverage": coverage | change}, files, 0
                )
        with self.assertRaises(ValueError):
            check.validate_report(report, files, 1)
        with self.assertRaisesRegex(ValueError, "warnings"):
            check.validate_report(report | {"warnings": [{"kind": "syntax"}]}, files, 0)
