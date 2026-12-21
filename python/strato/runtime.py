"""Opt-in local asyncio observations. No application imports in the reporter."""

import argparse
import json
import math
import os
import subprocess
import sys
import tempfile
from pathlib import Path

_DEFAULT = Path("strato-runtime.json")


def _record(args):
    output = args.output.absolute()
    root = args.root.resolve(strict=True)
    if not root.is_dir():
        raise ValueError("--root must be a directory")
    if output.is_dir():
        raise ValueError("--output must name a file")
    if not math.isfinite(args.threshold_ms) or args.threshold_ms <= 0:
        raise ValueError("--threshold-ms must be finite and positive")
    # The standalone binary embeds the probe. The Python package ships it
    # alongside this module. The target interpreter need not install Strato.
    probe = globals().get("_PROBE")
    if probe is None:
        probe = (
            Path(__file__).with_name("_runtime_probe.py").read_text(encoding="utf-8")
        )
    with tempfile.TemporaryDirectory(
        prefix=".strato-record-", dir=output.parent
    ) as directory:
        result = Path(directory) / "recording.json"
        status = _invoke(args, root, probe, result)
        try:
            if not result.exists():
                raise ValueError(
                    "no recording produced. Run a Python command with site startup "
                    "and PYTHONPATH enabled (without -I, -E or -S)"
                )
            recording = _load(result, "1.0")
            result.replace(output)
        except (OSError, ValueError) as exc:
            print(f"strato record: {exc}", file=sys.stderr)
            return status or 2
    if not status:
        _preview(recording, args.output)
    return status


def _invoke(args, root, probe, result):
    directory = str(result.parent)
    startup = Path(directory) / "sitecustomize.py"
    startup.write_text(
        probe
        + "\n_restore_startup()\n"
        + f"_install({str(root)!a}, {str(result)!a}, {args.threshold_ms!r})\n",
        encoding="utf-8",
    )
    env = os.environ.copy()
    path = os.pathsep + env["PYTHONPATH"] if "PYTHONPATH" in env else ""
    env["PYTHONPATH"] = directory + path
    status = subprocess.run(args.command[1:], check=False, env=env).returncode
    if status < 0:
        status = 128 - status
    return status


def _load(path, version):
    with path.open(encoding="utf-8") as stream:
        data = json.load(stream)
    if not isinstance(data, dict) or data.get("version") != version:
        raise ValueError(f"{path}: expected version {version}")
    return data


def _sites(observations, check):
    # The profiler supplies a line, not a source range. Several static paths
    # can end at one site, and several sites can share a line and operation.
    callers = {}
    if check:
        for diagnostic in check["diagnostics"]:
            location = diagnostic["terminal_location"]
            chain = diagnostic["chain"]
            key = (
                Path(location["file"]).as_posix(),
                location["line"],
                chain[-1]["function"],
            )
            columns = callers.setdefault(key, {})
            columns.setdefault(location["column"], set()).add(chain[0]["function"])

    rows = []
    for observation in observations:
        key = (observation["file"], observation["line"], observation["operation"])
        columns = callers.get(key, {})
        row = dict(observation, static_callers=[], column=None)
        if len(columns) == 1:
            column, names = callers.pop(key).popitem()
            row.update(column=column, static_callers=sorted(names), match="site")
        elif columns:
            row["match"] = "ambiguous"
        else:
            row["match"] = "unmatched" if check else "unchecked"
        rows.append(row)
    for (file, line, operation), columns in callers.items():
        for column, names in columns.items():
            rows.append(
                {
                    "file": file,
                    "line": line,
                    "column": column,
                    "operation": operation,
                    "static_callers": sorted(names),
                    "match": "unobserved",
                    "calls": 0,
                    "total_ms": 0.0,
                    "max_ms": 0.0,
                    "over_threshold": 0,
                }
            )
    return sorted(
        rows,
        key=lambda row: (
            -row["total_ms"],
            row["file"] or "",
            row["line"] or 0,
            row["column"] or 0,
            row["operation"],
        ),
    )


