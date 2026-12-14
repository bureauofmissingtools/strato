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
    print(f"{files} modules of {len(source.splitlines())} lines each")
    timings = {key: [] for key in ("fresh", "cached", "edit", "disabled")}
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "pyproject.toml").write_text("[tool.strato]\n", encoding="utf-8")
        for index in range(files):
            (root / f"api_{index}.py").write_text(source, encoding="utf-8")
        for iteration in range(warmups + repeats):
            cache = root / ".strato_cache"
            if cache.exists():
                shutil.rmtree(cache)
            for mode, samples in timings.items():
                if mode == "edit":
                    (root / "api_0.py").write_text(
                        source + f"# {iteration}\n", encoding="utf-8"
                    )
                args = ["--no-cache"] if mode == "disabled" else []
                elapsed, diagnostics, _, _ = run(binary, root, *args)
                if diagnostics:
                    raise RuntimeError(f"Unexpected blocker {diagnostics[0]}")
                if iteration >= warmups:
                    samples.append(round(elapsed))
    for mode, samples in timings.items():
        print(f"{mode:9} median {statistics.median(samples)} ms  {samples}")


def measure_fanout(binary, count):
    source = "import time\ndef load():\n" + "    time.sleep(0.01)\n" * count
    source += "".join(f"async def serve_{i}(): load()\n" for i in range(count))
    print(f"{count} handlers and {count} blocking sites in {len(source)} source bytes")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "pyproject.toml").write_text("[tool.strato]\n", encoding="utf-8")
        (root / "main.py").write_text(source, encoding="utf-8")
        for expanded in (False, True):
            mode = "expanded" if expanded else "grouped"
            args = ["--all-paths"] if expanded else []
            elapsed, diagnostics, size, memory = run(
                binary, root, "--no-cache", *args, exit_code=1, measure_memory=True
            )
            paths = sum(1 + d.get("additional_paths", 0) for d in diagnostics)
            if paths != count**2 or len(diagnostics) != (paths if expanded else count):
                raise RuntimeError(f"Unexpected {mode} report with {paths} paths")
            rss = f", peak {memory} KiB RSS" if memory is not None else ""
            print(
                f"{mode:9} {len(diagnostics)} findings, {size} JSON bytes, "
                f"{elapsed:.0f} ms{rss}"
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="path to the release strato binary")
    parser.add_argument("--files", type=int, default=500)
    parser.add_argument("--warmups", type=int, default=3)
    parser.add_argument("--repeats", type=int, default=5)
    parser.add_argument("--fanout", type=int, default=200)
    args = parser.parse_args()
    if min(args.files, args.repeats, args.fanout) < 1 or args.warmups < 0:
        parser.error("use positive sizes and repeats, and nonnegative warmups")
    binary = args.binary.resolve(strict=True)
    measure_project(binary, args.files, args.warmups, args.repeats)
    measure_fanout(binary, args.fanout)


if __name__ == "__main__":
    main()
