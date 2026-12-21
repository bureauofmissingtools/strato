"""Run the manual's examples and compare included reports with the built CLI."""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import tomllib

ROOT = Path(__file__).resolve().parents[1]
BOOK = ROOT / "docs/book"
FIXTURES = ROOT / "tests/fixtures"
REPO = "https://github.com/bureauofmissingtools/strato/tree/main/tests/fixtures"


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


def run(binary, project, status, *args, path=".", command="check"):
    result = subprocess.run(
        [binary, command, path, *args],
        cwd=project,
        check=False,
        text=True,
        capture_output=True,
    )
    assert result.returncode == status, (project, args, result)
    return result.stdout


def check_impact(binary, root):
    project = shutil.copytree(ROOT / "examples" / "impact", root / "impact")
    (audit,) = blocks(BOOK / "audit.md", "bash")
    launcher, tool, command, path, *flags = audit.split()
    assert (launcher, tool, command, path) == ("uvx", "strato", "check", ".")
    assert "--all-paths" in flags
    hits = json.loads(run(binary, project, 1, *flags))
    chains = [[link["function"] for link in d["chain"]] for d in hits["diagnostics"]]
    assert len(chains) == 3 and sum("article" in chain for chain in chains) == 2
    assert all("sidebar" not in chain for chain in chains)

    shortlist = run(binary, project, 1)
    assert "1. render_page" in shortlist
    assert "clear 1 of 2 async entries and remove 2 findings" in shortlist
    (example,) = blocks("impact.md", "bash")
    tool, command, path, *args = example.split()
    assert (tool, command, path) == ("strato", "check", ".")
    assert args[0] == "--impact"
    capture = run(binary, project, 0, *args, command=command)

    def simulate(*options):
        data = json.loads(
            run(binary, project, 0, "--output", "json", *options, command=command)
        )
        assert data["exit_code"] == 0
        return data

    data = simulate(*args, "--strict", "--limit", "1")
    assert data["summary"]["entries"] == 2 and data["summary"]["findings"] == 3
    assert data["summary"]["terminal_sites"] == 2
    helpers = {row["location"]: row for row in data["helpers"]}
    render = helpers["main.py:16"]
    assert (render["affected"], render["cleared"], render["removed"]) == (2, 1, 2)
    assert "main.py:12" not in helpers
    plan = data["plan"]
    assert [step["newly_cleared"] for step in plan] == [0, 1, 1]
    assert [step["remaining"] for step in plan] == [3, 1, 0]
    assert any("sidebar" in link for link in plan[0]["remaining_example"])
    overlap = simulate("--impact", "--fix", "main.py:16", "--fix", "main.py:4")["plan"]
    assert [step["removed"] for step in overlap] == [2, 2]
    shorter = simulate("--impact", "--fix", "main.py:16", "--fix", "main.py:20")["plan"]
    assert shorter[-1]["cleared"] == 2 and not shorter[-1]["remaining"]

    _, fixed = blocks("impact.md")
    file = project / "main.py"
    original = file.read_text(encoding="utf-8").split("async def preview()")[0]
    file.write_text("import asyncio\n" + original + fixed, encoding="utf-8")
    run(binary, project, 0, "--strict")
    return capture


