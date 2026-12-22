"""Launch a trusted asyncio workload and collect its local observations."""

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
            recording = _collect(result, args.threshold_ms)
            with result.open("w", encoding="utf-8") as stream:
                json.dump(recording, stream, sort_keys=True, allow_nan=False)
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


def _collect(result, threshold_ms):
    # Each process reports cumulative counts exactly once. Keep paths and
    # operations grouped across workers, including anonymized external calls.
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
    for path in [result, *sorted(result.parent.glob("worker-*.json"))]:
        with path.open(encoding="utf-8") as stream:
            part = json.load(stream)
        for field in ("loop_runs", "profiled_runs", "dropped_calls"):
            data[field] += part[field]
        timer = part["timer_lag"]
        lag["ticks"] += timer["ticks"]
        lag["over_threshold"] += timer["over_threshold"]
        lag["max_ms"] = max(lag["max_ms"], timer["max_ms"])
        for row in part["observations"]:
            key = (row["file"] or "", row["line"] or 0, row["operation"])
            if key not in sites:
                if len(sites) >= 4096:
                    data["dropped_calls"] += row["calls"]
                else:
                    sites[key] = row
                continue
            total = sites[key]
            for field in ("calls", "total_ms", "over_threshold"):
                total[field] += row[field]
            total["max_ms"] = max(total["max_ms"], row["max_ms"])
    data["observations"] = [sites[key] for key in sorted(sites)]
    return data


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
    sites = sorted(data["observations"], key=lambda row: -row["total_ms"])
    if not data["profiled_runs"]:
        lines.append(
            "No asyncio loop was profiled. Check the loop, subprocesses and other profilers."
        )
    elif data["profiled_runs"] < data["loop_runs"]:
        lines.append("Some loop runs were not fully profiled. Check other profilers.")
    elif not sites:
        lines.append("No supported calls observed on the profiled loop.")
    for site in sites[:3]:
        location = f"{site['file']}:{site['line']}" if site["file"] else "<unknown>"
        calls = "1 call" if site["calls"] == 1 else f"{site['calls']} calls"
        lines.append(
            f"  {location} {site['operation']}  {calls}, {site['total_ms']:.3f} ms total"
        )
    lines.append(f"Recording saved to {path}.")
    print("\n".join(lines), file=sys.stderr)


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
    args = parser.parse_args()
    if len(args.command) < 2 or args.command[0] != "--":
        parser.error("expected -- python ...")
    try:
        return _record(args)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
