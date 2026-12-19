"""Offline tests for the pinned accuracy corpus, scoring and benchmark CLI."""

import csv
import json
import os
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import benchmark as bench

PIN = {"repository": "org/demo", "revision": "a" * 40, "split": "heldout", "root": "."}


def label(line=3, expected="positive", method="source"):
    return {
        "project": "demo",
        "entry": "main.py:1",
        "terminal": f"main.py:{line}",
        "expected": expected,
        "method": method,
        "evidence": "Handler sleeps inline.",
    }


def report(*lines):
    entry = {"file": "main.py", "line": 1, "function": "handler"}
    sites = [{"file": "main.py", "line": n, "column": 5} for n in lines]
    return {
        "coverage": {
            "analyzed_files": ["main.py"],
            "failed_files": [],
            "source_files": 1,
            "policy_failures": ["findings"] if lines else [],
            "waived": 0,
            "baselined": 0,
            "findings": len(lines),
            "warning_count": 1,
            "skipped": {},
            "unresolved_calls": 3,
        },
        "scan": {"all_paths": True, "full_project": True, "baseline": False},
        "exit_code": int(bool(lines)),
        "diagnostics": [{"chain": [entry], "terminal_location": s} for s in sites],
        "summary": {
            "paths": len(lines),
            "candidates": [
                {
                    "application_paths": 1,
                    "entry": entry,
                    "example": s,
                    "function": "work",
                }
                for s in sites
            ],
        },
        "warnings": [{"kind": "import"}],
    }