def check_diff(binary, fixture):
    project = shutil.copytree(fixture, fixture.parent / "PR example")
    source = project / "main.py"
    head = source.read_text(encoding="utf-8")
    base = head.split("async def handler_b")[0]
    commands = "\n".join(blocks("ci.md", "bash"))

    def git(*args):
        return subprocess.check_output(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.org",
             "-c", "commit.gpgsign=false", *args],
            cwd=project, text=True,
        ).strip()

    def compare(expected, *args):
        result = subprocess.run(
            [binary, "diff", *args], cwd=project, env=dict(os.environ, CI="false"),
            text=True, capture_output=True, check=False,
        )
        assert result.returncode == expected, result
        return result.stdout

    git("init", "-q", "-b", "main")
    source.write_text(base, encoding="utf-8")
    git("add", ".")
    git("commit", "-qm", "original caller")
    original = git("rev-parse", "HEAD")
    git("update-ref", "refs/remotes/origin/main", original)
    source.write_text(head, encoding="utf-8")
    assert "handler_b" in compare(1)
    compare(0, "--staged")
    git("add", "main.py")
    compare(1, "--staged")
    compare(1, "origin/main")
    compare(0, "origin/main...HEAD")
    git("commit", "-qm", "second caller")
    proposed = git("rev-parse", "HEAD")
    compare(0)
    for args in ("--staged", "origin/main", "origin/main...HEAD"):
        assert f"strato diff {args}" in commands
    diff = json.loads(compare(1, "origin/main...HEAD", "--output", "json"))
    (new,) = diff["new_exposures"]
    assert new["entry"]["function"] == "handler_b" and new["existing_terminal"]
    assert new["change"] == "new_intervention"
    assert new["chain"][-1]["function"] == "time.sleep"
    assert len(diff["groups"]) == diff["gated_exposures"] == 1
    assert diff["unchanged"] == 1 and not diff["no_longer_observed"]
    assert diff["base"] == original and diff["head"] == proposed
    if not sys.platform.startswith("linux"):
        return

    # Use the same script as the composite Action against local Git objects.
    script = ROOT / "scripts/compare-pr.sh"
    output = project.parent / "action-output"
    summary = project.parent / "summary.md"
    env = dict(os.environ, REPOSITORY=str(project), RUNNER_TEMP=str(project.parent),
               GITHUB_OUTPUT=str(output), STRATO=str(binary),
               GITHUB_STEP_SUMMARY=str(summary), BASE=original, HEAD_SHA=proposed,
               STRATO_ADVISORY="false", PROJECT=".", CI="true")

    def job(expected, **overrides):
        output.write_text("")
        result = subprocess.run(
            ["bash", script], cwd=project.parent,
            env=dict(env, **overrides), check=False, text=True, capture_output=True,
        )
        assert result.returncode == expected, result
        assert not list(project.parent.glob("strato-pr.*"))
        return result.stdout

    assert "::error file=main.py" in job(1)
    assert "handler_b" in summary.read_text() and diff["reproduce"] in summary.read_text()
    assert "::warning file=main.py" in job(0, STRATO_ADVISORY="true")
    assert output.read_text().strip() == "exit-code=1"
    job(0, HEAD_SHA=original)
    assert output.read_text().strip() == "exit-code=0"
    job(2, HEAD_SHA="0" * 40, STRATO_ADVISORY="true")
    job(2, BASE="", STRATO_ADVISORY="true")
    job(2, PROJECT="..", STRATO_ADVISORY="true")
    job(2, PROJECT="nested/../../outside")
    job(2, PROJECT=".git/objects")
    job(2, PROJECT="/")
    job(2, PROJECT="missing", STRATO_ADVISORY="true")
    assert output.read_text().strip() == "exit-code=2"
    source.write_text(base + "\ndef call(f): f()\n", encoding="utf-8")
    git("add", ".")
    git("commit", "-qm", "coverage change")
    assert "unresolved_calls" in job(0, HEAD_SHA=git("rev-parse", "HEAD"))
    (project / "pyproject.toml").write_text(
        "[tool.strato.diff]\nfail_on_coverage_loss=true\n", encoding="utf-8"
    )
    git("add", ".")
    git("commit", "-qm", "gate coverage")
    assert "unresolved_calls" in job(1, HEAD_SHA=git("rev-parse", "HEAD"))


