"""Check reviewed paths in pinned source trees without importing their code."""

from __future__ import annotations

import argparse
import ast
import json
import os
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path
from zipfile import BadZipFile

import metrics
from reviews import (
    FOREIGN_REVIEW,
    FOREIGN_SOURCE,
    INLINE,
    ORIGINAL,
    PROBES,
    ROUTES,
    WORKER,
    Finding,
    Review,
    home_assistant_probes,
)

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "benchmark"))
import workloads

CASES = {p.stem: p for p in (HERE / "cases").glob("*.json")}
CALLERS = {p.stem: p for p in (HERE / "callers").glob("*.py")}
CALLER_MODULE = "strato_caller.py"
PROJECTS = ORIGINAL.keys() | CASES.keys()


def check_pins() -> dict[str, dict]:
    pins = json.loads((HERE / "pins.json").read_bytes())
    if (
        pins.keys() != PROJECTS
        or pins.keys() != workloads.PACKAGES.keys()
        or not CALLERS.keys() <= CASES.keys()
        or "homeassistant" in CALLERS
        or ORIGINAL.keys() & CASES.keys()
        or not ROUTES.keys() <= CASES.keys()
        or not INLINE.keys() <= PROJECTS
        or not WORKER.keys() <= INLINE.keys()
    ):
        raise ValueError("review and pin inventories differ")
    for name in sorted(pins):
        if workloads.PACKAGES[name]["sha256"] != pins[name]["sha256"]:
            raise ValueError(f"{name} changed, independently review the new sources")
    return pins


def application_reviews(cases: list[dict]) -> list[Review]:
    if not cases:
        raise ValueError("empty application review")
    reviews = []
    seen = set()
    for case in cases:
        if case.keys() - {"module", "entry", "prefix", "paths"}:
            raise ValueError(f"unknown review field: {case.keys()}")
        module, entry = case["module"], case["entry"]
        prefix = tuple(case.get("prefix", ()))
        key = (module, entry, prefix)
        if key in seen or (prefix and not case["paths"]):
            raise ValueError(f"duplicate or vacuous scope: {key}")
        seen.add(key)
        hits = []
        for row in case["paths"]:
            hit = Finding(*row)
            if hit.helper and not isinstance(hit.helper, list):
                raise ValueError(f"expected a list of helpers: {key}")
            helpers = tuple(hit.helper)
            if helpers[: len(prefix)] != prefix:
                raise ValueError(f"expected path outside scope: {key}")
            hits.append(hit._replace(helper=helpers))
        reviews.append(Review(module, {(entry,): tuple(hits)}, prefix))
    return reviews


def edit(source: bytes, before: str, after: str) -> bytes:
    if source.count(before.encode()) != 1 or before.count("\n") != after.count("\n"):
        raise ValueError(f"expected one line-preserving edit at {before!r}")
    return source.replace(before.encode(), after.encode())


def project_reviews(name: str) -> list[Review]:
    if name in ORIGINAL:
        return [ORIGINAL[name]]
    reviews = application_reviews(json.loads(CASES[name].read_bytes()))
    has_caller = any(r.module == CALLER_MODULE for r in reviews)
    if has_caller != (name in CALLERS):
        raise ValueError(f"{name}: caller and review must be provided together")
    return reviews


def variants(name: str, files: dict[str, bytes]):
    reviews = project_reviews(name)
    native = [r for r in reviews if r.module != CALLER_MODULE]
    yield "original", {}, native
    if name in CALLERS:
        yield "caller", {CALLER_MODULE: CALLERS[name].read_bytes()}, reviews
    elif name == "homeassistant":
        additions = {FOREIGN_REVIEW.module: FOREIGN_SOURCE}
        yield "foreign", additions, [*reviews, FOREIGN_REVIEW]

    control = INLINE.get(name)
    if control:
        # An edit must target exactly one original scope and retain every other one.
        (target,) = [r for r in native if control.paths.keys() <= r.paths.keys()]
        module = target.module
        source = files[module]
        if name in WORKER:
            source = edit(source, *WORKER[name])
            yield "worker", {module: source}, native
        for change in control.edits:
            source = edit(source, *change)
        updated = Review(module, target.paths | control.paths, target.helper_prefix)
        yield (
            "inline",
            {module: source},
            [updated if r is target else r for r in native],
        )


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
                < hit.intervention
                <= len(files[hit.intervention_file or review.module].splitlines())
            ):
                raise ValueError(f"intervention outside source: {hit}")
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


