"""Offline tests for the benchmark harness, independent of analyzer fixtures."""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import sys
import tempfile
import unittest
import zipfile
from contextlib import ExitStack, redirect_stderr, redirect_stdout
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
            workloads.archive_sources("example", False)
        with patch("urllib.request.urlopen", return_value=self.wheel("client.py")):
            sources = workloads.archive_sources("example", True)
        self.assertEqual(sources, {"client.py": b"raise RuntimeError"})
        self.assertEqual(workloads.archive_sources("example", False), sources)

    def test_reject_unsafe_paths_and_corrupt_cache(self):
        self.path.parent.mkdir()
        self.path.write_bytes(self.wheel("../outside.py").read())
        with self.assertRaisesRegex(ValueError, "unsafe"):
            workloads.archive_sources("example", False)
        self.path.write_bytes(b"truncated")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            workloads.archive_sources("example", True)

    def test_application_archive_and_inline_edit(self):
        self.pin.update(
            prefix="repo-sha/app/", edit="app/api.py", insert_before="    await fetch()"
        )
        self.path.parent.mkdir()
        with zipfile.ZipFile(self.path, "w") as archive:
            archive.writestr("repo-sha/app/api.py", "async def serve():\n    await fetch()\n")
            archive.writestr("repo-sha/tests/test.py", "raise RuntimeError")
        self.pin["sha256"] = hashlib.sha256(self.path.read_bytes()).hexdigest()
        with patch.object(workloads, "APPLICATIONS", ("example",)):
            project = workloads.make_project("example")
            self.assertEqual(list(project.files), ["app/api.py"])
            self.assertNotIn(b"open(", project.files[project.edit])
            self.assertIn(b'    with open("debug.log"', project.replacement)
            self.assertIn(b"    await fetch()", project.replacement)
            compile(project.replacement, project.edit, "exec")
            self.pin["insert_before"] = "    await missing()"
            with self.assertRaisesRegex(ValueError, "unique edit site"):
                workloads.make_project("example")

    def test_platform_root_preserves_package_and_filters_non_runtime_files(self):
        self.pin.update(
            prefix="repo-sha/server/", include=["platform", "other/helpers"]
        )
        self.path.parent.mkdir()
        with zipfile.ZipFile(self.path, "w") as archive:
            for key in (
                "platform/main.py",
                "other/helpers/client.pyi",
                "platforms/main.py",
                "platform/tests/check.py",
                "platform/migrations/initial.py",
                "platform/test_entry.py",
                "platform/example_test.py",
                "other/tools.py",
            ):
                archive.writestr(self.pin["prefix"] + key, "pass")
            archive.writestr("repo-sha/other/main.py", "pass")
        self.pin["sha256"] = hashlib.sha256(self.path.read_bytes()).hexdigest()
        self.assertEqual(
            workloads.archive_sources("example", False),
            {"platform/main.py": b"pass", "other/helpers/client.pyi": b"pass"},
        )

    def test_bad_download_does_not_poison_cache(self):
        download = self.wheel("main.py")
        self.pin.update(sha256="0" * 64)
        with patch(
            "urllib.request.urlopen", return_value=download
        ), self.assertRaisesRegex(ValueError, "SHA-256"):
            workloads.archive_sources("example", True)
        self.assertFalse(self.path.exists())

    def test_every_suite_is_included_once(self):
        suites = workloads.SUITES
        names = suites["all"]
        self.assertEqual(
            set(suites["saas"]),
            {"agenta", "autogpt", "jamaibase", "onyx", "polar", "posthog", "skyvern"},
        )
        self.assertLessEqual(set(suites["saas"]), set(suites["applications"]))
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(
            set(names),
            set().union(
                suites["controlled"],
                suites["reference"],
                suites["applications"],
                suites["packages"],
            ),
        )
        self.assertTrue(
            {"flower", "jupyter-server", "jupyterhub", "streamlit", "tracecat"}
            <= set(suites["applications"])
        )
        self.assertFalse(set(suites["applications"]) & set(suites["packages"]))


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
        self.assertEqual(len(roots), 4)
        self.assertTrue(all(not root.exists() for root in roots))
        self.assertNotEqual(result["inputs"], run.inventory(self.project))
        with patch.object(run, "invoke", self.scan), self.assertRaisesRegex(
            ValueError, "unexpectedly"
        ):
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
        with self.assertRaisesRegex(ValueError, "did not populate"):
            list(run.round_commands(self.project, run.CONFIG, 0))

    def test_changed_reports_withhold_deltas(self):
        with patch.object(run, "invoke", self.scan):
            result = run.benchmark(Path("test"), "tiny", self.project, 0, 1)
        result["measurements"]["edited"]["median_ms"] = 1000
        with redirect_stdout(io.StringIO()) as out:
            slow = run.display("shared-500", result, {**result, "reports": {}})
        self.assertEqual(slow, [])
        self.assertNotIn("met targets", out.getvalue())
        self.assertIn("deltas withheld", out.getvalue())

    def test_thresholds_are_strict_and_must_both_be_exceeded(self):
        for before, after, expected in [
            (100, 115, False),
            (100, 115.001, True),
            (20, 30, False),
            (20, 30.001, True),
            (2, 4, False),
            (1000, 1100, False),
            (100, 50, False),
            (100.2, 115.23, False),
        ]:
            with self.subTest(before=before, after=after):
                self.assertEqual(run.regressed(before, after), expected)

    def sample(self, *slow):
        with patch.object(run, "invoke", self.scan):
            case = run.benchmark(Path("test"), "tiny", self.project, 0, 1)
        for phase in run.PHASES:
            case["measurements"][phase]["median_ms"] = 120 if phase in slow else 100
        return case

    def test_every_phase_including_controls_is_checked_separately(self):
        base = self.sample()
        with redirect_stdout(io.StringIO()):
            for phase in run.PHASES:
                self.assertEqual(run.display("app", self.sample(phase), base), [phase])
            self.assertEqual(run.display("app", self.sample(), base), [])

    def test_compare_binary_confirms_only_the_same_phase_in_reverse_order(self):
        results = [
            self.sample(),
            self.sample("unchanged", "edited"),
            self.sample("edited", "fresh"),
            self.sample(),
        ]
        argv = [
            "run",
            "--compare-binary",
            sys.executable,
            "--case",
            "recursive",
            "--binary",
            "other",
            "--samples",
            "3",
        ]
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            run, "benchmark", side_effect=results
        ) as measure, patch.object(
            run, "metadata", return_value={"cache_mode": "explicit"}
        ), redirect_stdout(io.StringIO()) as out, redirect_stderr(io.StringIO()):
            path = Path(tmp) / "result.json"
            summary = Path(tmp) / "summary.md"
            with patch.dict(os.environ, GITHUB_STEP_SUMMARY=str(summary)), patch.object(
                sys, "argv", argv + ["--output", str(path)]
            ), self.assertRaises(SystemExit) as error:
                run.main()
            self.assertEqual(error.exception.code, 1)
            case = json.loads(path.read_text())["cases"]["recursive"]
            self.assertEqual(case["regressions"], ["edited"])
            self.assertIn("confirmation", case)
            self.assertIn("**Regression** edited", summary.read_text())
            self.assertIn("120.0 (+20.0%)", summary.read_text())
            self.assertIn("::error::Performance regression: recursive edited", out.getvalue())
            base, head = Path(sys.executable).resolve(), Path("other").resolve()
            self.assertEqual(
                [(c.args[0], c.args[4]) for c in measure.call_args_list],
                [(base, 3), (head, 3), (head, 5), (base, 5)],
            )

    def test_platform_summary_keeps_edit_control_and_peak(self):
        case = self.sample()
        case.update(baseline=self.sample(), comparable=True, regressions=[])
        case["reports"]["edited"]["paths"] = 900
        case["measurements"]["edited-no-cache"]["median_ms"] = 450
        case["measurements"]["fresh"]["peak_kib"] = 2048
        result = {"metadata": {"cache_mode": "default"}, "cases": {"polar": case}}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "summary.md"
            run.write_summary(path, result)
            self.assertIn("polar | 0 → 900 | 100.0 | 450.0 | 2.0", path.read_text())

    def test_summary_distinguishes_uncomparable_reports_from_a_pass(self):
        case = self.sample()
        case.update(baseline=self.sample(), comparable=False, regressions=[])
        result = {"metadata": {"cache_mode": "default"}, "cases": {"app": case}}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "summary.md"
            run.write_summary(path, result)
            self.assertIn("Reports differ", path.read_text())
            self.assertNotIn("%", path.read_text())
            self.assertNotIn("Passed", path.read_text())

    def test_transient_slowdown_clears_but_unstable_reports_fail(self):
        args = argparse.Namespace(
            binary=Path("head"), compare_binary=Path("base"), samples=3, warmups=1, defaults=True
        )
        for changed in (False, True):
            repeat = self.sample()
            if changed:
                repeat["reports"] = {}
            cases = [self.sample(), self.sample("edited"), repeat, self.sample()]
            with patch.object(run, "benchmark", side_effect=cases), redirect_stdout(io.StringIO()):
                if changed:
                    with self.assertRaisesRegex(ValueError, "during confirmation"):
                        run.measure_case(args, "app", self.project, None)
                else:
                    _, failures = run.measure_case(args, "app", self.project, None)
                    self.assertEqual(failures, [])

    def test_saved_comparison_finishes_all_cases_and_writes_result_on_failure(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(run, "metadata", return_value={}):
            before = Path(tmp) / "before.json"
            after = Path(tmp) / "after.json"
            before.write_text(
                json.dumps({"cases": {"service": self.sample(), "offload": self.sample()}})
            )
            argv = [
                "run",
                "--compare",
                str(before),
                "--output",
                str(after),
                "--case",
                "service",
                "--case",
                "offload",
            ]
            with patch.object(sys, "argv", argv), patch.object(
                run, "benchmark", side_effect=[self.sample("fresh"), self.sample()]
            ), redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()), self.assertRaises(
                SystemExit
            ) as error:
                run.main()
            self.assertEqual(error.exception.code, 1)
            cases = json.loads(after.read_text())["cases"]
            self.assertEqual(cases["service"]["regressions"], ["fresh"])
            self.assertEqual(cases["offload"]["regressions"], [])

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