def check_responsiveness(binary, root):
    for name in ("stress", "starvation"):
        shutil.copytree(ROOT / "examples" / name, root / name)
        assert (
            f"{{{{#include ../../../examples/{name}/main.py}}}}"
            in blocks(f"{name}.md")[0]
        )
    starvation = root / "starvation"
    run(binary, starvation, 0)
    result = run(binary, starvation, 1, "--output", "json", command="starvation")
    (loop,) = json.loads(result)["diagnostics"]
    assert (loop["code"], loop["line"], loop["iterations"]) == (
        "STARVATION001",
        3,
        100_000,
    )

    assert loop["priority"] == "high"
    run(binary, starvation, 1, "--high-only", command="starvation")

    # Only launch the trusted bundled example. Check the budget and the saved report.
    project = root / "stress"
    args = ["--filesystem-delay", "20ms", "--max-lag-ms", "5"]
    result = subprocess.run(
        [binary, "stress", *args, "--", sys.executable, "main.py"],
        check=False,
        cwd=project,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert result.returncode == 1, result
    data = json.loads(
        run(
            binary,
            project,
            0,
            "--output",
            "json",
            path="strato-stress.json",
            command="report",
        )
    )
    assert data["stress"]["injections"] == 1 and data["timer_lag"]["max_ms"] > 5
    (site,) = data["sites"]
    assert (site["file"], site["operation"]) == ("main.py", "builtins.open")

    # The control must stay within budget for a new crossing.
    assert (
        "--paired --filesystem-delay 100ms --max-lag-ms 60"
        in blocks("stress.md", "bash")[1]
    )
    result = subprocess.run(
        [
            binary,
            "stress",
            "--paired",
            "--filesystem-delay",
            "100ms",
            "--max-lag-ms",
            "60",
            "--",
            sys.executable,
            "main.py",
        ],
        check=False,
        cwd=project,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert result.returncode in (0, 1), result
    report = run(
        binary,
        project,
        0,
        "--output",
        "json",
        path="strato-stress.json",
        command="report",
    )
    paired = json.loads(report)["paired"]
    assert paired["matched"] and paired["control_calls"] == 1
    assert paired["injected_max_ms"] > 60
    if paired["control_max_ms"] <= 60:
        assert paired["outcome"] == "injected_over_budget" and result.returncode == 1
    else:
        assert paired["outcome"] == "control_over_budget" and result.returncode == 0


def check_runtime(binary, root):
    project = shutil.copytree(ROOT / "examples" / "runtime", root / "runtime")
    (example,) = blocks("runtime.md")
    assert example.strip() == "{{#include ../../../examples/runtime/main.py}}"
    scan, commands = blocks("runtime.md", "bash")
    assert scan.strip() == "strato check . --all-paths --output json > check.json"
    assert commands.splitlines() == [
        "strato record -- python main.py",
        "strato report --check check.json",
    ]

    def measure(status):
        data = run(binary, project, status, "--all-paths", "--output", "json")
        (project / "check.json").write_text(data, encoding="utf-8")
        # Only run the bundled sleep demo, never a command parsed from Markdown.
        subprocess.run(
            [binary, "record", "--", sys.executable, "main.py"], cwd=project, check=True
        )
        args = [binary, "report", "--check", "check.json"]
        subprocess.run(args, cwd=project, check=True, capture_output=True)
        output = subprocess.check_output([*args, "--output", "json"], cwd=project)
        data = json.loads(output)
        assert data["reconciliation"]["unmatched_sites"] == 0
        subprocess.run(
            [*args, "--fail-on-unmatched"], cwd=project, check=True, capture_output=True
        )
        return [row for row in data["sites"] if row["file"] == "main.py"]

    (site,) = measure(1)
    assert (site["operation"], site["line"], site["match"]) == ("time.sleep", 6, "site")
    assert site["calls"] == site["over_threshold"] == 1
    assert site["static_callers"] == ["preview"]
    source = project / "main.py"
    fixed = source.read_text(encoding="utf-8").replace(
        "    load()", "    await asyncio.to_thread(load)"
    )
    source.write_text(fixed, encoding="utf-8")
    assert not measure(0)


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

    examples = {
        "fixtures.md": fixture_index(),
        "impact.txt": check_impact(binary, root),
    }
    check_runtime(binary, root)
    check_responsiveness(binary, root)
    chapter = "conditional-blocking.md"
    queue, client, declared = blocks(chapter)
    settings, sidecar = blocks(chapter, "toml")
    waits = report(project("waits", {"app.py": queue}), 1, "--all-paths")
    assert {d["chain"][0]["function"]: d["confidence"]["level"] for d in waits["diagnostics"]} == {
        "consume": "high", "dynamic": "conditional"
    }
    rules = project("conditional", {"sdk.py": client, "pyproject.toml": settings})
    assert report(rules, 1)["coverage"]["findings"] == 2
    comment = report(project("declared", {"main.py": declared}), 1)
    assert "native client" in comment["diagnostics"][0]["help"]
    site = "Lib/site-packages" if os.name == "nt" else "lib/python3.11/site-packages"
    package = project("package", {
        ".venv/pyvenv.cfg": "home = /mock-python/bin\nversion = 3.11.2\ninclude-system-site-packages = false\n",
        f".venv/{site}/sdk/_strato.toml": sidecar,
        f".venv/{site}/sdk/__init__.pyi": "class Client:\n    def take(self, wait: bool = True) -> bytes: ...\n",
        "app.py": "from sdk import Client\nasync def run(c: Client):\n    c.take(False)\n    c.take()\n",
    })
    assert report(package, 1)["coverage"]["findings"] == 1
    (public,) = blocks("supporting-systems.md")
    library = project("library", {"app.py": public})
    run(binary, library, 0)
    (api,) = report(library, 1, "--public-api")["diagnostics"]
    assert api["chain"][0]["function"] == "send"
    (quickstart,) = blocks("intro.md", "bash")
    unstable = blocks("installation.md", "bash")[0]
    assert blocks(ROOT / "README.md", "bash") == [quickstart, unstable], (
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
    inspect, profile_command = blocks("library-overrides.md", "bash")

    def catalog(command):
        tool, verb, *flags = command.split()
        assert (tool, verb) == ("strato", "overrides")
        return subprocess.check_output([binary, verb, *flags], cwd=root, text=True)

    full, library, selected = [
        json.loads(catalog(line)) for line in inspect.splitlines()
    ]
    assert full["libraries"]["aiohttp"] == library["library"]
    assert selected["supported"] and selected["python"] == "3.12"
    model = (ROOT / "scripts/aiohttp-file-payload.toml").read_text(encoding="utf-8")
    assert tomllib.loads(catalog(profile_command)) == tomllib.loads(model)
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
    check_diff(binary, a12)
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
    (coverage_commands,) = blocks("supporting-systems.md", "bash")
    for status, line in zip((0, 1), coverage_commands.splitlines(), strict=True):
        tool, command, path, *args = line.split()
        assert (tool, command) == ("strato", "check")
        assert path == f"tests/fixtures/{gap.name}"
        result = run(binary, ROOT, status, *args, path=path, command=command)
        assert "does_not_exist" in result
        if not status:
            assert "install missing dependencies" in result and "--explain-coverage" in result
        else:
            data = json.loads(result)
            assert data["exit_code"] == 1 and data["advice"]
            assert not data["coverage"]["unresolved_calls"]
            assert data["coverage"]["policy_failures"] == ["analysis_warnings"]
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
