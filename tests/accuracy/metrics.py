"""Observations outside the timed performance suite. Never import a benchmark target."""

from __future__ import annotations

import ast
import json
import os
import re
import subprocess
import time
import warnings
from concurrent.futures import ThreadPoolExecutor


def capture(command, **kwargs):
    """Record when each chunk of stdout arrived, without JSON work on the hot path."""
    reader, writer = os.pipe()
    arrivals = []
    data = bytearray()

    def consume():
        for chunk in iter(lambda: stream.read1(65536), b""):
            elapsed = time.perf_counter_ns() - start
            data.extend(chunk)
            arrivals.append((len(data), elapsed))

    with os.fdopen(reader, "rb") as stream, ThreadPoolExecutor(1) as pool:
        with os.fdopen(writer, "wb") as output:
            start = time.perf_counter_ns()
            drain = pool.submit(consume)
            result = subprocess.run(
                command, stdout=output, stderr=subprocess.PIPE, check=False, **kwargs
            )
        drain.result()
    result.stdout = data
    return result, arrivals


def first_ms(raw, arrivals, index):
    """Locate the end of the first exact reviewed hit in the original UTF-8 stream."""
    if index is None:
        return None
    text = raw.decode("utf-8")
    start = re.search(r'"diagnostics"\s*:\s*\[', text)
    if not start:
        raise ValueError("missing diagnostics array")
    offset = start.end()
    decoder = json.JSONDecoder()
    for _ in range(index + 1):
        while text[offset] in " \r\n\t,":
            offset += 1
        _, offset = decoder.raw_decode(text, offset)
    end = len(text[:offset].encode("utf-8"))
    return round(next(t for size, t in arrivals if size >= end) / 1_000_000, 3)


class AsyncCalls(ast.NodeVisitor):
    """Explicit call positions in async bodies, excluding nested sync scopes."""

    def __init__(self, source: str):
        self.lines = source.split("\n")
        self.positions = set()
        self.inside = False

    def visit_AsyncFunctionDef(self, node):
        previous = self.inside
        self.inside = True
        for statement in node.body:
            self.visit(statement)
        self.inside = previous

    def visit_FunctionDef(self, node):
        previous = self.inside
        self.inside = False
        self.generic_visit(node)
        self.inside = previous

    visit_Lambda = visit_FunctionDef
    visit_ClassDef = visit_FunctionDef

    def visit_Call(self, node):
        if self.inside:
            # CPython uses byte offsets. Strato reports one-based Unicode columns.
            before = self.lines[node.lineno - 1].encode()[: node.col_offset]
            self.positions.add((node.lineno, 1 + len(before.decode())))
        self.generic_visit(node)


def async_coverage(files, coverage):
    total = gaps = 0
    skipped = []
    for name in sorted(coverage["analyzed_files"]):
        data = files[name]
        if b"async" not in data:
            continue
        try:
            source = data.decode("utf-8-sig")
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", SyntaxWarning)
                tree = ast.parse(source, filename=name)
        except (UnicodeDecodeError, SyntaxError, ValueError, RecursionError):
            # The benchmark host's Python grammar can be older than Ruff's.
            skipped.append(name)
            continue
        calls = AsyncCalls(source)
        calls.visit(tree)
        unresolved = {
            (site["line"], site["column"])
            for site in coverage["unresolved_sites"].get(name, [])
            if not site.get("implicit_operation")
        }
        total += len(calls.positions)
        gaps += len(calls.positions & unresolved)
    return {
        "async_call_positions": total,
        "unresolved_async_positions": gaps,
        "async_positions_without_gap_fraction": (total - gaps) / total
        if total
        else None,
        "unparsed_files": skipped,
    }


def write_summary(path, measurements, platforms):
    """Surface the original backend scans. All variants are available in JSON."""
    with path.open("a", encoding="utf-8") as out:
        print("### SaaS accuracy and first reviewed result\n", file=out)
        print(
            "Counts cover public API scans. Quiet alarms count reviewed scopes only.\n",
            file=out,
        )
        print(
            "| Platform | Paths | Interventions | Terminal sites | Async gaps / positions "
            "| Quiet alarms / controls | First reviewed ms |",
            file=out,
        )
        print("| --- | ---: | ---: | ---: | ---: | ---: | ---: |", file=out)
        for name in platforms:
            row = measurements.get(f"{name}/original")
            if row is None:
                continue
            first = row["first_reviewed_ms"]
            print(
                f"| {name} | {row['paths']} | {row['distinct_interventions']} "
                f"| {row['distinct_terminals']} "
                f"| {row['unresolved_async_positions']} / {row['async_call_positions']} "
                f"| {row['false_positive_scopes']} / {row['quiet_scopes']} "
                f"| {first if first is not None else '—'} |",
                file=out,
            )
        print(file=out)