def expected_paths(review: Review) -> Counter:
    expected = Counter()
    for prefix, findings in review.paths.items():
        for hit in findings:
            helpers = hit.helper
            if isinstance(helpers, str):
                helpers = (helpers,) if helpers else ()
            names = (*prefix, *helpers, hit.operation)
            expected[
                (
                    names,
                    hit.intervention_file or review.module,
                    hit.intervention,
                    hit.terminal_file or review.module,
                    hit.terminal,
                    hit.code or ("STRATO002" if helpers else "STRATO001"),
                )
            ] += 1
    return expected


def path_key(d: dict) -> tuple:
    names = tuple(link["function"] for link in d["chain"])
    site, end = d["intervention_location"], d["terminal_location"]
    return names, site["file"], site["line"], end["file"], end["line"], d["code"]


def differences(review: Review, diagnostics: list[dict]) -> tuple[Counter, Counter]:
    expected = expected_paths(review)
    actual = Counter()
    prefixes = [p + review.helper_prefix for p in review.paths]
    for d in diagnostics:
        chain = d["chain"]
        names = tuple(link["function"] for link in chain)
        if chain[0]["file"] != review.module or not any(
            names[: len(prefix)] == prefix for prefix in prefixes
        ):
            continue
        actual[path_key(d)] += 1
    return expected - actual, actual - expected


def compare(review: Review, diagnostics: list[dict]) -> None:
    missing, extra = differences(review, diagnostics)
    if missing or extra:
        raise ValueError(f"missing {dict(missing)} unexpected {dict(extra)}")


def route_score(route: tuple[str, str, str], diagnostics: list[dict]) -> dict:
    caller, _, callee = route
    witnessed = False
    direct = 0
    for diagnostic in diagnostics:
        names = tuple(link["function"] for link in diagnostic["chain"])
        for i, name in enumerate(names[:-1]):
            if name == caller:
                witnessed |= names[i : i + 3] == route
                direct += names[i + 1] == callee
    return {"route": route, "missing": int(not witnessed), "unexpected": direct}


def probe_score(diagnostics: list[dict]) -> dict:
    expected = Counter(home_assistant_probes())
    actual = Counter()
    for diagnostic in diagnostics:
        end = diagnostic["terminal_location"]
        terminal = end["file"], end["line"]
        if terminal in PROBES:
            chain = diagnostic["chain"]
            names = tuple(link["function"] for link in chain)
            site = diagnostic["intervention_location"]
            actual[chain[0]["file"], names, site["file"], site["line"], terminal] += 1
    return {
        "scope": "Home Assistant environment probes",
        "missing": (expected - actual).total(),
        "unexpected": (actual - expected).total(),
    }


