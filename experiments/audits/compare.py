"""Compare two or more Strato binaries against the same pinned Python sources."""

import argparse
import csv
import hashlib
import json
import os
import subprocess
import time
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory


def table(name):
    with Path(__file__).with_name(name).open(encoding="utf-8") as src:
        return list(csv.DictReader(src, delimiter="\t"))


PINS = {row["repository"].split("/")[1]: row for row in table("pins.tsv")}
REVIEWS = table("reviews.tsv")
CHECK = ["check", ".", "--all-paths", "--output", "json", "--no-cache"]
FIELDS = (
    "paths",
    "sites",
    "tests",
    "examples",
    "other",
    "files",
    "failed_files",
    "skipped",
    "warnings",
    "imports",
    "unresolved",
    "seconds",
)


def git(directory, *args):
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-c", "core.hooksPath=/dev/null", *args],
        cwd=directory,
        text=True,
    ).strip()


def checkout(repos, name, fetch):
    pin = PINS[name]
    path = repos / name
    if not path.exists() and fetch:
        with TemporaryDirectory(dir=repos) as staging:
            clone = Path(staging) / name
            clone.mkdir()
            git(clone, "init", "-q")
            url = f"https://github.com/{pin['repository']}.git"
            git(clone, "fetch", "-q", "--depth=1", "--no-tags", url, pin["revision"])
            git(clone, "checkout", "-q", "--detach", pin["revision"])
            clone.rename(path)
    if not (path / ".git").is_dir():
        raise ValueError(
            f"Missing checkout {path}. Use --fetch to obtain missing pins."
        )
    if git(path, "rev-parse", "HEAD") != pin["revision"]:
        raise ValueError(f"Wrong revision in {path}")
    if git(path, "status", "--porcelain", "--ignored"):
        raise ValueError(f"Extra or modified files in {path}")
    return (path / pin["root"]).resolve(strict=True)


def origin(file):
    path = Path(file)
    stem = path.stem
    if stem == "conftest":
        return "tests"
    for kind in ("test", "example"):
        names = {kind, kind + "s"}
        if (
            stem in names
            or names.intersection(path.parent.parts)
            or stem.startswith(kind + "_")
            or stem.endswith("_" + kind)
        ):
            return kind + "s"
    return "other"


def position(location):
    return f"{location['file']}:{location['line']}:{location['column']}"


def summarize(name, report, status):
    coverage = report["coverage"]
    diagnostics = report["diagnostics"]
    warnings = report["warnings"]
    if status not in (0, 1) or status != report["exit_code"]:
        raise ValueError(f"Unexpected exit {status}")
    if (
        len(diagnostics) != coverage["findings"]
        or len(warnings) != coverage["warning_count"]
    ):
        raise ValueError("Diagnostic or warning totals do not reconcile with coverage")
    if not coverage["analyzed_files"]:
        raise ValueError("No analyzed files")
    origins = Counter()
    paths = Counter()
    sites = set()
    pairs = set()
    for row in diagnostics:
        entry = row["chain"][0]
        start = f"{entry['file']}:{entry['line']}"
        site = position(row["terminal_location"])
        origins[origin(entry["file"])] += 1
        sites.add(site)
        pairs.add((start, site.rsplit(":", 1)[0]))
        paths[start, position(row["intervention_location"]), site, row["code"]] += 1

    analyzed = set(coverage["analyzed_files"])
    judgments = []
    for review in REVIEWS:
        if review["project"] != name:
            continue
        pair = review["entry"], review["terminal"]
        if any(loc.rsplit(":", 1)[0] not in analyzed for loc in pair):
            raise ValueError(f"Reviewed files missing from analysis for {pair}")
        observed = "positive" if pair in pairs else "negative"
        judgments.append(
            {**review, "observed": observed, "pass": observed == review["expected"]}
        )

    metrics = {
        "paths": len(diagnostics),
        "sites": len(sites),
        "tests": origins["tests"],
        "examples": origins["examples"],
        "other": origins["other"],
        "files": len(analyzed),
        "failed_files": len(coverage["failed_files"]),
        "skipped": len(coverage["skipped"]),
        "warnings": len(warnings),
        "imports": sum(w["kind"] == "import" for w in warnings),
        "unresolved": coverage["unresolved_calls"],
    }
    return metrics, paths, sites, judgments


