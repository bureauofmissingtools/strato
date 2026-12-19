"""Compare pinned Strato findings with and without supplied branch facts."""

import argparse
import csv
import hashlib
import json
import subprocess
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile

import guards

# Expected expanded counts by reviewed category. AsyncSSH includes only the
# six SFTP client copy methods. In the other packages every finding is reviewed.
EXPECTED = {
    "aiobotocore": {"guard": 2},
    "aioftp": {"keep": 9},
    "aiortc": {"keep": 3, "queue": 3},
    "asgiref": {"offload": 3},
    "asyncssh": {"guard": 32, "keep": 16, "unreviewed": 188},
    "discord_py": {"guard": 2, "keep": 4},
    "fsspec": {"keep": 28, "import": 78},
}
PROBES = {
    "aiobotocore": guards.aiobotocore,
    "discord_py": guards.discord_py,
    "asyncssh": guards.asyncssh,
}


def judgment(package, item):
    entry = item["chain"][0]["function"]
    terminal = item["terminal_location"]
    if package == "asyncssh":
        if entry in {"SFTPClient.get", "SFTPClient.mget"}:
            return "keep"
        if entry in {
            "SFTPClient.put",
            "SFTPClient.mput",
            "SFTPClient.copy",
            "SFTPClient.mcopy",
        }:
            return "guard"
        return "unreviewed"
    if package == "discord_py" and entry.endswith(".to_file"):
        return "guard"
    if package == "aiobotocore":
        return "guard"
    if package == "asgiref":
        return "offload"
    if package == "aiortc" and item["chain"][-1]["function"] == "queue.Queue.put":
        return "queue"
    if package == "fsspec" and terminal["file"] == "fsspec/config.py":
        if "fsspec.config.<module>" not in [node["function"] for node in item["chain"]]:
            raise ValueError("Unexpected direct config access")
        return "import"
    return "keep"


def scan(binary, root, grouped=False):
    cmd = [
        binary,
        "check",
        ".",
        "--no-cache",
        "--python-version",
        "3.12",
        "--output",
        "json",
    ]
    if not grouped:
        cmd.append("--all-paths")
    result = subprocess.run(cmd, cwd=root, check=False, capture_output=True)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr.decode())
    report = json.loads(result.stdout)
    coverage = report["coverage"]
    expected = {p.relative_to(root).as_posix() for p in root.rglob("*.py")}
    if coverage["failed_files"] or set(coverage["analyzed_files"]) != expected:
        raise ValueError("Incomplete source coverage")
    return report


def identity(d):
    def position(key):
        location = d[key + "_location"]
        return f"{location['file']}:{location['line']}:{location['column']}"

    return (
        d["chain"][0]["function"],
        position("intervention"),
        position("terminal"),
        d["code"],
        " -> ".join(node["function"] for node in d["chain"]),
    )


def unpack(wheel, root):
    (root / "pyproject.toml").write_text("[tool.strato]\n")
    with ZipFile(wheel) as sources:
        for name in sources.namelist():
            if name.endswith(".py") and ".dist-info/" not in name:
                sources.extract(name, root)


def groups(binary, root, expanded):
    diagnostics = scan(binary, root, grouped=True)["diagnostics"]
    if sum(1 + d.get("additional_paths", 0) for d in diagnostics) != len(expanded):
        raise ValueError("Grouped and expanded totals differ")
    return len(diagnostics)


def measure(binary, wheel, package, rows, runtime):
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        unpack(wheel, root)
        if runtime and package == "discord_py":
            import check_discord

            check_discord.run(root)
        report = scan(binary, root)
        baseline = report["diagnostics"]
        grouped = groups(binary, root, baseline)
        labels = Counter(judgment(package, d) for d in baseline)
        if labels != EXPECTED[package]:
            raise ValueError(f"{package} unexpected review counts {labels}")
        rows.extend((package, judgment(package, d), *identity(d)) for d in baseline)
        changed = grouped
        if package in PROBES:
            for control in (False, True):
                with TemporaryDirectory() as dest:
                    probe = Path(dest)
                    unpack(wheel, probe)
                    PROBES[package](probe, control)
                    result = scan(binary, probe)
                    expected = Counter(
                        identity(d)
                        for d in baseline
                        if control or judgment(package, d) != "guard"
                    )
                    actual = Counter(identity(d) for d in result["diagnostics"])
                    if actual != expected or result["warnings"] != report["warnings"]:
                        raise ValueError(
                            f"{package} control={control} unexpected change "
                            f"{expected - actual} {actual - expected}"
                        )
                    if not control:
                        changed = groups(binary, probe, result["diagnostics"])

        c = report["coverage"]
        print(
            f"{package:12} {c['source_files']:4} files, {c['unresolved_calls']:4} unknown, "
            f"{len(report['warnings']):3} warnings, {len(baseline):3} expanded, "
            f"removed {labels['guard']:2}, groups {grouped:2} -> {changed:2}"
        )
        return grouped, changed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("wheels", type=Path)
    parser.add_argument(
        "--rows", type=Path, help="Write the complete intervention ledger as TSV"
    )
    parser.add_argument(
        "--runtime",
        action="store_true",
        help="Execute selected hash-pinned discord.py methods with mocks",
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    rows = []
    before = after = 0
    for line in Path(__file__).with_name("wheels.txt").read_text().splitlines():
        requirement, digest = line.split(" --hash=sha256:")
        name, version = requirement.split("==")
        wheel = args.wheels / f"{name}-{version}-py3-none-any.whl"
        if hashlib.sha256(wheel.read_bytes()).hexdigest() != digest:
            raise ValueError(f"Unexpected artifact {wheel}")
        grouped, changed = measure(binary, wheel, name, rows, args.runtime)
        before += grouped
        after += changed
    print(f"Default groups {before} -> {after}")
    if (before, after) != (115, 111):
        raise ValueError("Grouped report changed")
    print(dict(sorted(Counter(row[1] for row in rows).items())))
    # Compare the exact baseline ledger, including per-intervention judgments.
    # New analyzers can have changed paths even with the same per-package counts.
    digest = hashlib.sha256(json.dumps(sorted(rows)).encode()).hexdigest()
    if digest != "ceaa574ad91fd992aa27fb8cc19af7f352f25bcff060d1887913cd6cdd2961f5":
        raise ValueError(
            "Baseline changed. Re-review interventions before drawing conclusions."
        )
    if args.rows:
        with args.rows.open("w", newline="") as output:
            writer = csv.writer(output, delimiter="\t", lineterminator="\n")
            writer.writerow(
                (
                    "wheel",
                    "review",
                    "entry",
                    "intervention",
                    "terminal",
                    "code",
                    "chain",
                )
            )
            writer.writerows(sorted(rows))


if __name__ == "__main__":
    main()
