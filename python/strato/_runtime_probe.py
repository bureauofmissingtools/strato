"""Instrumentation for the recorded interpreter and its forked workers."""

import os
import sys


def _restore_startup():
    # Keep this bootstrap out of imports, subprocesses and multiprocessing.spawn.
    import importlib.util

    directory = os.path.dirname(__file__)
    sys.path.remove(directory)
    _, separator, original = os.environ["PYTHONPATH"].partition(os.pathsep)
    if separator:
        os.environ["PYTHONPATH"] = original
    else:
        del os.environ["PYTHONPATH"]

    # Honor any pre-existing customization after removing our directory.
    bootstrap = sys.modules.pop("sitecustomize")
    try:
        if importlib.util.find_spec("sitecustomize") is not None:
            __import__("sitecustomize")
    finally:
        sys.modules.setdefault("sitecustomize", bootstrap)


def _operation_selector(operations):
    """Select operations without importing a workload's optional dependencies."""
    import io
    from inspect import CO_ASYNC_GENERATOR, CO_COROUTINE, CO_GENERATOR
    from pathlib import Path
    from types import FunctionType, ModuleType

    helpers = {}
    files = [
        (
            os,
            "os",
            "open stat fstat lstat listdir scandir mkdir makedirs remove unlink rename replace rmdir readlink",
        ),
        (os.path, "os.path", "isfile isdir exists getsize realpath"),
        (
            Path,
            "pathlib.Path",
            "open stat exists is_file is_dir resolve read_text read_bytes write_text write_bytes mkdir unlink rename replace",
        ),
    ]
    for owner, label, methods in files:
        for method in methods.split():
            function = getattr(owner, method)
            operation = f"{label}.{method}"
            if hasattr(function, "__code__"):
                helpers[id(function.__code__)] = (function.__code__, operation)
            else:
                operations[function] = operation
    # Hold original callables so their IDs cannot be reused during a workload.
    native = {id(function): (function, name) for function, name in operations.items()}
    streams = (
        io.FileIO,
        io.BufferedReader,
        io.BufferedWriter,
        io.BufferedRandom,
        io.TextIOWrapper,
    )
    stream_methods = {
        "read",
        "readinto",
        "readline",
        "readlines",
        "write",
        "writelines",
        "flush",
    }
    statements = {"execute", "executemany", "executescript"}
    sql = {
        "Connection": statements | {"commit", "rollback"},
        "Cursor": statements | {"fetchone", "fetchall", "fetchmany"},
    }

    db_methods = sql["Connection"] | sql["Cursor"] | {"connect"}

    def c_operation(function):
        if id(function) in native:
            return native[id(function)][1]
        name = function.__name__
        if name not in stream_methods and name not in db_methods:
            return None
        owner = type(function.__self__)
        if name in stream_methods and any(owner is cls for cls in streams):
            return f"_io.{owner.__name__}.{name}"
        sqlite = sys.modules.get("_sqlite3")
        if type(sqlite) is ModuleType:
            if name == "connect" and function is vars(sqlite).get("connect"):
                return "sqlite3.connect"
            for cls, methods in sql.items():
                if name in methods and owner is vars(sqlite).get(cls):
                    return f"sqlite3.{cls}.{name}"
        return None

    verbs = "get post put head patch options delete request"
    queries = "execute scalar scalars commit rollback"
    # Only accept the actual synchronous implementation. An async client or
    # unrelated method with the same name must never collect a timing.
    targets = {}
    for module, cls, operation, names in [
        ("urllib.request", None, "urllib.request", "urlopen urlretrieve"),
        (
            "http.client",
            "HTTPConnection",
            "http.client.HTTPConnection",
            "connect request getresponse",
        ),
        ("http.client", "HTTPSConnection", "http.client.HTTPSConnection", "connect"),
        (
            "http.client",
            "HTTPResponse",
            "http.client.HTTPResponse",
            "read readinto readline readlines",
        ),
        ("requests.api", None, "requests", verbs),
        ("requests.sessions", "Session", "requests.Session", verbs + " send"),
        ("httpx._api", None, "httpx", verbs),
        ("httpx._client", "Client", "httpx.Client", verbs + " send"),
        (
            "sqlalchemy.orm.session",
            "Session",
            "sqlalchemy.orm.Session",
            queries + " flush get refresh",
        ),
        (
            "sqlalchemy.orm.scoping",
            "scoped_session",
            "sqlalchemy.orm.scoped_session",
            "execute scalar scalars",
        ),
        (
            "sqlalchemy.engine.base",
            "Connection",
            "sqlalchemy.engine.Connection",
            queries + " exec_driver_sql",
        ),
    ]:
        for name in names.split():
            targets.setdefault(name, {}).setdefault(module, []).append(
                (cls, f"{operation}.{name}")
            )

    def select(frame, function):
        if function is not None:
            return c_operation(function)
        code = frame.f_code
        if id(code) in helpers:
            return helpers[id(code)][1]
        modules = targets.get(code.co_name)
        if modules and not code.co_flags & (
            CO_ASYNC_GENERATOR | CO_COROUTINE | CO_GENERATOR
        ):
            namespace = frame.f_globals
            module = namespace.get("__name__")
            if type(module) is not str:
                return None
            source = sys.modules.get(module)
            if type(source) is not ModuleType or vars(source) is not namespace:
                return None
            for cls, label in modules.get(module, ()):
                owner = namespace.get(cls) if cls else None
                if cls and not isinstance(owner, type):
                    continue
                methods = type.__getattribute__(owner, "__dict__") if cls else namespace
                method = methods.get(code.co_name)
                if type(method) is FunctionType and method.__code__ is code:
                    return label
        return None

    return select