def scan(
    binary: Path,
    root: Path,
    files: dict[str, bytes],
    reviews: list[Review],
    label: str,
    audit: Path | None,
    measurements: dict | None = None,
) -> bool:
    for review in reviews:
        validate_sources(review, files)
    command = [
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
    ]
    options = {
        "cwd": root,
        "timeout": 120,
        "env": {
            k: v
            for k, v in os.environ.items()
            if k not in {"VIRTUAL_ENV", "CONDA_PREFIX", "PYTHONPATH"}
        },
    }
    if measurements is None:
        result = subprocess.run(command, capture_output=True, check=False, **options)
    else:
        result, arrivals = metrics.capture(command, **options)
    if result.returncode not in (0, 1) or result.stderr:
        raise ValueError(f"exit {result.returncode}: {result.stderr[:500]!r}")
    report = json.loads(result.stdout)
    validate_report(report, files, result.returncode)
    by_module: dict[str, list[dict]] = {}
    for diagnostic in report["diagnostics"]:
        module = diagnostic["chain"][0]["file"]
        by_module.setdefault(module, []).append(diagnostic)
    if measurements is not None:
        expected = {(r.module, key) for r in reviews for key in expected_paths(r)}
        first = next(
            (
                i
                for i, d in enumerate(report["diagnostics"])
                if (d["chain"][0]["file"], path_key(d)) in expected
            ),
            None,
        )

        def locations(field: str) -> int:
            sites = (d[field] for d in report["diagnostics"])
            return len({(loc["file"], loc["line"], loc["column"]) for loc in sites})

        measurements[label] = {
            "paths": len(report["diagnostics"]),
            "distinct_interventions": locations("intervention_location"),
            "distinct_terminals": locations("terminal_location"),
            "first_reviewed_ms": metrics.first_ms(result.stdout, arrivals, first),
            "first_reviewed_rank": first + 1 if first is not None else None,
            **metrics.async_coverage(files, report["coverage"]),
        }
    scores = []
    fail_fast = audit is None and measurements is None
    # Libraries with only caller cases have no findings in the untouched archive.
    if not reviews:
        count = len(report["diagnostics"])
        if fail_fast and count:
            raise ValueError(f"unexpected findings in original archive: {count}")
        scores.append({"scope": "original archive", "missing": 0, "unexpected": count})
    route = ROUTES.get(label.partition("/")[0])
    if route or label.startswith("homeassistant/"):
        score = (
            route_score(route, report["diagnostics"])
            if route
            else probe_score(report["diagnostics"])
        )
        if fail_fast and (score["missing"] or score["unexpected"]):
            raise ValueError(f"unexpected reachability: {score}")
        scores.append(score)
    if fail_fast:
        for review in reviews:
            compare(review, by_module.get(review.module, []))
        print(f"OK {label}", flush=True)
        return True

    if audit is not None:
        dest = audit / label
        shutil.copytree(root, dest / "source")
        (dest / "report.json").write_bytes(result.stdout)
    for review in reviews:
        for prefix, hits in review.paths.items():
            scope = Review(review.module, {prefix: hits}, review.helper_prefix)
            missing, extra = differences(scope, by_module.get(scope.module, []))
            scores.append(
                {
                    "module": scope.module,
                    "prefix": prefix + scope.helper_prefix,
                    "expected": len(hits),
                    "missing": missing.total(),
                    "unexpected": extra.total(),
                }
            )
    if measurements is not None:
        controls = [row for row in scores if row.get("expected") == 0]
        alarms = sum(row["unexpected"] > 0 for row in controls)
        measurements[label].update(
            quiet_scopes=len(controls),
            false_positive_scopes=alarms,
            quiet_scope_false_positive_rate=alarms / len(controls)
            if controls
            else None,
            expected_paths=sum(row.get("expected", 0) for row in scores),
            missing=sum(row["missing"] for row in scores),
            unexpected=sum(row["unexpected"] for row in scores),
        )
    if audit is not None:
        (dest / "scores.json").write_text(json.dumps(scores, indent=2) + "\n")
    missing_count = sum(row["missing"] for row in scores)
    extra_count = sum(row["unexpected"] for row in scores)
    passed = not (missing_count or extra_count)
    print(
        f"{'OK' if passed else 'FAIL'} {label} missing={missing_count} unexpected={extra_count}",
        flush=True,
    )
    return passed


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--fetch", action="store_true", help="download missing pinned archives"
    )
    parser.add_argument("--project", choices=sorted(PROJECTS), action="append")
    parser.add_argument(
        "--audit-dir",
        type=Path,
        help="save sources, full reports and scoped counts in a new directory",
    )
    parser.add_argument(
        "--metrics", type=Path, help="write per-scan quality and latency JSON"
    )
    args = parser.parse_args()
    measurements = {} if args.metrics else None
    if args.metrics and args.metrics.exists():
        parser.error(f"refusing to overwrite {args.metrics}")
    failed = False
    label = "setup"
    try:
        inventory = check_pins()
        binary = args.binary.resolve(strict=True)
        if args.audit_dir:
            args.audit_dir.mkdir(parents=True)
        for name in sorted(set(args.project or PROJECTS)):
            label = name
            pin = inventory[name]
            files = workloads.archive_sources(name, args.fetch)
            if sum(k.endswith(".py") for k in files) != pin["sources"]:
                raise ValueError("reviewed archive inventory changed")
            with tempfile.TemporaryDirectory(prefix="strato-accuracy-") as tmp:
                root = Path(tmp)
                (root / "pyproject.toml").write_text("[tool.strato]\n")
                # Give ty an empty environment instead of discovering host packages.
                env = root / ".venv"
                (env / "lib/python3.12/site-packages").mkdir(parents=True)
                (env / "pyvenv.cfg").write_text(
                    "home = /mock-python/bin\nversion = 3.12.0\ninclude-system-site-packages = false\n"
                )
                for key, data in files.items():
                    dest = root / key
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(data)
                for variant, changes, reviews in variants(name, files):
                    label = f"{name}/{variant}"
                    mode = "xb" if variant in {"caller", "foreign"} else "wb"
                    for module, source in changes.items():
                        with (root / module).open(mode) as changed:
                            changed.write(source)
                    if not scan(
                        binary,
                        root,
                        files | changes,
                        reviews,
                        label,
                        args.audit_dir,
                        measurements,
                    ):
                        failed = True
                    # Inline controls start from the original library without a caller.
                    if variant == "caller":
                        (root / CALLER_MODULE).unlink()
        if args.metrics:
            args.metrics.parent.mkdir(parents=True, exist_ok=True)
            with args.metrics.open("x", encoding="utf-8") as output:
                json.dump(measurements, output, indent=2)
                output.write("\n")
            summary = os.environ.get("GITHUB_STEP_SUMMARY")
            if summary:
                metrics.write_summary(Path(summary), measurements, workloads.SAAS)
        if failed:
            parser.exit(
                1, "reviewed paths differ, inspect --metrics or --audit-dir output\n"
            )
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
