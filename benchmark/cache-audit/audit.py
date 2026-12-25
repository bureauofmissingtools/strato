"""Measure cache behavior of the Strato 0.5 CLI against its own uncached reports."""

import argparse
import collections
import hashlib
import json
import os
import re
import resource
import subprocess
import tempfile
import time
from pathlib import Path

import run  # Run with PYTHONPATH=benchmark


def wait_for_idle():
    """Optionally defer launch on a shared Linux workstation."""

    def busy_seconds():
        with Path("/proc/stat").open() as stats:
            ticks = list(map(int, stats.readline().split()[1:]))
        return sum(ticks[:3] + ticks[5:8]) / os.sysconf("SC_CLK_TCK")

    start = time.monotonic()
    while time.monotonic() - start < 120:
        before = time.monotonic()
        active = busy_seconds()
        time.sleep(0.15)
        if (busy_seconds() - active) / (time.monotonic() - before) < 2.5:
            return
    raise TimeoutError("host remained busy for two minutes")


def scan(binary, root, project, *, off=False, preload=False, trace=None, options=()):
    if os.environ.get("STRATO_BENCH_IDLE") == "1":
        wait_for_idle()
    command = [binary, "check", ".", "--output", "json", *project.flags, *options]
    if off:
        command.append("--no-cache")
    if trace:
        command = [
            "strace",
            "-f",
            "-qq",
            "-s",
            "512",
            "-e",
            "trace=%file",
            "-o",
            trace,
            *command,
        ]
    env = os.environ.copy()
    for key in ("VIRTUAL_ENV", "CONDA_PREFIX", "PYTHONPATH", "STRATO_AUDIT_PRELOAD"):
        env.pop(key, None)
    if preload:
        env["STRATO_AUDIT_PRELOAD"] = "1"
    with tempfile.TemporaryFile() as output:
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        start = time.perf_counter_ns()
        child = subprocess.run(
            command,
            check=False,
            cwd=root,
            env=env,
            stdout=output,
            stderr=subprocess.PIPE,
        )
        wall = (time.perf_counter_ns() - start) / 1e6
        after = resource.getrusage(resource.RUSAGE_CHILDREN)
        if child.returncode not in (0, 1):
            raise RuntimeError(child.stderr.decode()[-1200:])
        output.seek(0)
        report = json.load(output)
    assert report["exit_code"] == child.returncode
    cpu = (after.ru_utime - before.ru_utime + after.ru_stime - before.ru_stime) * 1000
    row = {"wall": round(wall, 3), "cpu": round(cpu, 3)}
    for line in child.stderr.decode().splitlines():
        fields = line.split()
        if fields and fields[0] in ("P", "C"):
            key = fields[1].lower()
            row[key] = int(fields[2]) / 1e6
            if fields[0] == "C":
                row[key + "_count"] = int(fields[3])
        elif fields and fields[0] == "D":
            keys = ("dep_setup", "dep_references", "dep_collect")
            for key, elapsed in zip(keys, fields[1:], strict=True):
                row[key] = row.get(key, 0) + int(elapsed) / 1e6
        elif fields and fields[0] == "N":
            row[fields[1]] = int(fields[2])
    if "parse" in row:
        for chain in (
            "snapshot opened mapped parse",
            "overrides semantics policy dependencies coverage graph",
        ):
            previous = 0
            for key in chain.split():
                previous, row[key] = row[key], row[key] - previous
        row["parse_total"] = sum(
            row[k] for k in ("snapshot", "opened", "mapped", "parse")
        )
        row["publish_manifest"] = row.pop("parse")
        row["syntax_only"] = row["extract"] - row["module_extract"]
        row = {k: round(v, 4) for k, v in row.items()}
    return report, row


def prepare(project, root):
    for name, contents in project.files.items():
        path = root / name
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_bytes(contents)
    (root / "pyproject.toml").write_bytes(run.CONFIG)


def disk_stats(root):
    namespace = root / ".strato_cache/strato-v2"
    counts = collections.Counter()
    for path in namespace.glob("*.bin"):
        if path.name == "manifest.bin":
            continue
        payload = path.read_bytes()
        data = json.loads(payload[len(b"Strato cache v2\n") + 64 :])["Syntax"]
        counts["syntax_files"] += 1
        counts["syntax_bytes"] += len(payload)
        for key in (
            "functions",
            "classes",
            "imports",
            "call_sites",
            "context",
            "raw_decorators",
        ):
            value = (
                data["raw_decorators"]
                if key == "raw_decorators"
                else data["syntax"][key]
            )
            counts[key] += len(
                json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()
            )
    counts["manifest_bytes"] = (namespace / "manifest.bin").stat().st_size
    counts["total_bytes"] = sum(p.stat().st_size for p in namespace.iterdir())
    return dict(counts)


