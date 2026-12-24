"""Run with Python 3.12 and a path to strato. No network needed.
Only the small examples below and fixtures A59–A62 are executed. A recorder
replaces time.sleep. Exit 1 means an unexpected behavioral gap was observed.
"""

import asyncio
import json
import runpy
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from unittest.mock import patch

BINARY = Path(sys.argv[1]).resolve(strict=True)
CONFIG = (
    '[project]\nname="audit"\nversion="0"\nrequires-python=">=3.12"\n[tool.strato]\n'
)
GAPS = []


def check(label, ok, info):
    if not ok:
        GAPS.append(label)
    print(f"{'OK ' if ok else 'GAP'}  {label:<36} {info}")


def scan(root, *args, fmt="json"):
    p = subprocess.run(
        [BINARY, "check", *args, "--output", fmt, "--no-cache", "-v"],
        cwd=root,
        check=False,
        text=True,
        capture_output=True,
    )
    if p.returncode not in (0, 1, 3):
        raise RuntimeError(p.stderr)
    report = json.loads(p.stdout)
    print(
        f"     {root.name} {' '.join(args)}  exit {p.returncode}  {p.stderr.splitlines()[-1]}"
    )
    return p.returncode, report


def project(name, files, config=CONFIG):
    folder = ROOT / name
    folder.mkdir(parents=True)
    (folder / "pyproject.toml").write_text(config)
    for path, code in files.items():
        target = folder / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(code)
    return folder


# Compare actual sleep invocations on the event-loop thread with Strato results.
# Offloading has its own static control below.
RUNTIME = {
    "direct": "async def run(): time.sleep(1)",
    "transitive": "def load(): time.sleep(1)\nasync def run(): load()",
    "runtime_guard": """from typing import TYPE_CHECKING
async def run():
    if not TYPE_CHECKING:
        time.sleep(1)
""",
    "contextmanager": """from contextlib import contextmanager
@contextmanager
def transaction():
    time.sleep(1)
    yield
    time.sleep(2)
async def run():
    with transaction(): pass
""",
    "sorted_key": """def key(n):
    time.sleep(1)
    return n
async def run(): return sorted([2,1], key=key)
""",
    "loop_callback": """import asyncio
def load(): time.sleep(1)
async def run():
    asyncio.get_running_loop().call_soon(load)
    await asyncio.sleep(0)
""",
    "consumed_map": "async def run(): return list(map(time.sleep, [1]))",
    "post_init": """from dataclasses import dataclass
@dataclass
class Client:
    def __post_init__(self): time.sleep(1)
async def run(): return Client()
""",
    "new": """class Client:
    def __new__(cls):
        time.sleep(1)
        return super().__new__(cls)
async def run(): return Client()
""",
    "default_callback": """def run_job(fn=time.sleep): fn(1)
async def run(): run_job()
""",
    "postponed_annotation": """from __future__ import annotations
import time
def schema():
    time.sleep(1)
    return int
async def run():
    def parse(value: schema()): return value
    return parse(1)
""",
    "constant_argument": """def load(block=True):
    if block: time.sleep(1)
async def run(): load(False)
""",
}
# A remote client can pass itself down through several methods. A subclass
# can also satisfy the local-filesystem guard, even with identical call sites.
for client in ("Remote", "LocalClient"):
    RUNTIME[f"forwarded_{client}"] = f"""class Local: pass
class Remote:
    async def copy(self):
        await self.transfer(self)
    async def transfer(self, dest):
        write(dest)
class LocalClient(Remote, Local): pass
def write(fs):
    if isinstance(fs, Local):
        time.sleep(1)
async def run():
    await {client}().copy()
"""
# The same response class must select a different implementation per object.
# Execute both the inherited file getter and an in-memory override.
for body in ("Reader", "Buffer"):
    RUNTIME[f"payload_{body}"] = f"""class Payload:
    @property
    def size(self): return 0
    def read(self): pass
class File(Payload):
    @property
    def size(self):
        time.sleep(1)
        return 1
    def read(self): time.sleep(2)
class Reader(File): pass
class Buffer(File):
    @property
    def size(self): return 2
    def read(self): pass
class Response:
    def __init__(self, body: Payload):
        self.body = body
    async def send(self):
        self.body.read()
        return self.body.size
async def run():
    return await Response({body}()).send()
"""
for name, expr in {
    "lazy": "rows()",
    "list": "list(rows())",
    "unpack": "[*rows()]",
    "nested_next": "next(iter(rows()))",
    "enumerate": "list(enumerate(rows()))",
}.items():
    RUNTIME[name] = (
        f"def rows():\n    time.sleep(1)\n    yield 1\nasync def run(): return {expr}"
    )


