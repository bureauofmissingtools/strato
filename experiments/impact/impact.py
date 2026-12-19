"""Estimate the reach of fixing synchronous helpers from Strato --all-paths JSON."""

import argparse
import json
from collections import defaultdict
from pathlib import Path
from typing import NamedTuple


class Definition(NamedTuple):
    file: str
    line: int
    name: str

    @classmethod
    def from_link(cls, link):
        if not (link["file"] and link["line"] and link["is_first_party"]):
            raise ValueError(f"Cannot locate definition of {link['function']}")
        return cls(link["file"], link["line"], link["function"])

    @property
    def location(self):
        return f"{self.file}:{self.line}"


def module(link):
    return link["function"].split(".")[-1] == "<module>"


class Impact:
    """Index rows, since different async entries can share a fingerprint."""

    def __init__(self, report, *, without_modules=False):
        self.entries = defaultdict(set)
        self.helpers = defaultdict(set)
        self.modules = set()
        self.rows = set()
        self.sites = set()
        for idx, diagnostic in enumerate(report["diagnostics"]):
            if diagnostic.get("additional_paths"):
                raise ValueError("Grouped report. Rerun strato check with --all-paths")
            chain = diagnostic["chain"]
            if len(chain) < 2 or not chain[0]["is_async"]:
                raise ValueError("Expected an async entry and a blocking target")
            if any(module(link) for link in chain[:-1]):
                self.modules.add(idx)
                if without_modules:
                    continue
            self.rows.add(idx)
            self.sites.add(diagnostic["terminal_fingerprint"])
            self.entries[Definition.from_link(chain[0])].add(idx)
            # Keep direct blockers in the entry's denominator. Only synchronous
            # project definitions before the final blocking target are candidates.
            for link in chain[1:-1]:
                if link["is_first_party"] and not link["is_async"] and not module(link):
                    self.helpers[Definition.from_link(link)].add(idx)

    def summary(self):
        covered = set().union(*self.helpers.values())
        return {
            "findings": len(self.rows),
            "entries": len(self.entries),
            "terminal_sites": len(self.sites),
            "helpers": len(self.helpers),
            "findings_without_helper": len(self.rows - covered),
            "module_findings_in_input": len(self.modules),
        }

    def evaluate(self, fixed):
        removed = set().union(*(self.helpers[helper] for helper in fixed))
        return {
            "affected": sum(
                not rows.isdisjoint(removed) for rows in self.entries.values()
            ),
            "cleared": sum(rows <= removed for rows in self.entries.values()),
            "findings": len(removed),
            "via_module": len(removed & self.modules),
        }

    def ranking(self):
        rows = [
            {
                "name": helper.name,
                "location": helper.location,
                **self.evaluate([helper]),
            }
            for helper in self.helpers
        ]
        return sorted(
            rows,
            key=lambda r: (
                -r["affected"],
                -r["cleared"],
                -r["findings"],
                r["location"],
                r["name"],
            ),
        )

    def plan(self, locations):
        fixed = set()
        previous = 0
        steps = []
        for location in locations:
            matches = [h for h in self.helpers if h.location == location]
            if len(matches) != 1:
                raise ValueError(f"Expected one synchronous helper at {location}")
            helper = matches[0]
            fixed.add(helper)
            stats = self.evaluate(fixed)
            steps.append(
                {
                    "name": helper.name,
                    "newly_cleared": stats["cleared"] - previous,
                    "cumulative": stats,
                }
            )
            previous = stats["cleared"]
        return steps


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "report", type=Path, help="strato check --all-paths --output json"
    )
    parser.add_argument(
        "--fix",
        action="append",
        default=[],
        metavar="FILE:LINE",
        help="simulate a helper fix at its definition. Repeat for a portfolio",
    )
    parser.add_argument(
        "--without-modules",
        action="store_true",
        help="sensitivity check excluding module-execution explanations",
    )
    args = parser.parse_args()
    report = json.loads(args.report.read_text())
    try:
        index = Impact(report, without_modules=args.without_modules)
        plan = index.plan(args.fix)
    except ValueError as exc:
        parser.error(str(exc))
    coverage = report["coverage"]
    print(
        json.dumps(
            {
                "scope": "Only reported explanations. Clearing all shown findings is a projection.",
                "without_modules": args.without_modules,
                "warnings": len(report["warnings"]),
                "unresolved_calls": coverage["unresolved_calls"],
                "failed_files": len(coverage["failed_files"]),
                "summary": index.summary(),
                "helpers": index.ranking(),
                "plan": plan,
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
