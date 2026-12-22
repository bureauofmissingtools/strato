"""Measure release CLI latency, cache behavior and reporting on synthetic inputs."""

import argparse
import json
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def run(binary, root, *args, exit_code=0, measure_memory=False):
    command = [str(binary), "check", ".", "--output", "json", *args]
    time_binary = Path("/usr/bin/time")
    memory_file = root / "peak-rss.txt"
    if measure_memory and sys.platform == "linux" and time_binary.is_file():
        command = [str(time_binary), "-q", "-o", str(memory_file), "-f", "%M", *command]
    with tempfile.TemporaryFile() as output:
        start = time.perf_counter()
        process = subprocess.run(
            command, check=False, cwd=root, stdout=output, stderr=subprocess.PIPE
        )
        elapsed = 1000 * (time.perf_counter() - start)
        if process.returncode != exit_code or process.stderr:
            raise RuntimeError(f"Exit {process.returncode} with {process.stderr!r}")
        size = output.tell()
        output.seek(0)
        report = json.load(output)
    if report["warnings"]:
        raise RuntimeError(report["warnings"])
    memory = int(memory_file.read_text()) if memory_file.is_file() else None
    return elapsed, report["diagnostics"], size, memory


def measure_project(binary, files, warmups, repeats):
    source = "import asyncio\nimport time\n" + "".join(
        f"""
def load_{i}(value: int) -> str:
    time.sleep(0.01)
    return str(value).strip()


async def serve_{i}(value: int) -> str:
    text = await asyncio.to_thread(load_{i}, value)
    return text.upper()

"""
        for i in range(10)
    )
    print(
        f"{files - 1} modules with ten offloads and one clock call each, one shared dependency"
    )
    # Keep a cache-disabled control for each source snapshot and report size.
    modes = ("fresh", "cached", "unchanged_disabled", "edit", "edited_disabled")
    timings = {key: [] for key in modes}
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "pyproject.toml").write_text(
            "[tool.strato]\ncache_enabled=true\n", encoding="utf-8"
        )
        shared = root / "shared.py"
        safe = "import time\ndef now(): return time.time()\n"
        blocking = "import time\ndef now(): time.sleep(1)\n"
        for index in range(files - 1):
            module = f"from shared import now\nMODULE = {index}\n" + source
            module += f"async def clock_{index}(): return now()\n"
            (root / f"api_{index}.py").write_text(module, encoding="utf-8")
        for iteration in range(warmups + repeats):
            cache = root / ".strato_cache"
            if cache.exists():
                shutil.rmtree(cache)
            shared.write_text(safe, encoding="utf-8")
            for mode, samples in timings.items():
                if mode == "edit":
                    shared.write_text(blocking, encoding="utf-8")
                changed = mode in {"edit", "edited_disabled"}
                args = ["--no-cache"] if mode.endswith("_disabled") else []
                elapsed, diagnostics, _, _ = run(
                    binary, root, *args, exit_code=int(changed)
                )
                if mode == "fresh" and not cache.exists():
                    raise RuntimeError("Cache was not created")
                if changed:
                    if (
                        len(diagnostics) != 1
                        or diagnostics[0]["chain"][-1]["function"] != "time.sleep"
                        or diagnostics[0].get("additional_paths", 0) + 1 != files - 1
                    ):
                        raise RuntimeError(
                            f"Incorrect propagation of shared module edit: {diagnostics[:1]}"
                        )
                    if mode == "edit":
                        edited = diagnostics
                    elif diagnostics != edited:
                        raise RuntimeError("Cached and uncached diagnostics differ")
                elif diagnostics:
                    raise RuntimeError(f"Unexpected blocker {diagnostics[0]}")
                if iteration >= warmups:
                    samples.append(round(elapsed))
    medians = {key: statistics.median(samples) for key, samples in timings.items()}
    for mode, samples in timings.items():
        print(f"{mode:18} median {medians[mode]} ms  {samples}")
    return medians


def measure_fanout(binary, count, rss_limit):
    source = "import time\ndef load():\n" + "    time.sleep(0.01)\n" * count
    source += "".join(f"async def serve_{i}(): load()\n" for i in range(count))
    print(f"{count} handlers and {count} blocking sites in {len(source)} source bytes")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "pyproject.toml").write_text("[tool.strato]\n", encoding="utf-8")
        (root / "main.py").write_text(source, encoding="utf-8")
        for expanded in (False, True) if count <= 200 else (False,):
            mode = "expanded" if expanded else "grouped"
            args = ["--all-paths"] if expanded else []
            elapsed, diagnostics, size, memory = run(
                binary, root, "--no-cache", *args, exit_code=1, measure_memory=True
            )
            if (
                rss_limit
                and not expanded
                and (memory is None or memory > rss_limit * 1024)
            ):
                raise RuntimeError(
                    f"Grouped RSS {memory} KiB, require GNU time and <= {rss_limit} MiB"
                )
            paths = sum(1 + d.get("additional_paths", 0) for d in diagnostics)
            if paths != count**2 or len(diagnostics) != (paths if expanded else count):
                raise RuntimeError(f"Unexpected {mode} report with {paths} paths")
            rss = f", peak {memory} KiB RSS" if memory is not None else ""
            print(
                f"{mode:9} {paths} findings, {len(diagnostics)} diagnostics, {size} JSON bytes, "
                f"{elapsed:.0f} ms{rss}"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="path to the release strato binary")
    parser.add_argument("--files", type=int, default=500)
    parser.add_argument("--warmups", type=int, default=3)
    parser.add_argument("--repeats", type=int, default=5)
    parser.add_argument("--fanout", type=int, default=200)
    parser.add_argument(
        "--max-rss-mib",
        type=int,
        help="grouped report budget, requires GNU time on Linux",
    )
    parser.add_argument("--max-fresh-ms", type=int)
    parser.add_argument("--max-cached-ms", type=int)
    args = parser.parse_args()
    if args.files < 2 or min(args.repeats, args.fanout) < 1 or args.warmups < 0:
        parser.error(
            "use at least two files, positive sizes and repeats, and nonnegative warmups"
        )
    binary = args.binary.resolve(strict=True)
    medians = measure_project(binary, args.files, args.warmups, args.repeats)
    for size in sorted({min(args.fanout, n) for n in (200, 400, args.fanout)}):
        measure_fanout(binary, size, args.max_rss_mib)
    for mode, limit in [("fresh", args.max_fresh_ms), ("cached", args.max_cached_ms)]:
        if limit and medians[mode] >= limit:
            raise RuntimeError(f"{mode} median exceeded budget of {limit} ms")


if __name__ == "__main__":
    main()
