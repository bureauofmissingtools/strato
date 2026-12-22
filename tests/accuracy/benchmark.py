"""Score pinned Strato scans against reviewed entry-to-terminal pairs (Python 3.11+)."""

import argparse
import csv
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from collections import Counter
from pathlib import Path, PurePosixPath
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
SPLITS = ("development", "heldout")
CHECK = ["check", ".", "--all-paths", "--output", "json", "--no-cache"]
PIN = ["repository", "revision", "root", "split"]
LABEL = ["project", "expected", "entry", "terminal", "method", "evidence"]


def table(path, fields):
    with path.open(encoding="utf-8", newline="") as src:
        rows = csv.DictReader(src, delimiter="\t", quoting=csv.QUOTE_NONE)
        if rows.fieldnames != fields:
            raise ValueError(f"{path.name}: expected columns {fields}")
        for row in rows:
            if None in row or not all(
                value and value.strip() for value in row.values()
            ):
                raise ValueError(f"{path.name}:{rows.line_num}: incomplete row")
            yield row


def relative(path):
    name = PurePosixPath(path)
    if (
        name.is_absolute()
        or ".." in name.parts
        or "\\" in path
        or ":" in path
        or str(name) != path
        or any(part.endswith((" ", ".")) for part in name.parts)
    ):
        raise ValueError(f"Unsafe relative path {path!r}")


def location(value):
    file, _, line = value.rpartition(":")
    if not file.endswith(".py") or not re.fullmatch("[1-9][0-9]*", line):
        raise ValueError(f"Expected a file.py:line position, got {value!r}")
    relative(file)
    return file, int(line)


def corpus(folder):
    pins = {}
    for pin in table(folder / "manifest.tsv", PIN):
        repo = pin["repository"]
        if not re.fullmatch(
            r"[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9_][\w.-]*", repo, re.ASCII
        ):
            raise ValueError(f"Invalid GitHub repository {repo!r}")
        name = repo.split("/")[1]
        if name.lower() in {n.lower() for n in pins}:
            raise ValueError(f"Duplicate project {name}")
        if (
            not re.fullmatch("[0-9a-f]{40}", pin["revision"])
            or pin["split"] not in SPLITS
        ):
            raise ValueError(f"Invalid pin or split for {name}")
        relative(pin["root"])
        pins[name] = pin
    if not pins:
        raise ValueError("No pinned projects")
    labels = {name: {} for name in pins}
    for file in sorted((folder / "reviews").glob("*.tsv")):
        for row in table(file, LABEL):
            name = row["project"]
            pair = (row["entry"], row["terminal"])
            for value in pair:
                location(value)
            if (
                name not in labels
                or row["expected"] not in ("positive", "negative")
                or row["method"] not in ("audit", "source")
            ):
                raise ValueError(f"{file.name}: invalid label for {name} {pair}")
            if pair in labels[name]:
                raise ValueError(f"Duplicate review for {name} {pair}")
            labels[name][pair] = row
    return pins, {
        name: [rows[k] for k in sorted(rows)] for name, rows in labels.items()
    }


def clean_env():
    # Never let caller repository settings (especially GIT_DIR or GIT_WORK_TREE)
    # redirect writes outside the disposable checkout.
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith("GIT_")
        and k not in ("VIRTUAL_ENV", "PYTHONPATH", "CONDA_PREFIX")
    }
    env.update(
        GIT_TERMINAL_PROMPT="0", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull
    )
    return env


def checkout(directory, pin):
    def git(*args):
        return subprocess.check_output(
            [
                "git",
                "-c",
                f"core.hooksPath={os.devnull}",
                "-c",
                "core.symlinks=false",
                *args,
            ],
            cwd=directory,
            env=clean_env(),
            text=True,
            timeout=180,
        ).strip()

    sha = pin["revision"]
    git("init", "--template=", "-q")
    git(
        "fetch",
        "-q",
        "--depth=1",
        "--no-tags",
        f"https://github.com/{pin['repository']}.git",
        sha,
    )
    git("checkout", "-q", "--no-recurse-submodules", "--detach", sha)
    if git("rev-parse", "HEAD") != sha:
        raise ValueError("Unexpected checkout revision")
    # Strato skips symlinks. core.symlinks=false prevents checkout from
    # creating them, but leaves text placeholders that would otherwise be
    # analyzed as Python (for example, the websockets tutorial).
    for item in git("ls-files", "--stage", "-z").split("\0"):
        if item.startswith("120000 "):
            name = item.split("\t", 1)[1]
            relative(name)
            (directory / name).unlink()
    root = (directory / pin["root"]).resolve(strict=True)
    if not root.is_relative_to(directory.resolve()) or not root.is_dir():
        raise ValueError("Invalid project root")
    return root


