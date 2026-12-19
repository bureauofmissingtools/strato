"""Run the manual's examples and compare included reports with the built CLI."""

import argparse
import json
import re
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BOOK = ROOT / "docs/book"
FIXTURES = ROOT / "tests/fixtures"
REPO = "https://github.com/tasercake/strato/tree/main/tests/fixtures"


def blocks(chapter, language="python"):
    source = (BOOK / "src" / chapter).read_text(encoding="utf-8")
    return re.findall(rf"^```{language}\n(.*?)^```$", source, re.DOTALL | re.MULTILINE)


def fixture_index():
    rows = ["| Case | Inputs and expectations | Exit |", "|---|---|---:|"]
    for path in sorted(FIXTURES.glob("a[0-9][0-9]_*")):
        name = tomllib.loads((path / "fixture.toml").read_text())["name"]
        status = json.loads((path / "expected.json").read_text())["exit_code"]
        case = path.name[:3].upper()
        rows.append(f"| {case} | [{name}]({REPO}/{path.name}) | {status} |")
    return "\n".join(rows) + "\n"


def run(binary, project, status, *args, path="."):
    result = subprocess.run(
        [binary, "check", path, *args],
        cwd=project,
        check=False,
        text=True,
        capture_output=True,
    )
    assert result.returncode == status, (project, args, result)
    return result.stdout