def _reconcile(data, check):
    scan = check.get("scan", {})
    coverage = check.get("coverage", {})
    analyzed = {Path(f).as_posix() for f in coverage.get("analyzed_files", [])}
    limitations = []
    if not scan.get("all_paths") or any(
        d.get("additional_paths") for d in check["diagnostics"]
    ):
        limitations.append("rerun check with --all-paths")
    if (
        not scan.get("full_project")
        or not analyzed
        or coverage.get("failed_files")
        or check.get("exit_code") not in (0, 1)
    ):
        limitations.append("supply a full project check without failed files")
    if scan.get("baseline") or coverage.get("baselined") or coverage.get("waived"):
        limitations.append("remove baselines and waivers before comparing")
    if (
        not data["profiled_runs"]
        or data["profiled_runs"] != data["loop_runs"]
        or data["dropped_calls"]
    ):
        limitations.append(
            "repeat the recording with full profiling and no dropped calls"
        )

    # Evidence on the same line can help explain a gap, but it cannot prove
    # which call ran. Never attach callers by proximity or method name alone.
    targets = {}
    for row in data["sites"]:
        if row["column"] is not None:
            key = (row["file"], row["line"])
            targets.setdefault(key, set()).add(row["operation"])
    unresolved = {}
    for file, positions in coverage.get("unresolved_sites", {}).items():
        file = Path(file).as_posix()
        for pos in positions:
            key = (file, pos["line"])
            unresolved.setdefault(key, set()).add(pos["column"])

    result = {
        "matched_sites": 0,
        "ambiguous_sites": 0,
        "unobserved_sites": 0,
        "external_sites": 0,
        "outside_scan_sites": 0,
        "unmatched_sites": 0,
        "unmatched_calls": 0,
        "limitations": limitations,
        "gaps": [],
    }
    for row in data["sites"]:
        match = row["match"]
        if match != "unmatched":
            result["matched_sites" if match == "site" else match + "_sites"] += 1
            continue
        if not row["file"] or not row["line"]:
            row["reason"] = "external"
            result["external_sites"] += 1
            continue
        if row["file"] not in analyzed:
            row["reason"] = "outside_scan"
            result["outside_scan_sites"] += 1
            continue
        key = (row["file"], row["line"])
        if key in unresolved:
            row["reason"] = "unresolved_line"
        elif key in targets:
            row["reason"] = "different_operation"
        else:
            row["reason"] = "no_terminal"
        result["unmatched_sites"] += 1
        result["unmatched_calls"] += row["calls"]
        result["gaps"].append(
            dict(
                row,
                static_operations=sorted(targets.get(key, ())),
                unresolved_columns=sorted(unresolved.get(key, ())),
            )
        )
    return result


def _gap_text(result):
    def count(number, noun):
        return f"{number} {noun}" if number == 1 else f"{number} {noun}s"

    lines = [
        "",
        (
            f"Static comparison found {result['matched_sites']} matched, "
            f"{result['ambiguous_sites']} ambiguous, "
            f"{result['unobserved_sites']} unobserved, "
            f"{result['external_sites']} external or unknown, "
            f"{result['outside_scan_sites']} outside analyzed files."
        ),
        (
            f"Observed {count(result['unmatched_calls'], 'call')} across "
            f"{count(result['unmatched_sites'], 'site')} in analyzed files "
            "without a matching terminal."
        ),
    ]
    for limitation in result["limitations"]:
        lines.append(f"For a complete comparison, {limitation}.")
    for gap in result["gaps"]:
        hints = []
        if gap["unresolved_columns"]:
            columns = gap["unresolved_columns"]
            if len(columns) == 1:
                hints.append(f"unresolved call at column {columns[0]}")
            else:
                hints.append(
                    "unresolved calls at columns " + ", ".join(map(str, columns))
                )
        if gap["static_operations"]:
            hints.append(
                "static operations here include " + ", ".join(gap["static_operations"])
            )
        lines.append(
            f"  {gap['file']}:{gap['line']} {gap['operation']} "
            f"({count(gap['calls'], 'call')}, {gap['total_ms']:.3f} ms total) - "
            + " / ".join(hints or ["no reported terminal on this line"])
        )
    if result["gaps"] or result["outside_scan_sites"]:
        lines.append(
            "Check the source revision, --root and static call paths before triage."
        )
    return lines