def check_sources(root, labels):
    lengths = {}
    for row in labels:
        for field in ("entry", "terminal"):
            file, line = location(row[field])
            if file not in lengths:
                path = (root / file).resolve(strict=True)
                if not path.is_relative_to(root.resolve()) or not path.is_file():
                    raise ValueError(f"Invalid source path {file}")
                lengths[file] = len(path.read_bytes().splitlines())
            if line > lengths[file]:
                raise ValueError(f"Review outside pinned source: {file}:{line}")


def position(frame):
    return f"{frame['file']}:{frame['line']}"


def representative(candidate, diagnostics):
    if "entry" in candidate:
        entry = candidate["entry"]
        return position(entry) if entry else None
    # 0.2.0 retained the first diagnostic at the winning context rank.
    # Replay that tie-break on expanded reports, never on a site alone.
    context = candidate.get("context")
    category = candidate.get("category")
    if not context or not category or "column" not in candidate["example"]:
        return None
    for row in diagnostics:
        chain = row["chain"]
        if (
            row["terminal_location"] == candidate["example"]
            and row.get("context") == context
            and row.get("category") == category
            and len(chain) >= 2
            and chain[-2].get("function") == candidate["function"]
        ):
            return position(chain[0])
    return None


def score(report, labels, status):
    """A finding is a pair regardless of duplicate paths or different columns."""
    c = report["coverage"]
    diagnostics = report["diagnostics"]
    files = set(c["analyzed_files"])
    if (
        status not in (0, 1)
        or status != report["exit_code"]
        or status != int(bool(c["policy_failures"]))
        or set(c["policy_failures"]) - {"findings"}
        or c["failed_files"]
        or not files
        or c["source_files"] != len(files)
        or c["waived"]
        or c["baselined"]
        or report["scan"]["baseline"]
        or not report["scan"]["all_paths"]
        or not report["scan"]["full_project"]
        or c["findings"] != len(diagnostics)
        or report["summary"]["paths"] != len(diagnostics)
        or len(report["warnings"]) != c["warning_count"]
    ):
        raise ValueError(
            "Incomplete analysis, suppressed findings or inconsistent counts"
        )
    pairs = {
        (position(d["chain"][0]), position(d["terminal_location"])) for d in diagnostics
    }
    reviews = []
    expected = {}
    for label in labels:
        pair = label["entry"], label["terminal"]
        if any(location(loc)[0] not in files for loc in pair):
            raise ValueError(f"Reviewed source missing from scan: {pair}")
        expected[pair] = label["expected"]
        observed = "positive" if pair in pairs else "negative"
        reviews.append(
            {**label, "observed": observed, "pass": observed == label["expected"]}
        )

    top = []
    for candidate in report["summary"]["candidates"]:
        if not candidate["application_paths"]:
            continue
        entry = representative(candidate, diagnostics)
        terminal = position(candidate["example"])
        pair = (entry, terminal)
        if entry and pair not in pairs:
            raise ValueError(f"Candidate absent from expanded paths: {pair}")
        top.append(
            {
                "entry": entry,
                "terminal": terminal,
                "function": candidate["function"],
                "confidence": candidate.get("confidence"),
                "expected": expected.get(pair, "unreviewed"),
            }
        )
        if len(top) == 3:
            break
    return {
        "reviews": reviews,
        "top3": top,
        "paths": len(diagnostics),
        "pairs": len(pairs),
        "unreviewed_pairs": len(pairs - expected.keys()),
        "files": len(files),
        "warnings": c["warning_count"],
        "skipped": len(c["skipped"]),
        "unresolved": c["unresolved_calls"],
    }