def run(binary, directory, name, root, timeout):
    raw = directory / f"{name}.json"
    errors = directory / f"{name}.stderr"
    env = os.environ.copy()
    for key in ("VIRTUAL_ENV", "PYTHONPATH", "CONDA_PREFIX"):
        env.pop(key, None)
    result = {"project": name}
    start = time.monotonic()
    try:
        with raw.open("wb") as stdout, errors.open("wb") as stderr:
            process = subprocess.run(
                [binary, *CHECK],
                check=False,
                cwd=root,
                env=env,
                stdout=stdout,
                stderr=stderr,
                timeout=timeout,
            )
        result["exit"] = process.returncode
        if process.returncode not in (0, 1):
            raise ValueError(f"Exit {process.returncode}. See {errors} and {raw}")
    except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
        result["failure"] = str(exc)
        return result, None
    finally:
        result["seconds"] = round(time.monotonic() - start, 3)
    try:
        report = json.loads(raw.read_bytes())
        metrics, paths, sites, judgments = summarize(name, report, process.returncode)
        result.update(
            metrics,
            reviews=judgments,
            policy_failures=report["coverage"]["policy_failures"],
        )
        return result, (paths, sites)
    except (ValueError, KeyError, TypeError, IndexError) as exc:
        result["failure"] = f"Invalid report in {raw}: {exc}"
        return result, None


def changes(before, after):
    old_paths, old_sites = before
    new_paths, new_sites = after
    return {
        "added_sites": sorted(new_sites - old_sites),
        "removed_sites": sorted(old_sites - new_sites),
        "added_paths": sorted((new_paths - old_paths).elements()),
        "removed_paths": sorted((old_paths - new_paths).elements()),
    }


def compare(baseline, candidate, before, after, directory):
    diff = changes(before, after)
    output = directory / f"{candidate['project']}.changes.json"
    output.write_text(json.dumps(diff, indent=2) + "\n")
    candidate["delta"] = {key: len(value) for key, value in diff.items()}
    candidate["delta"].update(
        {key: round(candidate[key] - baseline[key], 3) for key in FIELDS}
    )
    candidate["review_regressions"] = [
        new
        for old, new in zip(baseline["reviews"], candidate["reviews"], strict=True)
        if old["pass"] and not new["pass"]
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "binaries", type=Path, nargs="+", help="Baseline first, then candidates"
    )
    parser.add_argument(
        "--repos", type=Path, required=True, help="Dedicated checkouts directory"
    )
    parser.add_argument("--out", type=Path, required=True, help="New results directory")
    parser.add_argument(
        "--fetch", action="store_true", help="Fetch missing checkouts from GitHub"
    )
    parser.add_argument(
        "--project", choices=PINS, action="append", help="Repeat to select a subset"
    )
    parser.add_argument("--timeout", type=float, default=180, help="Seconds per scan")
    args = parser.parse_args()
    if len(args.binaries) < 2 or args.timeout <= 0:
        parser.error("Supply at least two binaries and a positive timeout")
    repos = args.repos.resolve()
    out = args.out.resolve()
    if out.is_relative_to(repos):
        parser.error("Keep results outside the checkouts directory")
    binaries = [binary.resolve(strict=True) for binary in args.binaries]
    names = sorted(set(args.project or PINS))
    repos.mkdir(parents=True, exist_ok=True)
    roots = {name: checkout(repos, name, args.fetch) for name in names}
    out.mkdir(parents=True)
    builds = []
    for index, binary in enumerate(binaries):
        (out / str(index)).mkdir()
        with binary.open("rb") as src:
            digest = hashlib.file_digest(src, "sha256").hexdigest()
        builds.append({"binary": str(binary), "sha256": digest})

    failed = False
    results = []
    print("project", "build", *FIELDS, "review_misses")
    for name, root in roots.items():
        for index, binary in enumerate(binaries):
            row, identities = run(binary, out / str(index), name, root, args.timeout)
            row["build"] = index
            results.append(row)
            if index == 0:
                before = identities
                baseline = row
            elif before is not None and identities is not None:
                compare(baseline, row, before, identities, out / str(index))
                failed |= bool(row["review_regressions"])
            if "failure" in row:
                print(name, index, "FAILED", row["failure"], flush=True)
                failed = True
                continue
            misses = sum(not r["pass"] for r in row["reviews"])
            print(name, index, *(row[k] for k in FIELDS), misses, flush=True)
            failed |= bool(
                row["failed_files"] or set(row["policy_failures"]) - {"findings"}
            )
    summary = {
        "command": CHECK,
        "builds": builds,
        "pins": {n: PINS[n] for n in names},
        "results": results,
    }
    (out / "summary.json").write_text(
        json.dumps(summary, indent=2, sort_keys=True) + "\n"
    )
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