def execution_cases():
    """Use the same minimal programs for acceptance and runtime evidence."""
    fixtures = Path(__file__).resolve().parent / "fixtures"

    def source(case):
        return (fixtures / case / "main.py").read_text(encoding="utf-8")

    callback = source("a59_returned_callback")
    items = source("a60_consumed_islice")
    stored = source("a61_stored_callback")
    yield "returned_callback", callback, "loop"
    yield "deferred_callback", callback.replace("saved()", "return saved"), "deferred"
    yield (
        "worker_callback",
        callback.replace("saved()", "await asyncio.to_thread(saved)"),
        "worker",
    )
    yield "consumed_islice", items, "loop"
    yield "deferred_islice", items.replace("list(items)", "items"), "deferred"
    yield "empty_islice", items.replace("rows(), 1", "rows(), 0"), "deferred"
    yield (
        "worker_islice",
        items.replace("list(items)", "await asyncio.to_thread(list, items)"),
        "worker",
    )
    yield "deque_generator", source("a62_deque_generator"), "loop"
    yield "stored_callback", stored, "unknown"
    yield "stored_deferred", stored.replace("saved[0]()", "return saved"), "deferred"


def check_execution(name, code, mode):
    folder = project(name, {"main.py": code})
    source = folder / "main.py"
    loop_thread = threading.get_ident()
    events = []

    def record(_seconds):
        # Read only frames in this probe. Workers have no run() frame.
        frame = sys._getframe(1)
        terminal = frame.f_lineno
        path = [("time.sleep", None, None)]
        while frame and frame.f_code.co_filename == str(source):
            fn = frame.f_code
            path.append((fn.co_name, source.name, fn.co_firstlineno))
            frame = frame.f_back
        thread = "loop" if threading.get_ident() == loop_thread else "worker"
        events.append((thread, tuple(reversed(path)), terminal))

    with patch("time.sleep", new=record):
        ns = runpy.run_path(str(source))
        asyncio.run(ns["run"]())

    status, data = scan(folder, ".", "--python-version", "3.12", "--all-paths")
    reported = [
        (
            tuple(
                (link["function"], link["file"], link["line"]) for link in d["chain"]
            ),
            d["terminal_location"]["line"],
        )
        for d in data["diagnostics"]
    ]
    expected_threads = {"deferred": [], "worker": ["worker"]}.get(mode, ["loop"])
    observed = [(path, line) for thread, path, line in events if thread == "loop"]
    gaps = data["coverage"]["unresolved_sites"]
    if mode == "unknown":
        # A61 executes a mutable container lookup. Pin the miss to the
        # invocation site so losing coverage cannot silently pass this case.
        matches = (
            observed
            == [
                (
                    (
                        ("run", "main.py", 6),
                        ("block", "main.py", 3),
                        ("time.sleep", None, None),
                    ),
                    4,
                )
            ]
            and not reported
            and gaps == {"main.py": [{"line": 8, "column": 5}]}
        )
        label = "known miss (mutable callback container)"
    else:
        matches = reported == observed and not gaps
        label = mode
    check(
        name,
        [thread for thread, _, _ in events] == expected_threads
        and matches
        and status == int(bool(reported))
        and not data["warnings"]
        and all(
            d["code"] == "STRATO002" and d["terminal_location"]["file"] == source.name
            for d in data["diagnostics"]
        ),
        f"{label}, events={events}, reported={reported}, gaps={gaps}",
    )