class AccuracyTests(unittest.TestCase):
    def test_reviewed_corpus(self):
        pins, labels = bench.corpus(bench.HERE)
        self.assertTrue(30 <= len(pins) <= 50)
        self.assertGreaterEqual(sum(len(rows) for rows in labels.values()), 300)
        self.assertEqual({p["split"] for p in pins.values()}, set(bench.SPLITS))
        self.assertTrue(all(labels.values()))
        self.assertTrue(
            any(
                r["method"] == "source" and r["expected"] == "positive"
                for name, rows in labels.items()
                if pins[name]["split"] == "heldout"
                for r in rows
            )
        )

    def test_malformed_inputs(self):
        for pin, rows in [
            ({**PIN, "revision": "main"}, [label()]),
            ({**PIN, "repository": "file:///tmp"}, [label()]),
            ({**PIN, "root": "../other"}, [label()]),
            (PIN, [label(), label()]),
            (PIN, [label(0)]),
            (PIN, [{**label(), "terminal": r"C:\other.py:5"}]),
            (PIN, [{**label(), "entry": "../other.py:3"}]),
            (PIN, [{**label(), "project": "unknown"}]),
            (PIN, [label(method="generated")]),
            (PIN, [{**label(), "evidence": " "}]),
        ]:
            with self.subTest(pin=pin, rows=rows), TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "reviews").mkdir()
                for file, header, data in [
                    ("manifest.tsv", bench.PIN, [pin]),
                    ("reviews/a.tsv", bench.LABEL, rows),
                ]:
                    with (root / file).open("w", newline="", encoding="utf-8") as src:
                        writer = csv.DictWriter(src, fieldnames=header, delimiter="\t")
                        writer.writeheader()
                        writer.writerows(data)
                with self.assertRaises(ValueError):
                    bench.corpus(root)

    def test_source_lines(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "main.py").write_text(
                "import time\nasync def run():\n    time.sleep(1)\n", encoding="utf-8"
            )
            bench.check_sources(root, [label()])
            with self.assertRaisesRegex(ValueError, "outside pinned source"):
                bench.check_sources(root, [label(4)])

    def test_fetch_is_isolated_and_cleanup_handles_failures(self):
        visited = []

        def git(command, *, cwd, env, **kwargs):
            self.assertNotIn("GIT_DIR", env)
            self.assertNotIn("GIT_WORK_TREE", env)
            if "fetch" in command:
                self.assertIn("--depth=1", command)
                self.assertEqual(command[-1], PIN["revision"])
                visited.append(cwd)
            return "wrong" if "rev-parse" in command else ""

        env = patch.dict(os.environ, {"GIT_DIR": "outside", "GIT_WORK_TREE": "outside"})
        run = patch("benchmark.subprocess.check_output", git)
        with env, run, self.assertRaisesRegex(ValueError, "revision"):
            bench.evaluate("strato", PIN, [label()])
        self.assertEqual(len(visited), 1)
        self.assertFalse(visited[0].exists())

    def test_git_link_placeholder_is_never_analyzed_as_source(self):
        def git(command, **kwargs):
            self.assertIn("core.symlinks=false", command)
            if "rev-parse" in command:
                return PIN["revision"]
            if "ls-files" in command:
                return "120000 abc 0\tlink.py\x00100644 def 0\treal.py\0"
            return ""

        with TemporaryDirectory() as tmp, patch(
            "benchmark.subprocess.check_output", git
        ):
            root = Path(tmp)
            (root / "real.py").touch()
            (root / "link.py").write_text("../websockets/real.py", encoding="utf-8")
            bench.checkout(root, PIN)
            self.assertFalse((root / "link.py").exists())
            self.assertTrue((root / "real.py").exists())

    def test_distinct_pairs_and_independent_recall(self):
        reviews = [
            label(2),
            label(3, method="audit"),
            label(4, "negative"),
            label(5, "negative"),
        ]
        row = bench.score(report(3, 3, 4, 6), reviews, 1)
        m = bench.metrics([row])
        self.assertEqual([m[k] for k in ("tp", "fp", "tn", "fn")], [1, 1, 1, 1])
        self.assertEqual((m["paths"], m["pairs"], m["unreviewed_pairs"]), (4, 3, 1))
        self.assertEqual(
            (m["precision"], m["recall"], m["source_recall"]), (0.5, 0.5, 0)
        )

    def test_ranked_candidates_exclude_tests_and_expose_unknowns(self):
        data = report(2, 3, 4, 5, 6)
        data["summary"]["candidates"][0]["application_paths"] = 0
        row = bench.score(data, [label(3), label(4, "negative"), label(6)], 1)
        self.assertEqual(
            [r["expected"] for r in row["top3"]], ["positive", "negative", "unreviewed"]
        )
        m = bench.metrics([row])
        self.assertEqual(m["top3_reviewed_precision"], 0.5)
        self.assertEqual(m["top3_coverage"], 2 / 3)
        self.assertEqual(m["top3_unreviewed"], 1)
        self.assertIsNone(m["top3_precision"])
        self.assertTrue(bench.gate_failures(m, []))

    def test_confidence_is_reported_without_filtering_conditional_findings(self):
        data = report(2, 3, 4)
        candidates = data["summary"]["candidates"]
        candidates[0]["confidence"] = {"level": "high"}
        candidates[1]["confidence"] = {"level": "conditional"}
        row = bench.score(data, [label(2), label(3, "negative"), label(4)], 1)
        m = bench.metrics([row])
        self.assertEqual(m["top3_precision"], 2 / 3)
        self.assertEqual(
            m["top3_by_confidence"],
            {
                "high": {"positive": 1},
                "conditional": {"negative": 1},
                "unspecified": {"positive": 1},
            },
        )

    def test_missing_entry_or_wrong_caller_cannot_borrow_label(self):
        data = report(3)
        del data["summary"]["candidates"][0]["entry"]
        row = bench.score(data, [label()], 1)
        self.assertEqual(row["top3"][0]["expected"], "unreviewed")
        data["summary"]["candidates"][0]["entry"] = {"file": "main.py", "line": 2}
        with self.assertRaisesRegex(ValueError, "absent from expanded paths"):
            bench.score(data, [label()], 1)

    def test_legacy_candidate_selects_first_match_of_all_representative_fields(self):
        data = report(3, 3, 3, 3, 3, 3)
        context = {"source": "application", "entry": "route", "repeated": False}
        candidate = data["summary"]["candidates"][0]
        data["summary"]["candidates"] = [candidate]
        del candidate["entry"]
        candidate.update(category="sleep", context=context)
        rows = data["diagnostics"]
        for line, row in enumerate(rows, 1):
            row.update(category="sleep", context=context)
            row["chain"] = [
                {"file": "main.py", "line": line},
                {"function": "work"},
                {"function": "time.sleep"},
            ]
        rows[0]["terminal_location"] = {**candidate["example"], "column": 25}
        rows[1]["category"] = "other"
        rows[2]["context"] = {**context, "repeated": True}
        rows[3]["chain"][-2]["function"] = "other"
        # Rows 5 and 6 tie. Never favor a reviewed or positive caller.
        reviews = [
            {**label(expected="negative"), "entry": "main.py:5"},
            {**label(), "entry": "main.py:6"},
        ]
        top = bench.score(data, reviews, 1)["top3"][0]
        self.assertEqual((top["entry"], top["expected"]), ("main.py:5", "negative"))
        candidate["category"] = "network-io"
        top = bench.score(data, reviews, 1)["top3"][0]
        self.assertIsNone(top["entry"])
        self.assertEqual(top["expected"], "unreviewed")

    def test_incomplete_scans_are_not_negatives(self):
        for invalid in [
            {"failed_files": ["main.py"]},
            {"policy_failures": ["analysis_warnings"]},
            {"waived": 1},
            {"findings": 1},
            {"analyzed_files": ["other.py"]},
        ]:
            data = report()
            data["coverage"].update(invalid)
            with self.assertRaises(ValueError):
                bench.score(data, [label()], 0)
        m = bench.metrics([{"failure": "timed out"}])
        self.assertEqual(m["failed_projects"], 1)
        self.assertEqual(m["reviews"], 0)
        self.assertIsNone(m["precision"])
        self.assertTrue(bench.gate_failures(m, []))

    def test_regression_requires_matching_review_and_pin(self):
        old = {"pin": PIN, **bench.score(report(3), [label()], 1)}
        previous = {"version": 1, "command": bench.CHECK, "projects": {"demo": old}}
        new = {"pin": PIN, **bench.score(report(), [label()], 0)}
        self.assertEqual(bench.compare({"demo": old}, previous), [])
        regressions = bench.compare({"demo": new}, previous)
        self.assertEqual(regressions[0]["terminal"], "main.py:3")
        self.assertTrue(bench.gate_failures(bench.metrics([old]), regressions))
        for override in [{"reviews": []}, {"pin": {**PIN, "revision": "b" * 40}}]:
            with self.assertRaises(ValueError):
                bench.compare({"demo": {**new, **override}}, previous)

    def test_gate_boundaries_and_missing_baseline(self):
        passing = {"failed_projects": 0, "top3_precision": 0.95, "source_recall": 0.9}
        self.assertEqual(bench.gate_failures(passing, []), [])
        self.assertTrue(bench.gate_failures(passing, None))
        for override in [
            {"source_recall": 0.89},
            {"top3_precision": 0.94},
            {"source_recall": None},
            {"top3_precision": None},
        ]:
            self.assertTrue(bench.gate_failures({**passing, **override}, []))

    def test_cli_gates_on_heldout_and_reports_partial_failure(self):
        corpus = ({"demo": PIN}, {"demo": [label()]})
        with TemporaryDirectory() as tmp, patch(
            "benchmark.corpus", return_value=corpus
        ), patch("benchmark.evaluate") as evaluate:
            out = Path(tmp) / "report.json"
            evaluate.return_value = bench.score(report(3), [label()], 1)
            baseline = Path(tmp) / "baseline.json"
            self.assertEqual(bench.main([sys.executable, "--out", str(baseline)]), 0)
            args = [
                sys.executable,
                "--out",
                str(out),
                "--gate",
                "--baseline",
                str(baseline),
            ]
            self.assertEqual(bench.main(args), 0)
            self.assertEqual(
                json.loads(out.read_bytes())["splits"]["heldout"]["top3_precision"], 1
            )
            evaluate.return_value = bench.score(report(), [label()], 0)
            self.assertEqual(bench.main(args), 1)
            evaluate.side_effect = ValueError("incomplete")
            self.assertEqual(bench.main(args), 2)
            self.assertEqual(
                json.loads(out.read_bytes())["totals"]["failed_projects"], 1
            )


if __name__ == "__main__":
    unittest.main()
