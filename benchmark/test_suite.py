"""Offline tests for the benchmark harness, independent of analyzer fixtures."""

from __future__ import annotations

import hashlib
import io
import json
import sys
import tempfile
import unittest
import zipfile
from contextlib import ExitStack, redirect_stdout
from pathlib import Path
from unittest.mock import patch

import run
import workloads


class Projects(unittest.TestCase):
    def test_repeatable_inputs_and_effective_edits(self):
        for name in workloads.CONTROLLED:
            with self.subTest(name=name):
                project = workloads.make_project(name)
                self.assertEqual(
                    run.inventory(project), run.inventory(workloads.make_project(name))
                )
                self.assertNotEqual(project.files[project.edit], project.replacement)
                for key, source in project.files.items():
                    compile(source, key, "exec")
                compile(project.replacement, project.edit, "exec")


class Wheels(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        directory = stack.enter_context(tempfile.TemporaryDirectory())
        root = Path(directory)
        stack.enter_context(patch.object(workloads, "HERE", root))
        self.path = root / ".wheels/example.whl"
        self.pin = {"url": "https://files.pythonhosted.org/example.whl"}
        stack.enter_context(patch.dict(workloads.PACKAGES, example=self.pin))

    def wheel(self, source):
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w") as archive:
            archive.writestr(source, b"raise RuntimeError")
            archive.writestr("setup.bin", b"ignore")
        self.pin["sha256"] = hashlib.sha256(data.getvalue()).hexdigest()
        data.seek(0)
        return data

    def test_fetch_is_opt_in_and_only_sources_are_staged(self):
        with self.assertRaisesRegex(ValueError, "--fetch"):
            workloads.wheel_sources("example", False)
        with patch("urllib.request.urlopen", return_value=self.wheel("client.py")):
            sources = workloads.wheel_sources("example", True)
        self.assertEqual(sources, {"client.py": b"raise RuntimeError"})
        self.assertEqual(workloads.wheel_sources("example", False), sources)

    def test_reject_unsafe_paths_and_corrupt_cache(self):
        self.path.parent.mkdir()
        self.path.write_bytes(self.wheel("../outside.py").read())
        with self.assertRaisesRegex(ValueError, "unsafe"):
            workloads.wheel_sources("example", False)
        self.path.write_bytes(b"truncated")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            workloads.wheel_sources("example", True)


class Measurements(unittest.TestCase):
    def setUp(self):
        self.project = workloads.Project({"app.py": b"v = 1"}, "app.py", b"v = 2")
        self.calls = []

    def scan(self, command, root):
        cache = root / ".strato_cache"
        source = (root / "app.py").read_bytes()
        self.calls.append(("--no-cache" in command, cache.exists(), source))
        if "--no-cache" not in command:
            cache.mkdir(exist_ok=True)
            (cache / "manifest.bin").write_bytes(source)
            (cache / "syntax.bin").write_bytes(source)
        report = {
            "exit_code": 0,
            "diagnostics": [],
            "summary": {"paths": 0},
            "scan": {"strato_version": "test"},
            "value": source.decode(),
            "coverage": {
                "source_files": 1,
                "failed_files": [],
                "analyzed_files": ["app.py"],
                "stub_files": [],
                "findings": 0,
                "warning_count": 0,
                "unresolved_calls": 0,
            },
        }
        return report, len(self.calls), 100 + len(self.calls)

    def test_rounds_reset_cache_pair_edits_and_discard_warmup(self):
        with patch.object(run, "invoke", self.scan):
            result = run.benchmark(Path("test"), "tiny", self.project, 1, 2)
        original, edited = b"v = 1", b"v = 2"
        controls = [(True, False, original), (True, False, edited)]
        cached = [(False, False, original), (False, True, original), (False, True, edited)]
        self.assertEqual(self.calls, controls + cached + cached + controls + controls + cached)
        fresh = result["measurements"]["fresh"]
        self.assertEqual(fresh["ms"], [6, 13])
        self.assertEqual(fresh["median_ms"], 9.5)
        self.assertEqual(fresh["peak_kib"], 113)
        with redirect_stdout(io.StringIO()) as out:
            run.display("tiny", result, result)
        self.assertIn("+0.0%", out.getvalue())
        previous = {**result, "inputs": {"sha256": "changed"}}
        with self.assertRaisesRegex(ValueError, "inputs changed"):
            run.display("tiny", result, previous)

    def test_default_runs_use_new_roots_and_reject_disk_writes(self):
        roots = set()

        def defaults(command, root):
            roots.add(root)
            self.assertNotIn("cache_enabled", (root / "pyproject.toml").read_text())
            return self.scan([*command, "--no-cache"], root)

        with patch.object(run, "invoke", defaults):
            result = run.benchmark(Path("test"), "tiny", self.project, 0, 2, True)
        self.assertEqual(len(roots), 2)
        self.assertNotEqual(result["inputs"], run.inventory(self.project))
        with patch.object(run, "invoke", self.scan), self.assertRaisesRegex(ValueError, "unexpectedly"):
            run.benchmark(Path("test"), "tiny", self.project, 0, 1, True)

    def test_reject_stale_report(self):
        def stale(command, root):
            report, ms, rss = self.scan(command, root)
            if "--no-cache" not in command:
                report["value"] = "v = 1"
            return report, ms, rss

        with patch.object(run, "invoke", stale), self.assertRaisesRegex(ValueError, "differs"):
            run.benchmark(Path("test"), "tiny", self.project, 0, 1)

    def test_reject_partial_coverage(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "app.py").write_bytes(b"v = 1")
            report, _, _ = self.scan(["--no-cache"], root)
        report["coverage"]["analyzed_files"] = []
        with self.assertRaisesRegex(ValueError, "incomplete"):
            run.validate("tiny", self.project, report)

    def test_missing_cache_invalidates_the_measurement(self):
        with tempfile.TemporaryDirectory() as directory, self.assertRaisesRegex(
            ValueError, "did not populate"
        ):
            list(run.round_commands(self.project, Path(directory), 0))

    def test_targets_are_strict_and_changed_reports_withhold_deltas(self):
        with patch.object(run, "invoke", self.scan):
            result = run.benchmark(Path("test"), "tiny", self.project, 0, 1)
        result["measurements"]["edited"]["median_ms"] = 1000
        with redirect_stdout(io.StringIO()) as out:
            run.display("shared-500", result, {**result, "reports": {}})
        self.assertIn("missed edited", out.getvalue())
        self.assertIn("deltas withheld", out.getvalue())

    def test_cli_status_and_report_must_agree(self):
        for status, reported in ((0, 0), (1, 1), (1, 0), (2, 2), (3, 3)):
            with self.subTest(status=status, reported=reported):
                payload = json.dumps({"version": "2.0", "exit_code": reported})
                command = [sys.executable, "-c", f"print({payload!r}); exit({status})"]
                if status == reported and status in (0, 1):
                    report, ms, rss = run.invoke(command, Path.cwd())
                    self.assertEqual(report["exit_code"], status)
                    self.assertGreater(ms, 0)
                    self.assertGreater(rss, 0)
                else:
                    with self.assertRaises(ValueError):
                        run.invoke(command, Path.cwd())
