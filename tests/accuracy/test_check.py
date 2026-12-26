"""Offline failures the pinned source checks must catch."""

from __future__ import annotations

import json
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from subprocess import CompletedProcess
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

    def test_missing_route_and_impossible_direct_calls(self):
        route = ("caller", "via", "callee")

        def diagnostic(*names):
            return {"chain": [{"function": n} for n in names]}

        via = diagnostic("entry", *route, "open")
        direct = diagnostic("entry", "caller", "callee", "open")
        other = diagnostic("entry", "other", "via", "callee", "open")
        for paths, missing, unexpected in (
            ([], 1, 0),
            ([other], 1, 0),
            ([direct], 1, 1),
            ([via, direct], 0, 1),
            ([via, other], 0, 0),
        ):
            score = check.route_score(route, paths)
            self.assertEqual(
                (score["missing"], score["unexpected"]), (missing, unexpected)
            )

    def test_cache_probes_require_cold_and_concurrent_callers(self):
        paths = [
            {
                "chain": [{"function": n, "file": module} for n in names],
                "intervention_location": {"file": site, "line": start},
                "terminal_location": {"file": file, "line": end},
            }
            for module, names, site, start, (file, end) in check.home_assistant_probes()
        ]
        self.assertEqual(len(paths), 25)
        cold = paths[0]
        concurrent = paths[-1]
        for path in (cold, concurrent):
            self.assertEqual(
                check.probe_score([p for p in paths if p != path])["missing"], 1
            )
        self.assertEqual(check.probe_score([*paths, cold])["unexpected"], 1)
        cold["chain"][0]["function"] = "ConfigEntries.async_reload"
        score = check.probe_score(paths)
        self.assertEqual((score["missing"], score["unexpected"]), (1, 1))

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

    def test_intervention_inside_async_helper_has_its_own_file(self):
        (review,) = check.application_reviews(
            [
                {
                    "module": "app.py",
                    "entry": "run",
                    "paths": [
                        [5, 7, "time.sleep", ["helper"], "io.py", "STRATO002", "api.py"]
                    ],
                }
            ]
        )
        finding = {
            "code": "STRATO002",
            "chain": [
                {"function": "run", "file": "app.py"},
                {"function": "helper", "file": "api.py"},
                {"function": "time.sleep"},
            ],
            "terminal_location": {"file": "io.py", "line": 7},
            "intervention_location": {"file": "api.py", "line": 5},
        }
        check.compare(review, [finding])
        finding["intervention_location"]["file"] = "app.py"
        with self.assertRaisesRegex(ValueError, "missing.*api.py"):
            check.compare(review, [finding])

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

    def test_application_scope_checks_full_chain_and_explicit_code(self):
        case = {
            "module": "app.py",
            "entry": "run",
            "prefix": ["app.start"],
            "paths": [
                [
                    2,
                    4,
                    "time.sleep",
                    ["app.start", "worker.Job.__init__"],
                    "worker.py",
                    "STRATO004",
                ]
            ],
        }
        (review,) = check.application_reviews([case])
        hit = {
            "code": "STRATO004",
            "chain": [
                {"file": "app.py", "function": "run"},
                {"function": "app.start"},
                {"function": "worker.Job.__init__"},
                {"function": "time.sleep"},
            ],
            "intervention_location": {"file": "app.py", "line": 2},
            "terminal_location": {"file": "worker.py", "line": 4},
        }
        unrelated = hit | {"chain": [hit["chain"][0], hit["chain"][-1]]}
        check.compare(review, [hit, unrelated])
        with self.assertRaisesRegex(ValueError, "missing"):
            check.compare(review, [hit | {"code": "STRATO002"}])
        for cases in (
            [],
            [case, case],
            [case | {"paths": []}],
            [case | {"prefix": ["wrong"]}],
            [case | {"prefxi": []}],
        ):
            with self.assertRaises(ValueError):
                check.application_reviews(cases)

    def test_every_application_has_a_review(self):
        for path in check.CASES.values():
            with self.subTest(project=path.stem):
                self.assertTrue(
                    check.application_reviews(json.loads(path.read_bytes()))
                )

    def test_audit_retains_full_report_and_marks_each_scope(self):
        files = {"app.py": b"async def load(): open('a')\nasync def quiet(): pass\n"}
        review = Review(
            "app.py", {("load",): (direct(1, "builtins.open"),), ("quiet",): ()}
        )
        report = {
            "version": "2.0",
            "exit_code": 0,
            "warnings": [],
            "diagnostics": [],
            "summary": {"paths": 0},
            "coverage": {
                "source_files": 1,
                "analyzed_files": ["app.py"],
                "stub_files": [],
                "failed_files": [],
                "findings": 0,
                "warning_count": 0,
                "waived": 0,
                "baselined": 0,
            },
        }
        result = CompletedProcess([], 0, json.dumps(report).encode(), b"")
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            check.subprocess, "run", return_value=result
        ), redirect_stdout(StringIO()):
            root = Path(tmp) / "project"
            root.mkdir()
            (root / "app.py").write_bytes(files["app.py"])
            audit = Path(tmp) / "audit"
            self.assertFalse(
                check.scan(
                    Path("strato"), root, files, [review], "demo/original", audit
                )
            )
            dest = audit / "demo/original"
            self.assertEqual((dest / "source/app.py").read_bytes(), files["app.py"])
            self.assertEqual(json.loads((dest / "report.json").read_bytes()), report)
            scores = json.loads((dest / "scores.json").read_bytes())
            self.assertEqual([r["missing"] for r in scores], [1, 0])
            self.assertEqual([r["unexpected"] for r in scores], [0, 0])
            with self.assertRaises(FileExistsError):
                check.scan(
                    Path("strato"), root, files, [review], "demo/original", audit
                )
