"""Black-box tests for the optional runtime probe and local reporter."""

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


class RuntimeTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.env = dict(os.environ, PYTHONPATH=str(PACKAGE_ROOT))

    def cli(self, *args, status=0):
        result = subprocess.run(
            [sys.executable, "-m", "strato.runtime", *args],
            check=False,
            cwd=self.root,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=15,
        )
        self.assertEqual(result.returncode, status, result.stderr)
        self.assertNotIn("Traceback", result.stderr)
        return result

    def script(self, code):
        (self.root / "app.py").write_text(
            textwrap.dedent(code).lstrip(), encoding="utf-8"
        )

    def test_filesystem_observes_outer_operation_and_errors(self):
        self.script("""
            import asyncio, io, os
            from pathlib import Path
            p = Path("private-file")
            async def run():
                p.write_text("private text")
                assert p.read_bytes() == b"private text"
                assert p.exists() and os.path.isfile(p)
                assert os.stat(p).st_size
                try:
                    os.stat("missing")
                except OSError:
                    pass
                with open(p, "rb") as f:
                    f.read()
                io.BytesIO(b"buffer").read()
                await asyncio.get_running_loop().run_in_executor(None, p.read_bytes)
            asyncio.run(run())
        """)
        self.cli("record", "--", sys.executable, "app.py")
        raw = (self.root / "strato-runtime.json").read_text()
        self.assertNotIn("private", raw)
        observed = json.loads(raw)["observations"]
        self.assertEqual(
            [(r["line"], r["operation"], r["calls"]) for r in observed if r["file"]],
            [
                (5, "pathlib.Path.write_text", 1),
                (6, "pathlib.Path.read_bytes", 1),
                (7, "os.path.isfile", 1),
                (7, "pathlib.Path.exists", 1),
                (8, "os.stat", 1),
                (10, "os.stat", 1),
                (13, "builtins.open", 1),
                (14, "_io.BufferedReader.read", 1),
            ],
        )
        # The low-level open and stream operations within pathlib stay nested.
        self.assertFalse(
            any(
                not row["file"] and row["operation"] == "builtins.open"
                for row in observed
            )
        )

    def test_sqlite_lazy_import_exceptions_and_static_join(self):
        self.script("""
            import asyncio
            async def main():
                import sqlite3
                db = sqlite3.connect(":memory:")
                try:
                    db.execute("invalid private-sql")
                except sqlite3.Error:
                    pass
                c = db.cursor()
                assert c.execute("select ?", ("private-value",)).fetchone()
                db.commit()
                db.close()
            asyncio.run(main())
        """)
        self.cli("record", "--", sys.executable, "app.py")
        data = (self.root / "strato-runtime.json").read_text()
        self.assertNotIn("private", data)
        operations = {
            (4, "sqlite3.connect"),
            (6, "sqlite3.Connection.execute"),
            (10, "sqlite3.Cursor.execute"),
            (10, "sqlite3.Cursor.fetchone"),
            (11, "sqlite3.Connection.commit"),
        }
        (self.root / "check.json").write_text(
            json.dumps(
                {
                    "version": "1.1",
                    "diagnostics": [
                        {
                            "terminal_location": {
                                "file": "app.py",
                                "line": line,
                                "column": 5,
                            },
                            "chain": [{"function": "main"}, {"function": op}],
                        }
                        for line, op in operations
                    ],
                }
            )
        )
        sites = json.loads(
            self.cli("report", "--check", "check.json", "--output", "json").stdout
        )["sites"]
        self.assertEqual(
            {(r["line"], r["operation"]) for r in sites if r["file"]}, operations
        )
        for row in sites:
            if row["file"]:
                self.assertEqual(row["match"], "site")
                self.assertEqual(row["static_callers"], ["main"])
                self.assertEqual(row["calls"], 1)

    def test_http_loopback_and_nested_requests(self):
        self.script("""
            import asyncio, http.client, http.server, threading, urllib.request
            class Handler(http.server.BaseHTTPRequestHandler):
                def do_GET(self):
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(b"response")
                def log_message(self, *args):
                    pass
            class Client:
                def request(self):
                    pass
            async def run(port):
                Client().request()
                client = http.client.HTTPConnection("127.0.0.1", port, timeout=3)
                client.request("GET", "/private")
                response = client.getresponse()
                assert response.read() == b"response"
                client.close()
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/private", timeout=3) as r:
                    assert r.status == 200
            urllib.request.install_opener(urllib.request.build_opener(urllib.request.ProxyHandler({})))
            with http.server.HTTPServer(("127.0.0.1", 0), Handler) as server:
                threading.Thread(target=server.serve_forever, daemon=True).start()
                try:
                    asyncio.run(run(server.server_port))
                finally:
                    server.shutdown()
        """)
        self.cli("record", "--", sys.executable, "app.py")
        raw = (self.root / "strato-runtime.json").read_text()
        self.assertNotIn("private", raw)
        self.assertNotIn("127.0.0.1", raw)
        self.assertEqual(
            [
                (r["line"], r["operation"])
                for r in json.loads(raw)["observations"]
                if r["operation"].startswith(("http.", "urllib."))
            ],
            [
                (15, "http.client.HTTPConnection.request"),
                (16, "http.client.HTTPConnection.getresponse"),
                (17, "http.client.HTTPResponse.read"),
                (19, "urllib.request.urlopen"),
            ],
        )

    def test_loop_timing_excludes_offloaded_and_sync_calls(self):
        self.script("""
            import asyncio, time
            def helper():
                time.sleep(.04)
            async def run():
                helper()
                helper()
                await asyncio.get_running_loop().run_in_executor(None, helper)
                await asyncio.sleep(.04)
            helper()
            asyncio.run(run())
            helper()
        """)
        self.cli("record", "--", sys.executable, "app.py")
        result = json.loads(self.cli("report", "--output", "json").stdout)
        self.assertEqual(result["profiled_runs"], result["loop_runs"])
        self.assertGreater(result["timer_lag"]["ticks"], 0)
        self.assertGreater(result["timer_lag"]["max_ms"], 10)
        (site,) = result["sites"]
        self.assertEqual(
            (site["file"], site["line"], site["operation"]), ("app.py", 3, "time.sleep")
        )
        self.assertEqual((site["calls"], site["over_threshold"]), (2, 2))
        self.assertGreaterEqual(site["total_ms"], 70)

    def test_command_and_startup_environment_preserved(self):
        custom = self.root / "startup"
        custom.mkdir()
        (custom / "sitecustomize.py").write_text(
            "import os; os.environ['CUSTOM'] = 'ok'\n"
        )
        self.env["PYTHONPATH"] += os.pathsep + str(custom)
        self.script("""
            import asyncio, os, sys, time
            print(sys.argv[1:], os.environ["CUSTOM"])
            print(os.environ["PYTHONPATH"], file=sys.stderr)
            async def run():
                open(sys.argv[1], 'w').close()
                time.sleep(.01)
            asyncio.run(run())
            sys.exit(17)
        """)
        result = self.cli(
            "record",
            "--threshold-ms",
            "10000",
            "--output",
            "local.json",
            "--",
            sys.executable,
            "-m",
            "app",
            "private filename",
            "--output",
            status=17,
        )
        self.assertIn("['private filename', '--output'] ok", result.stdout)
        self.assertEqual(result.stderr.strip(), self.env["PYTHONPATH"])
        recording = (self.root / "local.json").read_text(encoding="utf-8")
        self.assertNotIn("private filename", recording)
        self.assertNotIn(str(self.root), recording)
        report = self.cli("report", "local.json").stdout
        self.assertIn("builtins.open", report)
        self.assertIn("time.sleep", report)
        self.assertTrue(
            all(
                site["over_threshold"] == 0
                for site in json.loads(recording)["observations"]
            )
        )

    def test_existing_profiler_is_preserved(self):
        self.script("""
            import asyncio, sys, time
            def profile(*args): pass
            sys.setprofile(profile)
            async def run():
                assert sys.getprofile() is profile
                time.sleep(.01)
            asyncio.run(run())
            assert sys.getprofile() is profile
            sys.setprofile(None)
        """)
        self.cli("record", "--", sys.executable, "app.py")
        report = json.loads(self.cli("report", "--output", "json").stdout)
        self.assertGreater(report["loop_runs"], 0)
        self.assertEqual(report["profiled_runs"], 0)
        self.assertEqual(report["sites"], [])

    def test_timer_lag_alone_does_not_create_a_blocking_site(self):
        self.script("""
            import asyncio, time
            async def run():
                end = time.monotonic() + .06
                while time.monotonic() < end:
                    pass
                await asyncio.sleep(.02)
            asyncio.run(run())
        """)
        self.cli("record", "--", sys.executable, "app.py")
        report = json.loads(self.cli("report", "--output", "json").stdout)
        self.assertGreater(report["timer_lag"]["over_threshold"], 0)
        self.assertEqual(report["sites"], [])

    def test_external_paths_are_aggregated_and_hidden(self):
        (self.root / "project").mkdir()
        self.script("""
            import asyncio, time
            async def run():
                time.sleep(0)
                time.sleep(0)
            asyncio.run(run())
        """)
        self.cli("record", "--root", "project", "--", sys.executable, "app.py")
        recording = (self.root / "strato-runtime.json").read_text(encoding="utf-8")
        self.assertNotIn("app.py", recording)
        (site,) = json.loads(recording)["observations"]
        self.assertIsNone(site["file"])
        self.assertIsNone(site["line"])
        self.assertEqual(site["calls"], 2)

    def test_static_join_requires_unique_site_and_operation(self):
        self.script("""
            import asyncio, time
            async def main():
                time.sleep(.01)
                time.sleep(0); time.sleep(0)
            asyncio.run(main())
        """)
        self.cli("record", "--", sys.executable, "app.py")

        def diagnostic(caller, line, column=5, target="time.sleep"):
            return {
                "terminal_location": {"file": "app.py", "line": line, "column": column},
                "chain": [{"function": caller}, {"function": target}],
            }

        check = {
            "version": "1.1",
            "diagnostics": [
                diagnostic("second", 3),
                diagnostic("first", 3),
                diagnostic("other", 3, 18, "builtins.open"),
                diagnostic("left", 4),
                diagnostic("right", 4, 20),
            ],
        }
        (self.root / "check.json").write_text(json.dumps(check))
        output = self.cli("report", "--check", "check.json", "--output", "json").stdout
        rows = json.loads(output)["sites"]
        by_status = {row["match"]: row for row in rows}
        self.assertEqual(by_status["site"]["static_callers"], ["first", "second"])
        self.assertEqual(by_status["site"]["calls"], 1)
        self.assertEqual(by_status["ambiguous"]["static_callers"], [])
        self.assertEqual(by_status["ambiguous"]["calls"], 2)
        self.assertEqual(sum(row["match"] == "unobserved" for row in rows), 3)
        self.assertEqual(
            output,
            self.cli("report", "--check", "check.json", "--output", "json").stdout,
        )

    def test_missing_probe_does_not_retry_command_or_publish_stale_data(self):
        self.script("open('count', 'a').write('x')")
        run = self.cli("record", "--", sys.executable, "-S", "app.py", status=2)
        self.assertIn("no recording", run.stderr)
        self.assertEqual((self.root / "count").read_text(), "x")
        self.assertFalse((self.root / "strato-runtime.json").exists())

    def test_stress_injects_at_project_calls_only_and_reports_the_sites(self):
        self.script("""
            import asyncio, glob, os, pathlib, time
            def load():
                with open(__file__, 'rb') as source:
                    assert source.read()
                assert os.path.exists(__file__)
                assert glob.glob('*.py') == ['app.py']
                assert pathlib.Path(__file__).read_text()
            async def main():
                load()
                time.sleep(0)
                await asyncio.get_running_loop().run_in_executor(None, load)
            load()
            asyncio.run(main())
            load()
        """)
        result = self.cli(
            "stress",
            "--filesystem-delay",
            "5ms",
            "--max-lag-ms",
            "2",
            "--",
            sys.executable,
            "app.py",
            status=1,
        )
        self.assertIn("lag budget", result.stderr)
        self.assertFalse((self.root / "strato-runtime.json").exists())
        report = json.loads(
            self.cli("report", "strato-stress.json", "--output", "json").stdout
        )
        self.assertEqual(report["stress"]["injections"], 4)
        self.assertEqual(report["stress"]["filesystem_delay_ms"], 5)
        self.assertGreater(report["timer_lag"]["max_ms"], 10)
        self.assertEqual(
            {row["operation"] for row in report["sites"]},
            {"builtins.open", "os.path.exists", "glob.glob", "pathlib.Path.read_text"},
        )
        for row in report["sites"]:
            self.assertEqual(row["file"], "app.py")
            self.assertEqual(row["calls"], 1)
            self.assertGreaterEqual(row["total_ms"], 4)
        text = self.cli("report", "strato-stress.json").stdout
        self.assertIn("Timings include injected delays", text)
        self.assertIn("1 ms interval", text)

    def test_record_only_operations_never_receive_stress_delays(self):
        self.script("""
            import asyncio, sqlite3
            async def run(db, stream):
                db.execute("select 1").fetchone()
                stream.read()
            db = sqlite3.connect(":memory:")
            with open(__file__) as stream:
                asyncio.run(run(db, stream))
            db.close()
        """)
        self.cli("stress", "--filesystem-delay", "5", "--", sys.executable, "app.py")
        data = json.loads((self.root / "strato-stress.json").read_text())
        self.assertEqual(data["stress"]["injections"], 0)
        self.assertEqual(data["observations"], [])

    def test_stress_no_injections_is_explicit(self):
        (self.root / "project").mkdir()
        self.script("""
            import asyncio
            async def run():
                open(__file__).close()
                await asyncio.sleep(.01)
            asyncio.run(run())
        """)
        result = self.cli(
            "stress",
            "--root",
            "project",
            "--filesystem-delay",
            "10",
            "--max-lag-ms",
            "10000",
            "--output",
            "test.json",
            "--",
            sys.executable,
            "app.py",
        )
        self.assertIn("no delays injected", result.stderr)
        data = json.loads((self.root / "test.json").read_text())
        self.assertEqual(data["stress"]["injections"], 0)
        self.assertEqual(data["observations"], [])

    def test_stress_counts_a_deadline_missed_when_loop_stops_immediately(self):
        self.script("""
            import asyncio
            loop = asyncio.new_event_loop()
            def stop():
                loop.stop()
                open(__file__).close()
            loop.call_soon(stop)
            loop.run_forever()
            loop.close()
        """)
        self.cli(
            "stress",
            "--filesystem-delay",
            "20",
            "--max-lag-ms",
            "5",
            "--",
            sys.executable,
            "app.py",
            status=1,
        )
        data = json.loads((self.root / "strato-stress.json").read_text())
        self.assertEqual(data["timer_lag"]["ticks"], 1)
        self.assertGreater(data["timer_lag"]["max_ms"], 10)

    def test_stress_rejects_missing_loop_and_interrupted_profiler(self):
        for script in (
            "pass",
            """
            import asyncio, sys
            async def run():
                sys.setprofile(None)
                open(__file__).close()
            asyncio.run(run())
        """,
        ):
            self.script(script)
            result = self.cli(
                "stress",
                "--filesystem-delay",
                "1",
                "--",
                sys.executable,
                "app.py",
                status=2,
            )
            self.assertIn("incomplete loop profiling", result.stderr)

    def test_stress_preserves_the_command_status_and_failed_operations(self):
        self.script("""
            import asyncio, os, sys
            async def run():
                try:
                    os.stat('does-not-exist')
                except FileNotFoundError:
                    return 17
            sys.exit(asyncio.run(run()))
        """)
        self.cli(
            "stress",
            "--filesystem-delay",
            "15",
            "--max-lag-ms",
            "1",
            "--",
            sys.executable,
            "app.py",
            status=17,
        )
        data = json.loads((self.root / "strato-stress.json").read_text())
        self.assertEqual(data["stress"]["injections"], 1)
        self.assertEqual(data["observations"][0]["operation"], "os.stat")
        self.assertNotIn("does-not-exist", str(data))

    def test_invalid_stress_parameters_never_execute_the_workload(self):
        self.script("open('ran', 'w').close()")
        for args in (
            [],
            ["--filesystem-delay", "0"],
            ["--filesystem-delay", "1001ms"],
            ["--filesystem-delay", "nan"],
            ["--filesystem-delay", "1", "--max-lag-ms", "inf"],
            ["--filesystem-delay", "1", "--max-lag-ms", "0"],
        ):
            self.cli("stress", *args, "--", sys.executable, "app.py", status=2)
        self.assertFalse((self.root / "ran").exists())

    def test_invalid_inputs(self):
        self.cli(
            "record", "--threshold-ms", "nan", "--", sys.executable, "-V", status=2
        )
        self.cli("record", "--", status=2)
        for data in ("invalid", "{}", '{"version":"1.0"}'):
            (self.root / "bad.json").write_text(data)
            self.cli("report", "bad.json", status=2)


if __name__ == "__main__":
    unittest.main()