def _timing(data):
    lag = data["timer_lag"]
    return [
        (
            f"Profiled {data['profiled_runs']}/{data['loop_runs']} asyncio loop runs. "
            f"Dropped {data['dropped_calls']} calls."
        ),
        (
            f"Timer lag (10 ms interval): {lag['ticks']} ticks, "
            f"{lag['over_threshold']} at least {data['threshold_ms']:g} ms, "
            f"max {lag['max_ms']:.3f} ms."
        ),
        "Timing includes profiling overhead. Timer lag is not attributed to calls.",
    ]


def _preview(data, path):
    # Keep stdout available for the workload, including machine-readable output.
    lines = _timing(data)
    sites = _sites(data["observations"], None)
    if not data["profiled_runs"]:
        lines.append(
            "No asyncio loop was profiled. Check the loop and other profilers."
        )
    elif not sites:
        lines.append("No supported calls observed on the profiled loop.")
    for site in sites[:3]:
        location = f"{site['file']}:{site['line']}" if site["file"] else "<unknown>"
        calls = "1 call" if site["calls"] == 1 else f"{site['calls']} calls"
        lines.append(
            f"  {location} {site['operation']}  {calls}, {site['total_ms']:.3f} ms total"
        )
    lines.append(f"Recording saved to {path}. Use strato report --help for details.")
    print("\n".join(lines), file=sys.stderr)


def _text(data):
    lines = _timing(data)
    lines.append(
        "Static callers are possible paths. Unobserved sites may be outside probe coverage."
    )
    if "reconciliation" in data:
        lines.extend(_gap_text(data["reconciliation"]))
    lines.extend(
        [
            "",
            "Site | Static callers | Observed calls | Total ms | Max ms | At threshold or above",
        ]
    )
    for row in data["sites"]:
        location = f"{row['file']}:{row['line']}" if row["file"] else "<unknown>"
        if row["column"]:
            location += f":{row['column']}"
        callers = ", ".join(row["static_callers"]) or row["match"]
        lines.append(
            f"{location} {row['operation']} | {callers} | {row['calls']} | "
            f"{row['total_ms']:.3f} | {row['max_ms']:.3f} | {row['over_threshold']}"
        )
    return "\n".join(lines)


def _report(args):
    if args.fail_on_unmatched and not args.check:
        raise ValueError("--fail-on-unmatched requires --check")
    data = _load(args.file, "1.0")
    if "stress" in data:
        raise ValueError(
            "injected timings are unsupported. Capture a fresh strato record run"
        )
    check = _load(args.check, "1.1") if args.check else None
    data["sites"] = _sites(data.pop("observations"), check)
    status = 0
    if check:
        result = _reconcile(data, check)
        if args.fail_on_unmatched and result["limitations"]:
            raise ValueError("--fail-on-unmatched: " + ". ".join(result["limitations"]))
        status = int(args.fail_on_unmatched and bool(result["unmatched_sites"]))
        data["reconciliation"] = result
    summary = _text(data)
    print(
        json.dumps(data, sort_keys=True, allow_nan=False)
        if args.output == "json"
        else summary
    )
    return status


def main():
    parser = argparse.ArgumentParser(prog="strato")
    commands = parser.add_subparsers(required=True)
    record = commands.add_parser(
        "record", help="Observe a Python asyncio workload locally"
    )
    record.add_argument("--output", type=Path, default=_DEFAULT, help="Recording file")
    record.add_argument("--root", type=Path, default=Path.cwd(), help="Project root")
    record.add_argument(
        "--threshold-ms", type=float, default=10, help="Slow call and lag threshold"
    )
    record.add_argument("command", nargs=argparse.REMAINDER, help="-- python ...")
    record.set_defaults(run=_record)
    report = commands.add_parser("report", help="Summarize a local recording")
    report.add_argument("file", nargs="?", type=Path, default=_DEFAULT)
    report.add_argument("--check", type=Path, help="JSON from strato check --all-paths")
    report.add_argument(
        "--fail-on-unmatched",
        action="store_true",
        help="Fail on observed calls missing from a full project check",
    )
    report.add_argument("--output", choices=["text", "json"], default="text")
    report.set_defaults(run=_report)

    args = parser.parse_args()
    if args.run is _record and (len(args.command) < 2 or args.command[0] != "--"):
        parser.error("expected -- python ...")
    try:
        return args.run(args)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    except (KeyError, TypeError, IndexError, AttributeError) as exc:
        parser.error(f"malformed recording or check report ({exc})")


if __name__ == "__main__":
    sys.exit(main())
