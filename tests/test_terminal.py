"""Exercise the CLI in a foreground shell with a real controlling terminal."""

import json
import os
import select
import shutil
import sys
import tempfile
import time
import unittest
from pathlib import Path

if sys.platform == "linux":
    import pty
    import termios

FIXTURES = Path(__file__).resolve().parent / "fixtures"
ENTER_SCREEN = b"\x1b[?1049h"
LEAVE_SCREEN = b"\x1b[?1049l"
HIDE_CURSOR = b"\x1b[?25l"  # Ratatui finishes each redraw with this sequence.


@unittest.skipUnless(sys.platform == "linux", "requires Linux job control")
class TerminalTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        home = Path(directory.name)
        self.project = home / "project"
        shutil.copytree(FIXTURES / "a02_transitive_blocking", self.project)
        tools = home / "bin"
        tools.mkdir()
        self.acpx = tools / "acpx"
        self.sent = tools / "acpx.sent"

        # Never inherit real agents, credentials, shell config or CI markers.
        env = {
            "exe": str(
                Path(os.environ.get("STRATO_BIN", "target/debug/strato")).resolve()
            ),
            "TERM": "xterm-256color",
            "LANG": "C.UTF-8",
            "HOME": str(home),
            "PATH": str(tools),
            "PS1": "<exit:$?>",
        }
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(self.project)
            args = ["bash", "--noprofile", "--norc", "--noediting", "-i"]
            os.execve("/bin/bash", args, env)
        self.addCleanup(self.stop)
        termios.tcsetwinsize(self.fd, (30, 100))
        self.expect(b"<exit:0>")
        self.initial = termios.tcgetattr(self.fd)

    def stop(self):
        os.close(self.fd)  # Hang up the shell and any outstanding foreground job.
        os.waitpid(self.pid, 0)

    def expect(self, marker, redraw=False):
        data = bytearray()
        deadline = time.monotonic() + 15
        while marker not in data or (redraw and not data.endswith(HIDE_CURSOR)):
            remaining = deadline - time.monotonic()
            if (
                (b"<exit:" in data and data.endswith(b">"))
                or remaining <= 0
                or not select.select([self.fd], [], [], remaining)[0]
            ):
                self.fail(f"Expected {marker!r}, got {data[-1200:]!r}")
            data.extend(os.read(self.fd, 65536))
        return bytes(data)

    def start(self, options=b"", marker=b"STRATO"):
        os.write(self.fd, b'"$exe" check . ' + options + b"\n")
        self.assertIn(ENTER_SCREEN, self.expect(marker))

    def finish(self, key=b"q", status=1):
        os.write(self.fd, key)
        data = self.expect(f"<exit:{status}>".encode())
        self.assertEqual(self.initial, termios.tcgetattr(self.fd))
        self.assertIn(LEAVE_SCREEN, data)
        return data.split(LEAVE_SCREEN)[1]

    def test_foreground_and_repeat_checks_restore_terminal_and_status(self):
        # Large enough for the Linux session worker to serve the second check.
        (self.project / "padding.py").write_text("#" * 32768)
        self.start()
        expected = self.finish()
        self.assertIn(b"handler -> helper -> time.sleep", expected)
        # Same arguments and environment. The redirected client must get text.
        os.write(self.fd, b'set -o pipefail; "$exe" check . | /bin/cat\n')
        self.assertNotIn(ENTER_SCREEN, self.expect(b"<exit:1>"))
        self.start()
        self.assertEqual(self.finish(b"\x03"), expected)

    def test_clean_and_coverage_gate(self):
        source = self.project / "main.py"
        shutil.copyfile(FIXTURES / "a04_to_thread_safe/main.py", source)
        self.start()
        self.assertIn(b"No unsuppressed", self.finish(status=0))
        shutil.copyfile(FIXTURES / "a56_implicit_unknown/main.py", source)
        self.start(b"--strict")
        self.assertIn(b"unresolved_calls", self.finish())

    def test_coverage_preserves_selected_caller(self):
        shutil.copyfile(
            FIXTURES / "a12_multiple_callers/main.py", self.project / "main.py"
        )
        self.start(marker=b"handler_a")
        os.write(self.fd, b"\tc")  # Next caller, then coverage.
        self.expect(b"Scope and gaps")
        os.write(self.fd, b"f")
        self.expect(b"handler_b")
        summary = self.finish()
        self.assertIn(b"2 findings in 1 group", summary)
        self.assertNotIn(b"1 more group", summary)

    def test_automation_stays_plain_even_inside_a_terminal(self):
        for command in (
            b'"$exe" check --output text',
            b'"$exe" check --output json',
            b'CI=true "$exe" check',
            b'CODEX_THREAD_ID=test "$exe" check',
            b'TERM=dumb "$exe" check',
            b'"$exe" check </dev/null',
            b'"$exe" check --tui </dev/null',
            b'set -o pipefail; "$exe" check | /bin/cat',
            b"/bin/bash -c '\"$exe\" check; exit $?'",
        ):
            with self.subTest(command=command):
                os.write(self.fd, command + b"\n")
                report = self.expect(b"<exit:1>")
                self.assertNotIn(ENTER_SCREEN, report)
                self.assertIn(b"STRATO002", report)

    def test_project_json_output_is_machine_readable(self):
        (self.project / "pyproject.toml").write_text(
            '[tool.strato]\noutput_format = "json"\n'
        )
        os.write(self.fd, b'"$exe" check .\n')
        data = self.expect(b"<exit:1>")
        # Remove the shell's command echo and its next prompt.
        report = json.loads(data.partition(b"\n")[2].removesuffix(b"<exit:1>"))
        self.assertEqual(report["diagnostics"][0]["code"], "STRATO002")

    def install_agent(self, response=None):
        adapter = self.acpx.with_name("codex-acp")
        adapter.write_text('#!/bin/sh\n/bin/cat > "$0.sent"\nexit 33\n')
        adapter.chmod(0o700)
        if response is not None:
            self.acpx.write_text('#!/bin/sh\n/bin/cat > "$0.sent"\n' + response)
            self.acpx.chmod(0o700)

    def test_missing_acpx_allows_preview_only_until_picker_reopens(self):
        self.install_agent()
        self.start()
        os.write(self.fd, b"a\r")
        self.assertNotIn(b"Y Send", self.expect(b"Preview only"))
        os.write(self.fd, b"Y\x1b")
        self.expect(b"Local CLIs")
        self.assertFalse(self.acpx.with_name("codex-acp.sent").exists())

        os.write(self.fd, b"\x1b")
        self.expect(b"Ranked fixes")
        self.install_agent("echo ANSWER\n")
        os.write(self.fd, b"a\r")
        self.expect(b"Y Send")
        self.assertFalse(self.sent.exists())
        self.finish()

    def test_agent_send_requires_explicit_confirmation(self):
        self.install_agent("echo ANSWER\n")
        self.start()
        os.write(self.fd, b"a")
        self.expect(b"Local CLIs")
        os.write(self.fd, b"\r")
        self.expect(b"Y Send")
        # Bracketed paste must not confirm a send. Escape returns to the list.
        os.write(self.fd, b"\x1b[200~Y\x1b[201~\x1b")
        self.expect(b"Local CLIs")
        self.assertFalse(self.sent.exists())

        os.write(self.fd, b"\r")
        self.expect(b"Y Send")
        # Wait for each redraw so the resize cannot overtake the keypress.
        termios.tcsetwinsize(self.fd, (7, 27))
        self.expect(b"Enlarge", redraw=True)
        os.write(self.fd, b"Y")
        self.expect(HIDE_CURSOR)
        termios.tcsetwinsize(self.fd, (30, 100))
        self.expect(b"Y Send")
        self.assertFalse(self.sent.exists())
        os.write(self.fd, b"Y")
        self.expect(b"ANSWER")
        payload = self.sent.read_text()
        for frame in ("handler", "helper", "time.sleep"):
            self.assertIn(frame, payload)
        self.assertIn(b"STRATO002", self.finish())

    def test_failed_agent_keeps_passing_check(self):
        shutil.copyfile(
            FIXTURES / "a04_to_thread_safe/main.py", self.project / "main.py"
        )
        self.install_agent("exit 22\n")
        self.start()
        os.write(self.fd, b"a\r")
        self.expect(b"Y Send")
        os.write(self.fd, b"Y")
        self.expect(b"Could not")
        self.assertIn(b"No unsuppressed", self.finish(status=0))


if __name__ == "__main__":
    unittest.main()