def ratio(hits, total):
    return hits / total if total else None


def metrics(rows):
    """Micro-average all completed projects. Keep incomplete scans visible."""
    complete = [r for r in rows if "failure" not in r]
    labels = [label for row in complete for label in row["reviews"]]
    matrix = Counter((r["expected"], r["observed"]) for r in labels)
    tp, fp = (matrix[k, "positive"] for k in ("positive", "negative"))
    fn, tn = (matrix[k, "negative"] for k in ("positive", "negative"))
    source = [
        r for r in labels if r["method"] == "source" and r["expected"] == "positive"
    ]
    found = sum(r["pass"] for r in source)
    candidates = [c for row in complete for c in row["top3"]]
    ranked = Counter(c["expected"] for c in candidates)
    levels = {}
    for candidate in candidates:
        level = (candidate.get("confidence") or {}).get("level", "unspecified")
        levels.setdefault(level, Counter())[candidate["expected"]] += 1
    ranked_hits = ranked["positive"]
    reviewed = ranked_hits + ranked["negative"]
    return {
        "projects": len(rows),
        "failed_projects": len(rows) - len(complete),
        **{
            k: sum(r[k] for r in complete)
            for k in (
                "files",
                "paths",
                "pairs",
                "unreviewed_pairs",
                "warnings",
                "skipped",
                "unresolved",
            )
        },
        "reviews": len(labels),
        "tp": tp,
        "fp": fp,
        "fn": fn,
        "tn": tn,
        "precision": ratio(tp, tp + fp),
        "recall": ratio(tp, tp + fn),
        "source_positives": len(source),
        "source_hits": found,
        "source_recall": ratio(found, len(source)),
        "top3_by_confidence": levels,
        "top3_total": ranked.total(),
        "top3_positive": ranked_hits,
        "top3_negative": ranked["negative"],
        "top3_reviewed": reviewed,
        "top3_unreviewed": ranked["unreviewed"],
        "top3_coverage": ratio(reviewed, ranked.total()),
        "top3_reviewed_precision": ratio(ranked_hits, reviewed),
        "top3_precision": None
        if ranked["unreviewed"]
        else ratio(ranked_hits, reviewed),
    }


def evaluate(binary, pin, labels):
    with TemporaryDirectory(prefix="strato-accuracy-") as tmp:
        root = checkout(Path(tmp), pin)
        check_sources(root, labels)
        result = subprocess.run(
            [binary, *CHECK],
            check=False,
            cwd=root,
            stdout=subprocess.PIPE,
            env=clean_env(),
            timeout=180,
        )
        if result.returncode not in (0, 1):
            raise ValueError(f"Strato exited {result.returncode}")
        return score(json.loads(result.stdout), labels, result.returncode)


def keyed(labels):
    return {
        (r["entry"], r["terminal"], r["expected"], r["method"]): r["pass"]
        for r in labels
    }


def compare(rows, previous):
    if (
        previous["version"] != 1
        or previous["command"] != CHECK
        or not isinstance(previous["projects"], dict)
    ):
        raise ValueError("Incompatible benchmark report")
    regressions = []
    for name, row in rows.items():
        if "failure" in row:
            continue
        before = previous["projects"].get(name)
        if not before or "failure" in before or row["pin"] != before["pin"]:
            raise ValueError(f"Missing or incompatible baseline for {name}")

        old = keyed(before["reviews"])
        new = keyed(row["reviews"])
        if old.keys() != new.keys():
            raise ValueError(f"Review set changed for {name}")
        for key in sorted(old):
            if old[key] and not new[key]:
                regressions.append(
                    {
                        "project": name,
                        "entry": key[0],
                        "terminal": key[1],
                        "expected": key[2],
                    }
                )
    return regressions


