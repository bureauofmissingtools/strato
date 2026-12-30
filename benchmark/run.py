"""Time release CLI scans on isolated projects. Run with --help for options."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import zipfile
from collections.abc import Iterator
from datetime import datetime, timezone
from decimal import Decimal
from pathlib import Path

from workloads import HERE, SUITES, Project, make_project

CONFIG = b'[tool.strato]\ncache_enabled = true\npython_version = "3.12"\n'
CACHED = ("fresh", "unchanged", "edited")
CONTROLS = ("no-cache", "edited-no-cache")
PHASES = CACHED + CONTROLS


def invoke(command: list[str], root: Path) -> tuple[dict, float, int]:
    env = os.environ.copy()
    for key in ("VIRTUAL_ENV", "CONDA_PREFIX", "PYTHONPATH"):
        env.pop(key, None)
    with tempfile.NamedTemporaryFile() as out:
        result = subprocess.run(
            [sys.executable, "-I", "-S", HERE / "measure.py", out.name, *command],
            cwd=root,
            env=env,
            capture_output=True,
            check=False,
        )
        if result.returncode:
            raise ValueError(f"measurement failed: {result.stderr.decode(errors='replace')}")
        status, elapsed, rss = map(int, result.stdout.split())
        if status not in (0, 1):
            raise ValueError(
                f"Strato exited {status}: {result.stderr[:1000].decode(errors='replace')}"
            )
        report = json.load(out)
    if report["version"] != "2.0" or report["exit_code"] != status:
        raise ValueError("unexpected report version or exit status")
    return report, round(elapsed / 1_000_000, 3), rss


def validate(name: str, project: Project, report: dict) -> dict:
    coverage = report["coverage"]
    sources = {key for key in project.files if key.endswith(".py")}
    if (
        coverage["source_files"] != len(sources)
        or coverage["failed_files"]
        or set(coverage["analyzed_files"]) != sources
        or set(coverage["stub_files"]) != project.files.keys() - sources
    ):
        raise ValueError("incomplete analysis of the benchmark project")
    paths = coverage["findings"]
    diagnostics = report["diagnostics"]
    if (
        paths != report["summary"]["paths"]
        or paths != sum(1 + d.get("additional_paths", 0) for d in diagnostics)
        or (project.paths is not None and paths != project.paths)
        or report["exit_code"] != int(paths > 0)
    ):
        raise ValueError(f"inconsistent findings ({paths} paths, {len(diagnostics)} diagnostics)")
    if name == "shared-500":
        sites = {d["intervention_location"]["file"] for d in diagnostics}
        if sites != sources - {"retry.py"}:
            raise ValueError("expected one intervention per caller")
    if name == "grouped-800" and len(diagnostics) != 1:
        raise ValueError("expected a single group for 800 callers")
    # Version is recorded separately and may change between builds.
    report["scan"].pop("strato_version")
    digest = hashlib.sha256(json.dumps(report, sort_keys=True).encode()).hexdigest()
    return {
        "sha256": digest,
        "paths": paths,
        "diagnostics": len(diagnostics),
        "warnings": coverage["warning_count"],
        "unresolved": coverage["unresolved_calls"],
    }


def inventory(project: Project, config: bytes = CONFIG) -> dict:
    digest = hashlib.sha256(config)
    for key, data in sorted(project.files.items()):
        digest.update(key.encode() + b"\0" + hashlib.sha256(data).digest())
    digest.update(json.dumps([project.edit, project.flags]).encode() + project.replacement)
    return {
        "sha256": digest.hexdigest(),
        "edit": project.edit,
        "flags": project.flags,
        "sources": sum(p.endswith(".py") for p in project.files),
        "stubs": sum(p.endswith(".pyi") for p in project.files),
        "lines": sum(len(data.splitlines()) for data in project.files.values()),
        "bytes": sum(map(len, project.files.values())),
    }


def round_commands(
    project: Project, config: bytes, index: int, defaults: bool = False
) -> Iterator[tuple[Path, str, list[str]]]:
    """Retire the session worker before an uncached control needs its memory."""
    blocks = (CACHED, CONTROLS) if index % 2 == 0 else (CONTROLS, CACHED)
    for block in blocks:
        with tempfile.TemporaryDirectory(prefix="strato-bench-") as directory:
            root = Path(directory).resolve()
            for key, data in project.files.items():
                (root / key).parent.mkdir(parents=True, exist_ok=True)
                (root / key).write_bytes(data)
            (root / "pyproject.toml").write_bytes(config)
            cache = root / ".strato_cache"
            for phase in block:
                if phase.startswith("edited"):
                    (root / project.edit).write_bytes(project.replacement)
                yield root, phase, ["--no-cache"] if phase in CONTROLS else []
                if phase in CONTROLS and cache.exists():
                    raise ValueError("--no-cache populated the cache")
                if defaults and cache.exists():
                    raise ValueError("default check unexpectedly populated the syntax cache")
                if (
                    not defaults
                    and phase == "fresh"
                    and (not any(cache.rglob("manifest.bin")) or len(list(cache.rglob("*.bin"))) <= 1)
                ):
                    raise ValueError("fresh run did not populate the syntax cache")


def benchmark(
    binary: Path, name: str, project: Project, warmups: int, samples: int, defaults: bool = False
) -> dict:
    config = CONFIG.replace(b"cache_enabled = true\n", b"") if defaults else CONFIG
    inputs = inventory(project, config)
    if name in SUITES["reference"] and inputs["sources"] != 500:
        raise ValueError("reference projects must have exactly 500 sources")
    if project.replacement == project.files[project.edit]:
        raise ValueError("edit has no effect")
    reports = {}
    measurements = {phase: {"ms": [], "rss_kib": []} for phase in PHASES}
    command = [str(binary), "check", ".", "--output", "json", *project.flags]
    for i in range(-warmups, samples):
        for root, phase, flags in round_commands(project, config, i, defaults):
            try:
                report, ms, rss = invoke(command + flags, root)
                result = validate(name, project, report)
            except (ValueError, KeyError, TypeError) as exc:
                raise ValueError(f"{phase} round {i + warmups + 1}: {exc}") from exc
            state = "edited" if phase.startswith("edited") else "original"
            if reports.setdefault(state, result) != result:
                raise ValueError(f"{phase} report differs for identical {state} sources")
            if i >= 0:
                measurements[phase]["ms"].append(ms)
                measurements[phase]["rss_kib"].append(rss)

    if name != "offload" and reports["original"] == reports["edited"]:
        raise ValueError("the one-file edit did not change the report")
    for values in measurements.values():
        values["median_ms"] = statistics.median(values["ms"])
        values["peak_kib"] = max(values["rss_kib"])
    return {"inputs": inputs, "reports": reports, "measurements": measurements}


def describe(command: list[str]) -> str | None:
    if shutil.which(command[0]):
        result = subprocess.run(command, check=False, cwd=HERE, capture_output=True, text=True)
        if result.returncode == 0:
            return result.stdout.strip()
    return None


def metadata(binary: Path, args: argparse.Namespace) -> dict:
    cpu = platform.processor()
    if sys.platform == "linux":
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu = line.split(":", 1)[1].strip()
                break
    return {
        "utc": datetime.now(timezone.utc).isoformat(),
        "host": args.host,
        "platform": platform.platform(),
        "cpu": cpu,
        "logical_cpus": os.cpu_count(),
        "ram_bytes": os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES"),
        "python": platform.python_version(),
        "rustc": describe(["rustc", "--version"]),
        "checkout": describe(["git", "rev-parse", "HEAD"]),
        "version": describe([str(binary), "--version"]),
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "cache_mode": "default" if args.defaults else "explicit",
        "samples": args.samples,
        "warmups": args.warmups,
    }


def regressed(before: float, after: float) -> bool:
    # Compare unrounded medians. Equality at either boundary is allowed.
    baseline = Decimal(str(before))
    delta = Decimal(str(after)) - baseline
    return delta > 10 and delta * 100 > baseline * 15


def display(name: str, case: dict, previous: dict | None) -> list[str]:
    values = case["measurements"]
    times = [values[p]["median_ms"] for p in PHASES]
    peak = max(v["peak_kib"] for v in values.values()) / 1024
    notes = []
    slow = []
    if previous is not None:
        if case["inputs"]["sha256"] != previous["inputs"]["sha256"]:
            raise ValueError("benchmark inputs changed, cannot compare")
        if case["reports"] != previous["reports"]:
            notes.append("reports changed, deltas withheld")
            print(f"::warning::{name}: reports changed, performance comparison withheld")
        else:
            old = previous["measurements"]
            old_peak = max(v["peak_kib"] for v in old.values()) / 1024
            deltas = []
            for phase, elapsed in zip(PHASES, times):
                before = old[phase]["median_ms"]
                if before <= 0:
                    raise ValueError(f"invalid {phase} baseline")
                deltas.append(elapsed / before - 1)
                if regressed(before, elapsed):
                    slow.append(phase)
            if slow:
                notes.append("slower: " + ", ".join(slow))
            notes.append(" ".join(f"{d:+.1%}" for d in deltas) + f" RSS {peak / old_peak - 1:+.1%}")
    print(
        f"{name:20} {case['inputs']['sources']:5} "
        + " ".join(f"{t:{max(10, len(p))}.1f}" for p, t in zip(PHASES, times))
        + f" {peak:9.1f}  "
        + " | ".join(notes),
        flush=True,
    )
    return slow


def measure_case(
    args: argparse.Namespace, name: str, project: Project, previous: dict | None
) -> tuple[dict, list[str]]:
    """Keep the two builds adjacent. Confirm noisy phases in reverse order."""

    def measure(binary: Path, samples: int) -> dict:
        return benchmark(binary.resolve(), name, project, args.warmups, samples, args.defaults)

    if args.compare_binary:
        previous = measure(args.compare_binary, args.samples)
    case = measure(args.binary, args.samples)
    slow = display(name, case, previous)
    if args.compare_binary:
        case["baseline"] = previous
        if slow:
            samples = max(5, args.samples)
            print(f"Confirming {name} with {samples} samples per build in reverse order")
            repeat = measure(args.binary, samples)
            base = measure(args.compare_binary, samples)
            if repeat["reports"] != case["reports"] or base["reports"] != previous["reports"]:
                raise ValueError("reports changed during confirmation")
            repeated = display(name, repeat, base)
            case["confirmation"] = {"candidate": repeat, "baseline": base}
            slow = [phase for phase in slow if phase in repeated]
    if previous is not None:
        case["comparable"] = case["reports"] == previous["reports"]
        case["regressions"] = slow
    return case, slow


def write_summary(path: Path, result: dict) -> None:
    """Show each paired comparison on the workflow page, including skipped cases."""
    with path.open("a", encoding="utf-8") as out:
        print(f"## {result['metadata']['cache_mode'].capitalize()} cache mode", file=out)
        print(
            "\nCandidate medians in ms and change from base. See artifacts for repeats.\n", file=out
        )
        print("| Case | " + " | ".join(PHASES) + " | Result |", file=out)
        print("| --- | " + "---: | " * len(PHASES) + "--- |", file=out)
        for name, case in result["cases"].items():
            cells = [name]
            for phase in PHASES:
                ms = case["measurements"][phase]["median_ms"]
                before = case["baseline"]["measurements"][phase]["median_ms"]
                delta = f" ({ms / before - 1:+.1%})" if case["comparable"] else ""
                cells.append(f"{ms:.1f}{delta}")
            status = "Passed after repeat" if "confirmation" in case else "Passed"
            if not case["comparable"]:
                status = "Reports differ"
            elif case["regressions"]:
                status = "**Regression** " + ", ".join(case["regressions"])
            print("| " + " | ".join([*cells, status]) + " |", file=out)
        print(file=out)
        platforms = [n for n in SUITES["saas"] if n in result["cases"]]
        if platforms:
            print("### Shared service edits\n", file=out)
            print("| Platform | Paths before → after | Edited ms | Edited uncached ms | Peak MiB |", file=out)
            print("| --- | ---: | ---: | ---: | ---: |", file=out)
            for name in platforms:
                case = result["cases"][name]
                reports = case["reports"]
                values = case["measurements"]
                peak = max(v["peak_kib"] for v in values.values()) / 1024
                print(
                    f"| {name} | {reports['original']['paths']} → {reports['edited']['paths']} "
                    f"| {values['edited']['median_ms']:.1f} "
                    f"| {values['edited-no-cache']['median_ms']:.1f} | {peak:.1f} |",
                    file=out,
                )
            print(file=out)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=HERE.parent / "target/release/strato")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--suite", choices=SUITES, default="controlled")
    group.add_argument(
        "--case", action="append", choices=SUITES["all"], help="repeat to select cases"
    )
    parser.add_argument("--list", action="store_true", help="list suites without running Strato")
    parser.add_argument(
        "--fetch", action="store_true", help="download missing pinned wheels and source archives"
    )
    parser.add_argument("--warmups", type=int, default=1, help="discarded rounds per case")
    parser.add_argument("--defaults", action="store_true", help="omit the cache setting")
    parser.add_argument("--samples", type=int, default=5, help="measured rounds per case")
    parser.add_argument("--host", help="reference machine label")
    parser.add_argument("--output", type=Path, help="save raw samples and metadata as JSON")
    comparison = parser.add_mutually_exclusive_group()
    comparison.add_argument("--compare", type=Path, help="check against an earlier JSON run")
    comparison.add_argument(
        "--compare-binary", type=Path, help="measure a baseline CLI and confirm regressions"
    )
    args = parser.parse_args()
    if args.list:
        for suite, cases in SUITES.items():
            print(suite, *cases)
        return
    if sys.platform not in ("linux", "darwin"):
        parser.error("per-process peak RSS measurement requires Linux or macOS")
    if args.samples < 1 or args.warmups < 0:
        parser.error("use at least one sample and nonnegative warmups")
    if args.output and args.output.exists():
        parser.error(f"refusing to overwrite {args.output}")
    binary = args.binary.resolve()
    names = args.case or SUITES[args.suite]
    name = "setup"
    try:
        previous = json.loads(args.compare.read_bytes())["cases"] if args.compare else None
        if args.compare and not isinstance(previous, dict):
            raise ValueError("invalid comparison cases")
        run = {"metadata": metadata(binary, args), "cases": {}}
        if args.compare_binary:
            base = args.compare_binary.resolve()
            run["metadata"]["baseline_binary_sha256"] = hashlib.sha256(
                base.read_bytes()
            ).hexdigest()
            run["metadata"]["baseline_version"] = describe([str(base), "--version"])
        failures = []
        print("Median wall time (ms) and maximum resident memory (MiB)")
        print(f"{'case':20} files " + " ".join(f"{p:>10}" for p in PHASES) + "  peak MiB")
        for name in dict.fromkeys(names):
            if previous is not None and name not in previous:
                raise ValueError("case missing from comparison file")
            project = make_project(name, args.fetch)
            old = previous[name] if previous is not None else None
            case, slow = measure_case(args, name, project, old)
            run["cases"][name] = case
            for phase in slow:
                before = case.get("baseline", old)["measurements"][phase]["median_ms"]
                after = case["measurements"][phase]["median_ms"]
                failures.append(
                    f"{name} {phase}: {before:.3f} -> {after:.3f} ms "
                    f"(+{after - before:.3f} ms, {after / before - 1:+.1%})"
                )
        summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if args.compare_binary and summary:
            write_summary(Path(summary), run)
        if args.output:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            with args.output.open("x", encoding="utf-8") as out:
                json.dump(run, out, indent=2)
                out.write("\n")
    except (OSError, ValueError, KeyError, TypeError, zipfile.BadZipFile) as exc:
        parser.exit(2, f"{name}: {exc}\n")
    for failure in failures:
        print(f"::error::Performance regression: {failure}")
    if failures:
        parser.exit(1, f"{len(failures)} performance regression(s)\n")


if __name__ == "__main__":
    main()