def _monitor(selector, observe):
    # Record one outermost operation, including nested work. A Path.read_text()
    # may call Path.open(), builtins.open() and TextIOWrapper.read().
    import time

    active = None

    def profile(frame, event, function):
        nonlocal active
        if active is not None:
            if frame is active[0] and event in active[1]:
                _, _, key, started = active
                active = None
                observe(key, (time.perf_counter_ns() - started) / 1e6)
            return
        if event not in ("call", "c_call"):
            return
        c_call = event == "c_call"
        operation = selector(frame, function if c_call else None)
        if operation is None:
            return
        caller = frame if c_call else frame.f_back
        if caller is None or caller.f_code.co_filename.startswith("<frozen importlib."):
            return
        key = (caller.f_code.co_filename, caller.f_lineno, operation)
        ends = ("c_return", "c_exception") if c_call else ("return",)
        started = time.perf_counter_ns()
        active = (frame, ends, key, started)

    return profile


def _install(root, destination, threshold_ms):
    import asyncio
    import atexit
    import builtins
    import functools
    import json
    import threading
    import time
    from pathlib import Path

    cwd = Path.cwd()
    run_forever = asyncio.BaseEventLoop.run_forever
    operations = {
        time.sleep: "time.sleep",
        builtins.open: "builtins.open",
        os.read: "os.read",
        os.write: "os.write",
        os.fsync: "os.fsync",
    }
    select = _operation_selector(operations)
    interval = 0.010

    @functools.lru_cache(maxsize=4096)
    def project_file(filename):
        if filename.startswith("<"):
            return None
        try:
            return (cwd / filename).resolve().relative_to(root).as_posix()
        except (ValueError, OSError, RuntimeError):
            return None

    class Process:
        def __init__(self, path):
            self.path = path
            self.lock = threading.Lock()
            self.sites = {}
            self.lag = {"ticks": 0, "over_threshold": 0, "max_ms": 0.0}
            self.loop_runs = self.profiled_runs = self.dropped_calls = 0

        def observe(self, key, elapsed):
            with self.lock:
                if len(self.sites) >= 4096 and key not in self.sites:
                    self.dropped_calls += 1
                    return
                stats = self.sites.setdefault(
                    key,
                    {"calls": 0, "total_ms": 0.0, "max_ms": 0.0, "over_threshold": 0},
                )
                stats["calls"] += 1
                stats["total_ms"] += elapsed
                stats["max_ms"] = max(stats["max_ms"], elapsed)
                stats["over_threshold"] += elapsed >= threshold_ms

        def save(self):
            # Each worker replaces its last complete snapshot. A worker may
            # stop without running atexit, including multiprocessing's os._exit.
            with self.lock:
                observations = []
                for (filename, line, operation), stats in sorted(self.sites.items()):
                    file = project_file(filename)
                    observations.append(
                        dict(
                            stats,
                            file=file,
                            line=line if file else None,
                            operation=operation,
                        )
                    )
                part = {
                    "loop_runs": self.loop_runs,
                    "profiled_runs": self.profiled_runs,
                    "timer_lag": self.lag,
                    "dropped_calls": self.dropped_calls,
                    "observations": observations,
                }
                tmp = self.path.with_suffix(".tmp")
                with os.fdopen(
                    os.open(tmp, os.O_CREAT | os.O_TRUNC | os.O_WRONLY, 0o600),
                    "w",
                    encoding="utf-8",
                ) as stream:
                    json.dump(part, stream, sort_keys=True, allow_nan=False)
                tmp.replace(self.path)

    parent = current = Process(Path(destination))
    active = threading.local()

    def after_fork():
        # Never reuse a lock held by another thread, inherit its counters or
        # let the parent's profiler hide a new event loop in the child.
        nonlocal current
        if sys.getprofile() is getattr(active, "profile", None):
            sys.setprofile(None)
        current = Process(parent.path.with_name(f"worker-{os.getpid()}.json"))

    def record(loop):
        if loop.is_closed() or loop.is_running():
            return run_forever(loop)
        process = current
        profile = _monitor(select, process.observe)

        def tick(deadline):
            nonlocal handle
            delay = max(0, loop.time() - deadline) * 1000
            with process.lock:
                lag = process.lag
                lag["ticks"] += 1
                lag["max_ms"] = max(lag["max_ms"], delay)
                lag["over_threshold"] += delay >= threshold_ms
            # Reschedule from now, without catch-up bursts after a stall.
            handle = schedule()

        def schedule():
            deadline = loop.time() + interval
            return loop.call_at(deadline, tick, deadline)

        handle = schedule()
        enabled = sys.getprofile() is None
        with process.lock:
            process.loop_runs += 1
        try:
            if enabled:
                active.profile = profile
                sys.setprofile(profile)
            return run_forever(loop)
        finally:
            complete = sys.getprofile() is profile
            if complete:
                sys.setprofile(None)
            if enabled:
                active.profile = None
            handle.cancel()
            if process is current:
                with process.lock:
                    process.profiled_runs += complete
                if process is not parent:
                    try:
                        process.save()
                    except OSError as exc:
                        # Diagnostics must never interrupt a worker's loop.
                        print(
                            f"strato record: cannot save worker timings: {exc}",
                            file=sys.stderr,
                        )

    def finish():
        if current is parent:
            parent.save()

    if hasattr(os, "register_at_fork"):
        os.register_at_fork(after_in_child=after_fork)
    atexit.register(finish)
    asyncio.BaseEventLoop.run_forever = record


# The launcher appends the two calls here, with explicit configuration.
