"""List versioned library rules to review between two Strato coverage reports."""

import argparse
import json
from pathlib import Path


def selections(path: Path) -> dict[str, tuple[str, str]]:
    report = json.loads(path.read_text(encoding="utf-8"))
    if (
        not isinstance(report, dict)
        or report.get("version") != "1.0"
        or "catalog" not in report
    ):
        raise ValueError(f"{path}: expected check --explain-coverage --output json")
    coverage = report.get("coverage")
    rules = (
        coverage.get("library_overrides", {}) if isinstance(coverage, dict) else None
    )
    if not isinstance(rules, dict):
        raise ValueError(f"{path}: invalid coverage inventory")
    result = {}
    for name, rule in rules.items():
        if not (
            isinstance(rule, dict)
            and isinstance(rule.get("status"), str)
            and isinstance(rule.get("versions"), list)
            and all(isinstance(version, str) for version in rule["versions"])
        ):
            raise ValueError(f"{path}: invalid selection for {name}")
        result[name] = (
            ", ".join(rule["versions"]) or "unknown version",
            rule["status"],
        )
    return result


def describe(selection: tuple[str, str] | None) -> str:
    if selection is None:
        return "absent"
    version, status = selection
    return f"{version} ({status})"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    try:
        before = selections(args.before)
        after = selections(args.after)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    for name in sorted(before.keys() | after.keys()):
        old, new = before.get(name), after.get(name)
        if old != new or (new and new[1] != "matched"):
            print(f"{name}  {describe(old)} -> {describe(new)}")


if __name__ == "__main__":
    main()
