"""Offline tests for the audit runner. No project checkout or Strato binary needed."""

import json
import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import compare


def report(*diagnostics):
    return {
        "coverage": {
            "findings": len(diagnostics),
            "analyzed_files": ["app.py", "tests/test_api.py", "examples/demo.py"],
            "failed_files": [],
            "skipped": {},
            "unresolved_calls": 2,
            "warning_count": 2,
            "policy_failures": ["findings"] if diagnostics else [],
        },
        "warnings": [{"kind": "import"}, {"kind": "syntax"}],
        "exit_code": int(bool(diagnostics)),
        "diagnostics": list(diagnostics),
    }


def finding(entry="app.py", column=3):
    return {
        "chain": [{"file": entry, "line": 2}, {"file": "app.py", "line": 4}],
        "terminal_location": {"file": "app.py", "line": 4, "column": column},
        "intervention_location": {"file": entry, "line": 3, "column": 1},
        "code": "STRATO001",
    }


class AuditTests(unittest.TestCase):
    def test_all_pins_reviewed(self):
        self.assertEqual({r["project"] for r in compare.REVIEWS}, set(compare.PINS))
        for pin in compare.PINS.values():
            self.assertRegex(pin["revision"], "^[a-f0-9]{40}$")
        for review in compare.REVIEWS:
            self.assertIn(review["expected"], {"positive", "negative"})
            self.assertTrue(review["evidence"])

    def test_clean_with_warnings(self):
        metrics, paths, sites, _ = compare.summarize("demo", report(), 0)
        self.assertFalse(paths or sites)
        self.assertEqual(metrics["imports"], 1)
        self.assertEqual(metrics["warnings"], 2)
        self.assertEqual(metrics["unresolved"], 2)
        self.assertEqual(metrics["other"], 0)

    def test_shared_sites_and_duplicates(self):
        test = finding("tests/test_api.py")
        example = finding("examples/demo.py")
        metrics, paths, sites, _ = compare.summarize(
            "demo", report(test, test, example, finding(column=4)), 1
        )
        self.assertEqual((metrics["paths"], metrics["sites"]), (4, 2))
        self.assertEqual(
            (metrics["tests"], metrics["examples"], metrics["other"]), (2, 1, 1)
        )
        _, new_paths, new_sites, _ = compare.summarize("demo", report(test, example), 1)
        diff = compare.changes((paths, sites), (new_paths, new_sites))
        self.assertEqual(len(diff["removed_paths"]), 2)
        self.assertEqual(diff["removed_sites"], ["app.py:4:4"])

    def test_same_totals_with_changed_origins(self):
        reviews = [
            {
                "project": "demo",
                "entry": f"{file}:2",
                "terminal": "app.py:4",
                "expected": label,
            }
            for file, label in [
                ("app.py", "positive"),
                ("tests/test_api.py", "negative"),
            ]
        ]
        with patch.object(compare, "REVIEWS", reviews), TemporaryDirectory() as tmp:
            a, paths, sites, a_reviews = compare.summarize("demo", report(finding()), 1)
            b, other_paths, other_sites, b_reviews = compare.summarize(
                "demo", report(finding("tests/test_api.py")), 1
            )
            a.update(seconds=1, reviews=a_reviews)
            b.update(seconds=1, reviews=b_reviews, project="demo")
            compare.compare(a, b, (paths, sites), (other_paths, other_sites), Path(tmp))
            self.assertEqual(b["delta"]["sites"], 0)
            self.assertEqual(b["delta"]["paths"], 0)
            self.assertEqual(b["delta"]["added_paths"], 1)
            self.assertEqual(len(b["review_regressions"]), 2)

    def test_invalid_coverage_is_not_clean(self):
        data = report()
        data["coverage"]["findings"] = 1
        with self.assertRaises(ValueError):
            compare.summarize("demo", data, 0)
        with self.assertRaisesRegex(ValueError, "Reviewed files missing"):
            compare.summarize("aiomysql", report(), 0)

    def test_failed_scans_have_no_counts(self):
        for code, stdout in [(2, json.dumps(report())), (3, ""), (0, "garbage")]:
            with self.subTest(code=code), TemporaryDirectory() as tmp:

                def fake(*args, code=code, stdout_text=stdout, **kwargs):
                    kwargs["stdout"].write(stdout_text.encode())
                    return subprocess.CompletedProcess(args, code)

                with patch("compare.subprocess.run", fake):
                    row, identities = compare.run("strato", Path(tmp), "demo", tmp, 1)
                self.assertIn("failure", row)
                self.assertNotIn("paths", row)
                self.assertIsNone(identities)


if __name__ == "__main__":
    unittest.main()