def check(binary, root):
    def project(name, files):
        directory = root / name
        for filename, content in files.items():
            file = directory / filename
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(content, encoding="utf-8")
        return directory

    def fixture(number):
        path = next(FIXTURES.glob(f"a{number:02}_*"))
        return shutil.copytree(path, root / path.name)

    def report(directory, status, *args, path="."):
        data = json.loads(
            run(binary, directory, status, "--output", "json", *args, path=path)
        )
        assert data["exit_code"] == status
        return data

    examples = {"fixtures.md": fixture_index()}
    quickstart = blocks(ROOT / "README.md", "bash")
    assert len(quickstart) == 2 and quickstart == blocks("intro.md", "bash")[:2], (
        "Keep the release and unstable commands in sync with the manual"
    )
    (readme,) = blocks(ROOT / "README.md")
    a2 = fixture(2)
    assert readme == (a2 / "main.py").read_text()
    first = run(binary, a2, 1)
    assert "main.py:7:5: error STRATO002" in first
    assert "chain: handler -> helper -> time.sleep" in first
    assert report(a2, 1)["coverage"]["policy_failures"] == ["findings"]
    assert "No unsuppressed blocking issues" in run(binary, fixture(4), 0)

    before, after, child = blocks("problem-statement-motivation.md")
    profile = project("profile", {"main.py": before})
    examples["profile.txt"] = run(binary, profile, 1)
    examples["boundary.txt"] = run(
        binary, profile, 1, "--intervention-strategy", "async-boundary"
    )
    fixed = project("fixed", {"main.py": after})
    examples["offloaded.txt"] = run(binary, fixed, 0)
    eager = after.replace("to_thread(load_profile)", "to_thread(load_profile())")
    hit = report(project("eager", {"main.py": eager}), 1)["diagnostics"]
    assert [d["code"] for d in hit] == ["STRATO002"]
    run(binary, project("child", {"main.py": child}), 0, "--strict")

    (implicit,) = blocks("known-limitations-scope-boundaries.md")
    clean = report(project("implicit", {"main.py": implicit}), 0, "--strict")
    assert not clean["diagnostics"] and not clean["warnings"]
    assert not clean["coverage"]["unresolved_calls"]
    typed = implicit.replace("log_status(obj)", "log_status(obj: RemoteObject)")
    (hit,) = report(project("typed", {"main.py": typed}), 1, "--strict")["diagnostics"]
    assert (hit["code"], hit["primary_location"]["line"]) == ("STRATO004", 9)

    wrapper = "escape-hatches-executor-wrappers.md"
    _, pool, main = blocks(wrapper)
    (config,) = blocks(wrapper, "toml")
    files = {
        "pool.py": pool,
        "main.py": main,
        "pyproject.toml": config,
        "vendor/dependency.py": "pass\n",
    }
    wrapped = report(project("wrapper", files), 1)
    assert wrapped["coverage"]["analyzed_files"] == ["main.py", "pool.py"]
    assert [d["primary_location"]["line"] for d in wrapped["diagnostics"]] == [7]
    small, dispatch, large = blocks("appendix-d-configuration-schema.md", "toml")
    assert dispatch.strip() == "{{#include ../../../scripts/aiohttp-file-payload.toml}}"
    files = {
        "pyproject.toml": large,
        "src/main.py": "",
        "lib/a.py": "",
        "stubs/b.pyi": "",
    }
    run(binary, project("config", files), 0)
    files = {
        "pyproject.toml": small,
        "pkg_a/__init__.py": "",
        "pkg_b/__init__.py": "",
        "pkg_a/main.py": "from pkg_b.utils import slow\nasync def run(): slow()\n",
        "pkg_b/utils.py": "import time\ndef slow(): time.sleep(1)\n",
    }
    packages = project("packages", files)
    run(binary, packages, 1)
    run(binary, packages, 1, path="pkg_a")
    partial = report(packages, 0, "--selected-only", path="pkg_a")
    assert partial["coverage"]["omitted_local_files"] == {
        "pkg_a/main.py": ["pkg_b/utils.py"]
    }

    a12 = fixture(12)
    assert len(report(a12, 1)["diagnostics"]) == 2
    group = ("--intervention-strategy", "first-party-deepest", "--max-findings", "1")
    examples["grouped.txt"] = run(binary, a12, 1, *group)
    examples["grouped.json"] = run(binary, a12, 1, *group, "--output", "json")
    grouped = json.loads(examples["grouped.json"])
    (hit,) = grouped["diagnostics"]
    assert hit["additional_paths"] == 1 and grouped["coverage"]["findings"] == 2
    baseline = ".strato-baseline.json"
    run(binary, a12, 0, "--write-baseline", baseline, "--fail-on-warning")
    examples["baseline.json"] = (a12 / baseline).read_text()
    assert len(json.loads(examples["baseline.json"])["findings"]) == 2
    assert report(a12, 0, "--baseline", baseline)["coverage"]["baselined"] == 2

    a16 = fixture(16)
    examples["property.txt"] = run(binary, a16, 1)
    original = (a16 / "main.py").read_text().splitlines()
    for line, status in [(12, 1), (9, 0), (16, 0)]:
        lines = original.copy()
        lines[line - 1] += "  # noqa: STRATO003"
        (a16 / "main.py").write_text("\n".join(lines) + "\n")
        waiver = report(a16, status)
        assert waiver["coverage"]["waived"] == 1 - status and not waiver["warnings"]

    for number, status in [(15, 0), (19, 0), (38, 1), (39, 0)]:
        path = fixture(number)
        configured = report(path, status)
        if number in (15, 19):
            assert "mylib.py" in configured["coverage"]["analyzed_files"]
        (path / "pyproject.toml").write_text("[tool.strato]\n")
        assert len(report(path, 1 - status)["diagnostics"]) == 1 - status

    gap = fixture(51)
    examples["gap.json"] = run(binary, gap, 1, "--strict", "--output", "json")
    assert not json.loads(examples["gap.json"])["coverage"]["unresolved_calls"]
    assert report(fixture(31), 1, "--strict")["coverage"]["unresolved_calls"] == 1
    clock = project(
        "clock", {"main.py": "import time\nasync def now(): return time.time()\n"}
    )
    run(binary, clock, 0, "--strict")
    invalid = project(
        "invalid",
        {"pyproject.toml": "[tool.strato]\nsource_files = []\n", "main.py": ""},
    )
    assert not run(binary, invalid, 2, "--output", "json")
    assert not run(binary, fixture(44), 3, "--output", "json")
    bad = report(project("syntax", {"main.py": "def broken(\n"}), 3)
    assert bad["coverage"]["policy_failures"] == ["no_analyzable_sources"]
    return examples


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--write", action="store_true", help="refresh the reviewed examples"
    )
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as root:
        examples = check(args.binary.resolve(strict=True), Path(root))
    for name, content in examples.items():
        path = BOOK / "examples" / name
        if args.write:
            path.write_text(content, encoding="utf-8")
        elif path.read_text(encoding="utf-8") != content:
            raise SystemExit(f"Stale {path}. Review the changes with --write.")
    print(f"Verified CLI examples and {len(examples)} included files")


if __name__ == "__main__":
    main()
