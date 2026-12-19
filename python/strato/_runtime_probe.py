"""Loaded as a temporary sitecustomize only in the recorded Python process."""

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


def _install(root, destination, threshold_ms, stress=None):
    import asyncio
    import atexit
    import builtins
    import functools
    import json
    import threading
    import time
    from pathlib import Path

    pid = os.getpid()
    cwd = Path.cwd()
    run_forever = asyncio.BaseEventLoop.run_forever
    operations = {
        time.sleep: "time.sleep",
        builtins.open: "builtins.open",
        os.read: "os.read",
        os.write: "os.write",
        os.fsync: "os.fsync",
    }
    helpers = {}
    interval = 0.010
    if stress:
        import glob

        interval = 0.001
        sleep = time.sleep
        seconds = stress["filesystem_delay_ms"] / 1000
        del operations[time.sleep]
        for module, prefix, names in [
            (os, "os", "open stat listdir scandir"),
            (os.path, "os.path", "exists isfile isdir"),
            (glob, "glob", "glob"),
            (
                Path,
                "pathlib.Path",
                "open stat exists is_file is_dir read_text read_bytes write_text write_bytes",
            ),
        ]:
            for name in names.split():
                function = getattr(module, name)
                operation = f"{prefix}.{name}"
                # Some os.path helpers have native implementations on Windows.
                if hasattr(function, "__code__"):
                    helpers[function.__code__] = operation
                else:
                    operations[function] = operation

    @functools.lru_cache(maxsize=4096)
    def project_file(filename):
        if filename.startswith("<"):
            return None
        try:
            return (cwd / filename).resolve().relative_to(root).as_posix()
        except (ValueError, OSError, RuntimeError):
            return None

    # Keep references alive, even if a workload later replaces a module attribute.
    by_id = {id(function): (function, name) for function, name in operations.items()}
    lock = threading.Lock()
    sites = {}
    lag = {"ticks": 0, "over_threshold": 0, "max_ms": 0.0}
    data = {
        "version": "1.0",
        "threshold_ms": threshold_ms,
        "loop_runs": 0,
        "profiled_runs": 0,
        "timer_lag": lag,
        "dropped_calls": 0,
    }
    if stress:
        data["stress"] = stress

    def record(loop):
        # A loop can run on any thread. Do not profile executor workers or
        # replace an application's own profiler. A loop may be restarted.
        pending = []

        def profile(frame, event, function):
            if function is not None and event[0] == "c":
                selected = by_id.get(id(function))
                if selected is None:
                    return
                operation = selected[1]
            elif stress and event in ("call", "return"):
                operation = helpers.get(frame.f_code)
                if operation is None:
                    return
                frame = frame.f_back
            else:
                return
            # Only delay direct project calls. This also avoids a second delay
            # for the stdlib operations inside pathlib, glob and os.path.
            if stress and (
                frame is None
                or os.getpid() != pid
                or project_file(frame.f_code.co_filename) is None
            ):
                return
            if event in ("call", "c_call"):
                pending.append(time.perf_counter_ns())
                if stress:
                    # Profile callbacks are thread-local and are not themselves
                    # profiled. Workers retain the original filesystem behavior.
                    with lock:
                        stress["injections"] += 1
                    sleep(seconds)
            elif pending and event in ("return", "c_return", "c_exception"):
                elapsed = (time.perf_counter_ns() - pending.pop()) / 1e6
                key = (frame.f_code.co_filename, frame.f_lineno, operation)
                with lock:
                    if len(sites) >= 4096 and key not in sites:
                        data["dropped_calls"] += 1
                        return
                    stats = sites.setdefault(
                        key,
                        {
                            "calls": 0,
                            "total_ms": 0.0,
                            "max_ms": 0.0,
                            "over_threshold": 0,
                        },
                    )
                    stats["calls"] += 1
                    stats["total_ms"] += elapsed
                    stats["max_ms"] = max(stats["max_ms"], elapsed)
                    stats["over_threshold"] += elapsed >= threshold_ms

        def sample(deadline):
            delay = max(0, loop.time() - deadline) * 1000
            with lock:
                lag["ticks"] += 1
                lag["max_ms"] = max(lag["max_ms"], delay)
                lag["over_threshold"] += delay >= threshold_ms

        def tick(deadline):
            nonlocal handle
            sample(deadline)
            # Reschedule from now, without catch-up bursts after a stall.
            handle = schedule()

        def schedule():
            deadline = loop.time() + interval
            return loop.call_at(deadline, tick, deadline)

        if loop.is_closed() or loop.is_running() or os.getpid() != pid:
            return run_forever(loop)
        handle = schedule()
        enabled = sys.getprofile() is None
        with lock:
            data["loop_runs"] += 1
            data["profiled_runs"] += enabled
        try:
            if enabled:
                sys.setprofile(profile)
            return run_forever(loop)
        finally:
            if sys.getprofile() is profile:
                sys.setprofile(None)
            elif stress and enabled:
                with lock:
                    stress["interrupted_runs"] += 1
            # A blocking callback can stop a loop before it dispatches the
            # delayed timer. Count that overdue deadline exactly once.
            if stress and loop.time() >= handle.when():
                sample(handle.when())
            handle.cancel()

    def finish():
        if os.getpid() != pid:
            return
        grouped = {}
        with lock:
            for (filename, line, operation), stats in sorted(sites.items()):
                file = project_file(filename)
                if file is None:
                    # Unknown and external locations do not expose host paths.
                    line = None
                key = (file, line, operation)
                if key not in grouped:
                    grouped[key] = dict(
                        stats, file=file, line=line, operation=operation
                    )
                else:
                    for metric in ("calls", "over_threshold", "total_ms"):
                        grouped[key][metric] += stats[metric]
                    grouped[key]["max_ms"] = max(
                        grouped[key]["max_ms"], stats["max_ms"]
                    )
            data["observations"] = list(grouped.values())
            with os.fdopen(
                os.open(destination, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600),
                "w",
                encoding="utf-8",
            ) as stream:
                json.dump(data, stream, sort_keys=True, allow_nan=False)

    atexit.register(finish)
    asyncio.BaseEventLoop.run_forever = record


# The launcher appends the two calls here, with explicit configuration.