def trace_io(binary, root, project, check):
    # No traced wall times are used. Count syscall entries, including lines
    # split by strace when other workers enter a syscall before it returns.
    data = {}
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "trace"
        for label in ("seed", "warm", "off", "edit"):
            if label == "edit":
                (root / project.edit).write_bytes(project.replacement)
            report, _ = scan(binary, root, project, off=label == "off", trace=path)
            check(report, label == "edit")
            counts = collections.Counter()
            for line in path.read_text().splitlines():
                entry = re.match(r"^\d+\s+(\w+)\(", line)
                if not entry:
                    continue
                op = entry[1]
                if ".strato_cache/" in line:
                    counts["cache_" + op] += 1
                    if op == "openat" and ".strato-owned" in line:
                        counts["owner_opens"] += 1
                    if op == "openat" and '.bin"' in line:
                        counts["record_opens"] += 1
                elif (
                    op == "openat"
                    and str(root) + "/" in line
                    and re.search(r'\.pyi?"', line)
                ):
                    counts["project_source_opens"] += 1
            data[label] = dict(counts)
            if label == "seed":
                data["size"] = disk_stats(root)
    return data


def paired(binary, root, project, check, pairs):
    # Keep the same cache present for both commands. Alternate order within
    # each edit direction so neither source state always goes first.
    seed, _ = scan(binary, root, project)
    check(seed, False)
    assert (root / ".strato_cache/strato-v2/manifest.bin").is_file()
    results = {}
    for mode in ("unchanged", "one_edit"):
        results[mode] = []
        for i in range(-2, pairs):
            edited = mode == "one_edit" and i % 2 == 0
            if mode == "one_edit":
                new = project.replacement if edited else project.files[project.edit]
                (root / project.edit).write_bytes(new)
            cached_first = (i if mode == "unchanged" else i // 2) % 2 == 0
            record = {}
            for off in (not cached_first, cached_first):
                report, row = scan(binary, root, project, off=off)
                check(report, edited)
                record["off" if off else "on"] = row
            if i >= 0:
                results[mode].append(record)
    return results


def profile(binary, root, project, check, rounds):
    count = len(project.files)
    data = collections.defaultdict(list)
    for i in range(-1, rounds):
        for phase, _ in run.round_commands(project, root, i):
            labels = [phase]
            if phase == "unchanged":
                labels.append("preloaded")
                if i % 2:
                    labels.reverse()
            for label in labels:
                report, row = scan(
                    binary,
                    root,
                    project,
                    off=phase in run.CONTROLS,
                    preload=label == "preloaded",
                )
                check(report, phase.startswith("edited"))
                expected = {"unchanged": count, "edited": count - 1}.get(label, 0)
                assert row["hit_count"] == expected
                assert (
                    row["errors_count"]
                    == row["source_count"]
                    == row["hash_count"]
                    == count
                )
                assert row["extract_count"] == (
                    0 if label == "preloaded" else count - expected
                )
                assert row["write_count"] == {"fresh": count, "edited": 1}.get(label, 0)
                if i >= 0:
                    data[label].append(row)
    return data


def mutations(binary, root, project):
    """Control every change against a separate cache-disabled check."""
    results: dict[str, list[int] | int] = {}
    config = root / "pyproject.toml"
    source = root / project.edit
    original = source.read_bytes()
    cache = root / ".strato_cache/strato-v2"
    manifest = cache / "manifest.bin"
    key = hashlib.sha256(f"syntax:{source}".encode()).hexdigest()
    artifact = cache / (key + ".bin")
    count = len(project.files)

    def compare(label, hits, writes, options=()):
        actual, row = scan(binary, root, project, options=options)
        control, _ = scan(binary, root, project, off=True, options=options)
        assert actual == control, label
        assert (row["hit_count"], row["write_count"]) == (hits, writes), (label, row)
        results[label] = [hits, writes, row["source_count"], row["errors_count"]]
        return actual

    config.write_bytes(run.CONFIG.replace(b"cache_enabled = true\n", b""))
    compare("default", 0, 0)
    assert not cache.exists()
    config.write_bytes(run.CONFIG)
    fresh = compare("fresh", 0, count)
    payload = artifact.read_bytes()
    index = manifest.stat().st_mtime_ns
    assert compare("warm", count, 0) == fresh
    stat = source.stat()
    os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns + 2_000_000_000))
    compare("touch", count, 0)
    compare("severity", count, 0, ("--severity", "warning"))
    assert manifest.stat().st_mtime_ns == index
    artifact.write_bytes(b"damaged")
    assert compare("corrupt_record", count - 1, 1) == fresh
    assert artifact.read_bytes() == payload
    artifact.unlink()
    compare("missing_record", count - 1, 1)
    stat = source.stat()
    assert b"0.1" in original
    source.write_bytes(original.replace(b"0.1", b"0.2", 1))
    os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns))
    assert compare("same_size_and_mtime", count - 1, 1) != fresh
    source.write_bytes(original)
    assert compare("revert", count - 1, 1) == fresh
    source.write_bytes(original.split(b"time.sleep")[0] + b"pass\n")
    cleared = compare("remove_blocker", count - 1, 1)
    assert cleared["summary"]["paths"] < fresh["summary"]["paths"]
    assert compare("warm_without_blocker", count, 0) == cleared
    source.write_bytes(original + b"if (\n")
    broken = compare("syntax_error", count - 1, 1)
    assert broken["coverage"]["warning_count"] > fresh["coverage"]["warning_count"]
    assert compare("warm_syntax_error", count, 0) == broken
    source.write_bytes(original)
    assert compare("repair_source", count - 1, 1) == fresh
    new = root / "new_file.py"
    new.write_text("def helper(): pass\n")
    compare("add", count, 1)
    new.rename(root / "renamed.py")
    compare("rename", count, 1)
    (root / "renamed.py").unlink()
    compare("remove", count, 0)
    results["orphan_count"] = len(list(cache.glob("*.bin"))) - 1 - count
    manifest.write_bytes(b"damaged")
    compare("corrupt_manifest", 0, count)
    config.write_bytes(run.CONFIG.replace(b"3.12", b"3.11"))
    compare("python_change", 0, count)
    compare("warm_after_python_change", count, 0)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["paired", "profile", "mutations", "trace"])
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--case", action="append", choices=["shared-500", "stack-500"])
    parser.add_argument("--pairs", type=int, default=16)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--host", default=None)
    args = parser.parse_args()
    if not __debug__:
        parser.error("audit requires Python assertions")
    if args.output.exists() or args.pairs < 1 or args.rounds < 1:
        parser.error("select a new output path and positive sample counts")
    binary = args.binary.resolve(strict=True)
    baseline = json.loads((run.HERE / "linux-2026-12-24-after.json").read_text())[
        "cases"
    ]
    args.samples, args.warmups = {
        "paired": (args.pairs, 2),
        "profile": (args.rounds, 1),
    }.get(args.mode, (1, 0))
    results = {"mode": args.mode, "metadata": run.metadata(binary, args), "cases": {}}
    for name in args.case or ["shared-500", "stack-500"]:
        project = run.make_project(name)
        inputs = run.inventory(project)
        inputs["flags"] = list(inputs["flags"])
        if inputs != baseline[name]["inputs"]:
            raise ValueError(f"{name} inputs changed")
        with tempfile.TemporaryDirectory(prefix="strato-bench-") as tmp:
            root = Path(tmp).resolve()
            prepare(project, root)
            reports = {}

            def check(report, edited, *, name=name, project=project, reports=reports):
                value = run.validate(name, project, report)
                key = "edited" if edited else "original"
                if reports.setdefault(key, value) != value:
                    raise ValueError(f"{name} report drift in {key}")

            if args.mode == "trace":
                rows = trace_io(binary, root, project, check)
            elif args.mode == "paired":
                rows = paired(binary, root, project, check, args.pairs)
            elif args.mode == "profile":
                rows = profile(binary, root, project, check, args.rounds)
            else:
                rows = mutations(binary, root, project)
            results["cases"][name] = {
                "inputs": inputs,
                "reports": reports,
                "samples": rows,
            }
            if reports and reports != baseline[name]["reports"]:
                print(
                    f"{name} differs from the Linux baseline. Check resolver environment."
                )
            print(name, "complete", flush=True)
    args.output.write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
