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


def _delay(value):
    ms = float(value[:-2] if value.endswith("ms") else value)
    if not 0 < ms <= 1000:
        raise argparse.ArgumentTypeError("use a delay above 0 and at most 1000 ms")
    return ms


def _stress_summary(data):
    stress = data["stress"]
    lag = data["timer_lag"]
    budget = stress["max_lag_ms"]
    print(
        f"strato stress: injected {stress['filesystem_delay_ms']:g} ms per "
        f"filesystem call on the loop (count {stress['injections']}). "
        f"Max timer lag {lag['max_ms']:.3f} ms (sample count {lag['ticks']}).",
        file=sys.stderr,
    )
    if not data["profiled_runs"] or (
        data["profiled_runs"] != data["loop_runs"] or stress["interrupted_runs"]
    ):
        print(
            "strato stress: incomplete loop profiling. Check the asyncio loop "
            "implementation and other profilers.",
            file=sys.stderr,
        )
        return 2
    if not stress["injections"]:
        print(
            "strato stress: no delays injected. Check --root, workload coverage "
            "and whether the operations run in workers.",
            file=sys.stderr,
        )
    if not lag["ticks"]:
        print(
            "strato stress: no timer samples. Run a longer workload.", file=sys.stderr
        )
        return 2 if budget is not None else 0
    if budget is not None and lag["max_ms"] > budget:
        print(f"strato stress: exceeded the {budget:g} ms lag budget.", file=sys.stderr)
        return 1
    return 0


def _record(args):
    output = args.output.absolute()
    root = args.root.resolve(strict=True)
    if not root.is_dir():
        raise ValueError("--root must be a directory")
    if output.is_dir():
        raise ValueError("--output must name a file")
    if not math.isfinite(args.threshold_ms) or args.threshold_ms <= 0:
        raise ValueError("--threshold-ms must be finite and positive")
    stress = None
    if args.mode == "stress":
        budget = args.max_lag_ms
        if budget is not None and (not math.isfinite(budget) or budget <= 0):
            raise ValueError("--max-lag-ms must be finite and positive")
        stress = {
            "filesystem_delay_ms": args.filesystem_delay,
            "max_lag_ms": budget,
            "injections": 0,
            "interrupted_runs": 0,
        }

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
        startup = Path(directory) / "sitecustomize.py"
        startup.write_text(
            probe
            + "\n_restore_startup()\n"
            + f"_install({str(root)!a}, {str(result)!a}, {args.threshold_ms!r}, {stress!r})\n",
            encoding="utf-8",
        )
        env = os.environ.copy()
        path = os.pathsep + env["PYTHONPATH"] if "PYTHONPATH" in env else ""
        env["PYTHONPATH"] = directory + path
        status = subprocess.run(args.command[1:], check=False, env=env).returncode
        if status < 0:
            status = 128 - status
        try:
            if not result.exists():
                raise ValueError(
                    "no recording produced. Run a Python command with site startup "
                    "and PYTHONPATH enabled (without -I, -E or -S)"
                )
            recording = _load(result, "1.0")
            policy = _stress_summary(recording) if stress else 0
            result.replace(output)
        except (OSError, ValueError) as exc:
            print(f"strato {args.mode}: {exc}", file=sys.stderr)
            return status or 2
        return status or policy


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
        for diagnostic in _load(check, "1.1")["diagnostics"]:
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


def _text(data):
    lag = data["timer_lag"]
    stress = data.get("stress")
    interval = 1 if stress else 10
    lines = [
        (
            f"Profiled {data['profiled_runs']}/{data['loop_runs']} asyncio loop runs. "
            f"Dropped {data['dropped_calls']} calls."
        ),
        (
            f"Timer lag ({interval} ms interval): {lag['ticks']} ticks, "
            f"{lag['over_threshold']} at least {data['threshold_ms']:g} ms, "
            f"max {lag['max_ms']:.3f} ms."
        ),
        "Timing includes profiling overhead. Timer lag is not attributed to calls.",
        "Static callers are possible paths. Unobserved sites may be outside probe coverage.",
        "",
        "Site | Static callers | Observed calls | Total ms | Max ms | At threshold or above",
    ]
    if stress:
        lines.insert(
            0,
            f"Stress test. Timings include injected delays "
            f"({stress['injections']} × {stress['filesystem_delay_ms']:g} ms).",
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
    data = _load(args.file, "1.0")
    data["sites"] = _sites(data.pop("observations"), args.check)
    summary = _text(data)
    print(
        json.dumps(data, sort_keys=True, allow_nan=False)
        if args.output == "json"
        else summary
    )
    return 0


def main():
    parser = argparse.ArgumentParser(prog="strato")
    commands = parser.add_subparsers(dest="mode", required=True)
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
    stress = commands.add_parser(
        "stress", help="Delay project filesystem operations on the asyncio loop"
    )
    stress.add_argument("--output", type=Path, default=Path("strato-stress.json"))
    stress.add_argument("--root", type=Path, default=Path.cwd())
    stress.add_argument("--filesystem-delay", required=True, type=_delay, metavar="MS")
    stress.add_argument("--max-lag-ms", type=float, help="Maximum timer lag in ms")
    stress.add_argument("command", nargs=argparse.REMAINDER, help="-- python ...")
    stress.set_defaults(run=_record, threshold_ms=10)
    report = commands.add_parser("report", help="Summarize a local recording")
    report.add_argument("file", nargs="?", type=Path, default=_DEFAULT)
    report.add_argument("--check", type=Path, help="JSON from strato check --all-paths")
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
