"""Check reviewed paths in pinned source trees without importing their code."""

from __future__ import annotations

import argparse
import ast
import json
import os
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path
from zipfile import BadZipFile

from reviews import FLOWER_WAIT, INLINE, ORIGINAL, Review

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "benchmark"))
import workloads


def check_pins() -> dict[str, int]:
    pins = json.loads((HERE / "pins.json").read_bytes())
    if not pins or pins.keys() != ORIGINAL.keys() or not INLINE.keys() <= pins.keys():
        raise ValueError("review and pin inventories differ")
    for name, pin in pins.items():
        if workloads.PACKAGES[name]["sha256"] != pin["sha256"]:
            raise ValueError(f"{name} changed, independently review the new sources")

    return {name: pin["sources"] for name, pin in pins.items()}


def edit(source: bytes, before: str, after: str) -> bytes:
    if source.count(before.encode()) != 1 or before.count("\n") != after.count("\n"):
        raise ValueError(f"expected one line-preserving edit at {before!r}")
    return source.replace(before.encode(), after.encode())


def variants(name: str, source: bytes):
    original = ORIGINAL[name]
    yield "original", source, original
    if name == "flower":
        source = edit(source, *FLOWER_WAIT)
        yield "worker", source, original
    control = INLINE.get(name)
    if control:
        for change in control.edits:
            source = edit(source, *change)
        yield "inline", source, Review(original.module, original.paths | control.paths)


def validate_sources(review: Review, files: dict[str, bytes]) -> None:
    # In particular, a deleted or renamed safe entry must not pass vacuously.
    tree = ast.parse(files[review.module], filename=review.module)
    entries = set()
    for node in tree.body:
        if isinstance(node, ast.AsyncFunctionDef):
            entries.add(node.name)
        elif isinstance(node, ast.ClassDef):
            entries.update(
                f"{node.name}.{fn.name}"
                for fn in node.body
                if isinstance(fn, ast.AsyncFunctionDef)
            )
    for prefix, findings in review.paths.items():
        if not prefix or not entries.issuperset(prefix):
            raise ValueError(f"missing async definition in {review.module}: {prefix}")
        for hit in findings:
            if (
                not 0
                < hit.terminal
                <= len(files[hit.terminal_file or review.module].splitlines())
            ):
                raise ValueError(f"terminal outside source: {hit}")


def validate_report(report: dict, files: dict[str, bytes], status: int) -> None:
    coverage = report["coverage"]
    paths = len(report["diagnostics"])
    sources = {name for name in files if name.endswith(".py")}
    if (
        report["version"] != "2.0"
        or status != report["exit_code"]
        or status != int(paths > 0)
        or paths != coverage["findings"]
        or paths != report["summary"]["paths"]
        or coverage["warning_count"] != len(report["warnings"])
        or coverage["waived"]
        or coverage["baselined"]
        or any(d.get("additional_paths") for d in report["diagnostics"])
    ):
        raise ValueError("inconsistent or suppressed report")
    if (
        coverage["failed_files"]
        or coverage["source_files"] != len(sources)
        or set(coverage["analyzed_files"]) != sources
        or set(coverage["stub_files"]) != files.keys() - sources
    ):
        raise ValueError("incomplete source inventory")
    unexpected = [w for w in report["warnings"] if w["kind"] != "import"]
    if unexpected:
        raise ValueError(f"unexpected analysis warnings: {unexpected[:3]}")


def compare(review: Review, diagnostics: list[dict]) -> None:
    expected = Counter()
    for prefix, findings in review.paths.items():
        for hit in findings:
            names = (
                (*prefix, hit.helper, hit.operation)
                if hit.helper
                else (*prefix, hit.operation)
            )
            expected[
                (
                    names,
                    review.module,
                    hit.intervention,
                    hit.terminal_file or review.module,
                    hit.terminal,
                    "STRATO002" if hit.helper else "STRATO001",
                )
            ] += 1
    actual = Counter()
    for d in diagnostics:
        chain = d["chain"]
        names = tuple(link["function"] for link in chain)
        if chain[0]["file"] != review.module or not any(
            names[: len(prefix)] == prefix for prefix in review.paths
        ):
            continue
        site, end = d["intervention_location"], d["terminal_location"]
        actual[
            (names, site["file"], site["line"], end["file"], end["line"], d["code"])
        ] += 1
    if expected != actual:
        raise ValueError(
            f"missing {dict(expected - actual)} unexpected {dict(actual - expected)}"
        )


def scan(binary: Path, root: Path, files: dict[str, bytes], review: Review) -> None:
    validate_sources(review, files)
    result = subprocess.run(
        [
            binary,
            "check",
            ".",
            "--public-api",
            "--all-paths",
            "--no-cache",
            "--python-version",
            "3.12",
            "--output",
            "json",
        ],
        cwd=root,
        capture_output=True,
        timeout=120,
        check=False,
        env={
            k: v
            for k, v in os.environ.items()
            if k not in {"VIRTUAL_ENV", "CONDA_PREFIX", "PYTHONPATH"}
        },
    )
    if result.returncode not in (0, 1) or result.stderr:
        raise ValueError(f"exit {result.returncode}: {result.stderr[:500]!r}")
    report = json.loads(result.stdout)
    validate_report(report, files, result.returncode)
    compare(review, report["diagnostics"])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--fetch", action="store_true", help="download missing pinned archives"
    )
    parser.add_argument("--project", choices=sorted(ORIGINAL), action="append")
    args = parser.parse_args()
    label = "setup"
    try:
        inventory = check_pins()
        binary = args.binary.resolve(strict=True)
        for name in sorted(set(args.project or ORIGINAL)):
            label = name
            files = workloads.archive_sources(name, args.fetch)
            if sum(k.endswith(".py") for k in files) != inventory[name]:
                raise ValueError("reviewed archive inventory changed")
            with tempfile.TemporaryDirectory(prefix="strato-accuracy-") as tmp:
                root = Path(tmp)
                (root / "pyproject.toml").write_text("[tool.strato]\n")
                for key, data in files.items():
                    dest = root / key
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(data)
                for variant, source, review in variants(
                    name, files[ORIGINAL[name].module]
                ):
                    label = f"{name}/{variant}"
                    files[review.module] = source
                    (root / review.module).write_bytes(source)
                    scan(binary, root, files, review)
                    print(f"OK {label}", flush=True)
    except (
        OSError,
        ValueError,
        KeyError,
        IndexError,
        TypeError,
        SyntaxError,
        subprocess.TimeoutExpired,
        BadZipFile,
    ) as exc:
        parser.exit(1, f"{label}: {exc}\n")


if __name__ == "__main__":
    main()
