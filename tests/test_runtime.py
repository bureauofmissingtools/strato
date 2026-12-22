"""Black-box tests for the optional runtime probe."""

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

    def recording(self):
        return json.loads(
            (self.root / "strato-runtime.json").read_text(encoding="utf-8")
        )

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

    def test_sqlite_lazy_import_and_exceptions(self):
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
        sites = json.loads(data)["observations"]
        self.assertEqual(
            {(r["line"], r["operation"]) for r in sites if r["file"]}, operations
        )
        for row in sites:
            if row["file"]:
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
        result = self.recording()
        self.assertEqual(result["profiled_runs"], result["loop_runs"])
        self.assertGreater(result["timer_lag"]["ticks"], 0)
        self.assertGreater(result["timer_lag"]["max_ms"], 10)
        (site,) = result["observations"]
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
        self.assertIn("builtins.open", recording)
        self.assertIn("time.sleep", recording)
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
        report = self.recording()
        self.assertGreater(report["loop_runs"], 0)
        self.assertEqual(report["profiled_runs"], 0)
        self.assertEqual(report["observations"], [])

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
        report = self.recording()
        self.assertGreater(report["timer_lag"]["over_threshold"], 0)
        self.assertEqual(report["observations"], [])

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

    @unittest.skipUnless(hasattr(os, "fork"), "requires fork")
    def test_worker_loops_aggregate_without_duplicate_parent_or_earlier_runs(self):
        self.script("""
            import asyncio, multiprocessing, time
            async def run():
                time.sleep(.03)
                await asyncio.sleep(.02)
            def worker(count):
                for _ in range(count):
                    asyncio.run(run())
            worker(1)
            context = multiprocessing.get_context("fork")
            workers = [context.Process(target=worker, args=(n,)) for n in (2, 3)]
            for process in workers:
                process.start()
            for process in workers:
                process.join()
                assert process.exitcode == 0
        """)
        result = self.cli("record", "--", sys.executable, "app.py")
        self.assertIn("time.sleep  6 calls", result.stderr)
        data = self.recording()
        self.assertGreaterEqual(data["loop_runs"], 6)
        self.assertEqual(data["profiled_runs"], data["loop_runs"])
        self.assertGreaterEqual(data["timer_lag"]["ticks"], 6)
        self.assertGreaterEqual(data["timer_lag"]["over_threshold"], 6)
        self.assertGreaterEqual(data["timer_lag"]["max_ms"], 10)
        (site,) = data["observations"]
        self.assertEqual((site["calls"], site["over_threshold"]), (6, 6))
        self.assertGreaterEqual(site["total_ms"], 170)
        self.assertLess(site["max_ms"], site["total_ms"])

    @unittest.skipUnless(hasattr(os, "fork"), "requires fork")
    def test_fork_from_profiled_loop_resets_profiler_and_saves_before_os_exit(self):
        self.script("""
            import asyncio, os, time
            async def worker():
                time.sleep(.02)
            async def parent():
                time.sleep(.01)
                pid = os.fork()
                if pid == 0:
                    asyncio.run(worker())
                    os._exit(0)
                assert os.waitpid(pid, 0)[1] == 0
                time.sleep(.01)
            asyncio.run(parent())
        """)
        self.cli("record", "--", sys.executable, "app.py")
        data = self.recording()
        self.assertEqual(data["profiled_runs"], data["loop_runs"])
        self.assertEqual(
            [
                (row["line"], row["calls"])
                for row in data["observations"]
                if row["file"]
            ],
            [(3, 1), (5, 1), (11, 1)],
        )

    @unittest.skipUnless(hasattr(os, "fork"), "requires fork")
    def test_worker_only_run_does_not_claim_missing_loop(self):
        self.script("""
            import asyncio, os, time
            async def worker():
                time.sleep(.01)
            pid = os.fork()
            if pid == 0:
                asyncio.run(worker())
                os._exit(0)
            assert os.waitpid(pid, 0)[1] == 0
        """)
        result = self.cli("record", "--", sys.executable, "app.py")
        self.assertNotIn("No asyncio loop was profiled", result.stderr)
        self.assertIn("app.py:3 time.sleep", result.stderr)
        (site,) = self.recording()["observations"]
        self.assertEqual(site["calls"], 1)

    def test_profiler_replaced_mid_loop_reports_incomplete_coverage(self):
        self.script("""
            import asyncio, sys, time
            def profile(*args): pass
            async def run():
                time.sleep(.01)
                sys.setprofile(profile)
                time.sleep(.01)
            asyncio.run(asyncio.sleep(0))
            asyncio.run(run())
            assert sys.getprofile() is profile
        """)
        result = self.cli("record", "--", sys.executable, "app.py")
        self.assertIn("not fully profiled", result.stderr)
        data = self.recording()
        self.assertLess(data["profiled_runs"], data["loop_runs"])
        (site,) = data["observations"]
        self.assertEqual((site["line"], site["calls"]), (4, 1))

    def test_missing_probe_does_not_retry_command_or_publish_stale_data(self):
        self.script("open('count', 'a').write('x')")
        run = self.cli("record", "--", sys.executable, "-S", "app.py", status=2)
        self.assertIn("no recording", run.stderr)
        self.assertEqual((self.root / "count").read_text(), "x")
        self.assertFalse((self.root / "strato-runtime.json").exists())

    def test_record_previews_top_sites_without_mixing_in_child_stdout(self):
        self.script("""
            import asyncio, time
            async def run():
                print("payload")
                time.sleep(0.02)
                time.sleep(0.01)
                time.sleep(0.01)
                time.sleep(0.01)
            asyncio.run(run())
        """)
        result = self.cli("record", "--", sys.executable, "app.py")
        self.assertEqual(result.stdout.strip(), "payload")
        self.assertIn("Timer lag", result.stderr)
        self.assertEqual(result.stderr.count("time.sleep"), 3)
        self.assertIn("strato-runtime.json", result.stderr)
        self.assertEqual(len(self.recording()["observations"]), 4)

    def test_record_reports_missing_loop(self):
        self.script("pass")
        result = self.cli("record", "--", sys.executable, "app.py")
        self.assertIn("No asyncio loop was profiled", result.stderr)

    def test_removed_report_command(self):
        self.cli("report", status=2)

    def test_removed_injection_command_never_runs_a_workload(self):
        self.script("open('ran', 'w').close()")
        self.cli(
            "stress",
            "--filesystem-delay",
            "1",
            "--",
            sys.executable,
            "app.py",
            status=2,
        )
        self.assertFalse((self.root / "ran").exists())

    def test_invalid_inputs(self):
        self.cli(
            "record", "--threshold-ms", "nan", "--", sys.executable, "-V", status=2
        )
        self.cli("record", "--", status=2)
        self.cli("record", "--root", "missing", "--", sys.executable, "-V", status=2)
        self.cli("record", "--output", ".", "--", sys.executable, "-V", status=2)


if __name__ == "__main__":
    unittest.main()