def gate_failures(heldout, regressions):
    failures = []
    if heldout["failed_projects"]:
        failures.append("Incomplete held-out scans")
    if heldout["top3_precision"] is None or heldout["top3_precision"] < 0.95:
        failures.append(
            "Need at least 95% held-out top-three precision with every displayed application candidate reviewed"
        )
    if heldout["source_recall"] is None or heldout["source_recall"] < 0.90:
        failures.append(
            "Need at least 90% held-out recall on independently selected positives"
        )
    if regressions is None:
        failures.append("No baseline supplied to check regressions")
    elif regressions:
        failures.append(f"{len(regressions)} previously passing reviews regressed")
    return failures


def run(args):
    pins, labels = corpus(HERE)
    requested = set(args.project or pins)
    unknown = requested - pins.keys()
    if unknown:
        raise ValueError(f"Unknown project(s): {sorted(unknown)}")
    names = sorted(
        name for name in requested if args.split in ("all", pins[name]["split"])
    )
    if not names or (args.project and len(names) != len(requested)):
        raise ValueError("No matching projects or --project outside selected split")
    unreviewed = [n for n in names if not labels[n]]
    if unreviewed:
        raise ValueError(f"Projects without reviews: {unreviewed}")
    if args.validate_only:
        return {
            "projects": len(names),
            "reviews": sum(len(labels[n]) for n in names),
        }, 0

    binary = shutil.which(args.binary)
    if not binary:
        raise ValueError(f"Cannot execute {args.binary}")
    binary = Path(binary).resolve(strict=True)
    with binary.open("rb") as src:
        digest = hashlib.file_digest(src, "sha256").hexdigest()
    before = json.loads(args.baseline.read_bytes()) if args.baseline else None
    projects = {}
    for name in names:
        print(f"Checking {name} ({pins[name]['split']})", file=sys.stderr, flush=True)
        row = projects[name] = {"pin": pins[name]}
        try:
            row.update(evaluate(binary, pins[name], labels[name]))
        except (
            OSError,
            ValueError,
            subprocess.SubprocessError,
            KeyError,
            TypeError,
            IndexError,
        ) as exc:
            row["failure"] = str(exc)
            print(f"{name}: {exc}", file=sys.stderr)
    results = list(projects.values())
    splits = {
        key: metrics([r for r in results if r["pin"]["split"] == key]) for key in SPLITS
    }
    regressions = compare(projects, before) if args.baseline else None
    failures = gate_failures(splits["heldout"], regressions)
    if any(
        pin["split"] == "heldout" and name not in projects for name, pin in pins.items()
    ):
        failures.append("Need the entire held-out split")
    totals = metrics(results)
    data = {
        "version": 1,
        "binary_sha256": digest,
        "command": CHECK,
        "projects": projects,
        "splits": splits,
        "totals": totals,
        "regressions": regressions,
        "gate_failures": failures,
    }
    return data, 2 if totals["failed_projects"] else int(args.gate and bool(failures))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", help="Strato executable to run")
    parser.add_argument("--split", choices=(*SPLITS, "all"), default="all")
    parser.add_argument(
        "--project", action="append", help="Repository basename, repeat for a subset"
    )
    parser.add_argument(
        "--out", type=Path, help="Write JSON to a file instead of stdout"
    )
    parser.add_argument(
        "--validate-only",
        action="store_true",
        help="Check the manifest and review data offline",
    )
    parser.add_argument(
        "--baseline", type=Path, help="Compare with a previous benchmark JSON report"
    )
    parser.add_argument(
        "--gate",
        action="store_true",
        help="Enforce held-out accuracy targets and reject regressions against --baseline",
    )
    args = parser.parse_args(argv)
    if args.validate_only:
        if args.binary or args.baseline or args.gate:
            parser.error("--validate-only takes no binary, --baseline or --gate")
    elif args.gate and not args.baseline:
        parser.error("--gate requires --baseline for the regression check")
    elif not args.binary:
        parser.error("Provide an executable or use --validate-only")
    try:
        data, status = run(args)
        text = json.dumps(data, indent=2, sort_keys=True) + "\n"
        if args.out:
            args.out.write_text(text, encoding="utf-8")
        else:
            sys.stdout.write(text)
        return status
    except (OSError, ValueError, KeyError, TypeError, csv.Error) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