def run():
    for name, code in RUNTIME.items():
        if not code.startswith("from __future__"):
            code = "import time\n" + code
        folder = project(name, {"app.py": code + "\n"})
        with patch("time.sleep") as sleep:
            ns = runpy.run_path(str(folder / "app.py"))
            asyncio.run(ns["run"]())
        _, data = scan(folder, ".", "--python-version", "3.12")
        reported = [d["chain"][-1]["function"] for d in data["diagnostics"]]
        check(
            name,
            sleep.called == ("time.sleep" in reported)
            and (name != "contextmanager" or len(reported) == 2)
            and (not name.startswith("payload_") or sleep.call_count == len(reported)),
            f"runtime sleep calls={sleep.call_count}, reported={reported}",
        )
    cases = list(execution_cases())
    for name, code, mode in cases:
        check_execution(name, code, mode)
    print(
        f"Unexpected disagreements {len(GAPS)} / {len(RUNTIME) + len(cases)} runtime cases "
        "(one known miss in A61)"
    )
    for name, call, expected in [
        ("offloaded", "load", 0),
        ("eager_argument", "print, load()", 1),
    ]:
        folder = project(
            name,
            {
                "app.py": "import asyncio,time\ndef load(): time.sleep(1)\n"
                f"async def run(): await asyncio.to_thread({call})\n"
            },
        )
        status, _ = scan(folder, ".")
        check(name, status == expected, f"exit={status}")
    folder = project(
        "version",
        {
            "app.py": "import sys,time\nasync def run():\n"
            "    if sys.version_info >= (3, 10): time.sleep(1)\n"
        },
    )
    default, _ = scan(folder, ".")
    target, _ = scan(folder, ".", "--python-version", "3.12")
    check(
        "project requires Python >=3.12",
        default == target == 1,
        f"default={default}, explicit={target}",
    )
    helper = "import time\ndef load(): time.sleep(5)\n"
    folder = project(
        "selection",
        {
            "src/pkg/__init__.py": "",
            "src/pkg/helper.py": helper,
            "src/pkg/route.py": "from .helper import load\nasync def run(): load()\n",
        },
    )
    full, _ = scan(folder, ".")
    partial, data = scan(folder, "src/pkg/route.py")
    check(
        "changed caller only",
        partial == full == 1 and len(data["diagnostics"]) == 1,
        f"full={full}, partial={partial}, report={data}",
    )
    folder = project(
        "src",
        {
            "src/ok.py": "pass\n",
            "worker.py": "import time\nasync def run(): time.sleep(1)\n",
        },
    )
    full, _ = scan(folder, ".")
    explicit, _ = scan(folder, "worker.py")
    check(
        "root worker alongside src",
        full == explicit == 1,
        f"dot={full}, worker={explicit}",
    )
    folder = project(
        "same_caller", {"app.py": helper + "async def run():\n    load()\n"}
    )
    args = [".", "--all-paths"]
    _, one = scan(folder, *args)
    with (folder / "app.py").open("a") as f:
        f.write("    load()\n")
    _, two = scan(folder, *args)
    check(
        "second call visible in diff",
        len(one["diagnostics"]) == 1 and len(two["diagnostics"]) == 2,
        f"identical JSON={one == two}",
    )
    folder = project(
        "stdlib",
        {
            "app.py": """import queue, threading, socket, concurrent.futures, os
async def run(q: queue.Queue, t: threading.Thread, f: concurrent.futures.Future):
    q.get()
    t.join()
    f.result()
    socket.getaddrinfo("example.org", 443)
    os.fsync(1)
"""
        },
    )
    _, data = scan(folder, ".", "--python-version", "3.12")
    check("five potentially blocking APIs", len(data["diagnostics"]) == 5, str(data))
    folder = project(
        "socket",
        {
            "app.py": """import socket
async def poll(s:socket.socket):
    s.setblocking(False)
    try: return s.recv(4096)
    except BlockingIOError: return None
"""
        },
    )
    status, _ = scan(folder, ".")
    check("nonblocking socket", status == 0, f"exit={status}")
    folder = project("broken", {"app.py": "async def broken(:\n"})
    status, data = scan(folder, ".", fmt="sarif")
    inv = data["runs"][0]["invocations"][0]
    check(
        "syntax-only failure",
        status == 3
        and not inv["executionSuccessful"]
        and inv["toolExecutionNotifications"],
        f"exit={status}",
    )
    paths = []
    for name in ("one", "two"):
        folder = project(
            "services/" + name,
            {"app.py": "import time\nasync def run(): time.sleep(1)\n"},
        )
        _, data = scan(ROOT, "services/" + name, fmt="sarif")
        paths.append(
            data["runs"][0]["results"][0]["locations"][0]["physicalLocation"][
                "artifactLocation"
            ]
        )
    check("distinct repo-relative SARIF paths", paths[0] != paths[1], str(paths))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        ROOT = Path(temp)
        run()
    print("Unexpected gaps", GAPS)
    sys.exit(bool(GAPS))
