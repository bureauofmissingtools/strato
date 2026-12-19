"""Reproduce Experiment B using only Python 3.12, the Strato CLI and two PyPI wheels."""

import argparse
import asyncio
import hashlib
import io
import json
import subprocess
import tempfile
import zipfile
from pathlib import Path
from urllib.request import urlopen

from impact import Impact
from kernel_trial import check_behavior, patch


def snapshot(root, package, wheel, digest):
    with urlopen(
        "https://files.pythonhosted.org/packages/" + wheel, timeout=60
    ) as stream:
        data = stream.read()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError("Unexpected wheel checksum")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for name in archive.namelist():
            if name.startswith(package + "/") and name.endswith(".py"):
                archive.extract(name, root)
    (root / "pyproject.toml").write_text("[tool.strato]\n")


def scan(binary, root):
    cmd = [
        binary,
        "check",
        ".",
        "--python-version",
        "3.12",
        "--all-paths",
        "--output",
        "json",
        "--no-cache",
    ]
    result = subprocess.run(cmd, check=False, cwd=root, capture_output=True)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr.decode())
    report = json.loads(result.stdout)
    coverage = report["coverage"]
    files = {p.relative_to(root).as_posix() for p in root.rglob("*.py")}
    if coverage["failed_files"] or set(coverage["analyzed_files"]) != files:
        raise ValueError("Incomplete source coverage")
    return report


def trial(binary, root, baseline, index):
    path = root / "jupyter_server/services/kernelspecs/handlers.py"
    original = path.read_text()
    modified = patch(original)
    behavior = asyncio.run(check_behavior(original, modified))
    path.write_text(modified)
    after = scan(binary, root)
    (target,) = (h for h in index.helpers if h.name.endswith(".kernelspec_model"))
    removed = index.helpers[target]
    expected = [d for i, d in enumerate(baseline["diagnostics"]) if i not in removed]
    if expected != after["diagnostics"] or baseline["warnings"] != after["warnings"]:
        raise AssertionError("Unexpected diagnostic changes after migration")
    return {
        "projected_removals": index.evaluate([target]),
        "after": Impact(after).summary(),
        "unresolved_calls_after": after["coverage"]["unresolved_calls"],
        "other_diagnostics_and_warnings_unchanged": True,
        **behavior,
    }


def measure(binary, package, wheel, digest, plan):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        snapshot(root, package, wheel, digest)
        report = scan(binary, root)
        if report != scan(binary, root):
            raise AssertionError(f"Unstable report for {package}")
        index = Impact(report)
        sensitivity = Impact(report, without_modules=True)
        selected = [f"{package}/{path}" for path in plan]
        ranked = index.ranking()
        coverage = report["coverage"]
        results = {
            "source_files": coverage["source_files"],
            "source_lines": sum(
                len(p.read_text().splitlines()) for p in root.rglob("*.py")
            ),
            "unresolved_calls": coverage["unresolved_calls"],
            "import_warnings": sum(w["kind"] == "import" for w in report["warnings"]),
            "warnings": len(report["warnings"]),
            "summary": index.summary(),
            "reviewed_and_top_helpers": [
                row
                for pos, row in enumerate(ranked)
                if pos < 3 or row["location"] in selected
            ],
            "plan": index.plan(selected),
            "without_module_explanations": {
                "summary": sensitivity.summary(),
                "top_helper": sensitivity.ranking()[0],
            },
        }
        if package == "jupyter_server":
            results["kernel_trial"] = trial(binary, root, report, index)
        return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    runs = {
        "jupyter_server": measure(
            binary,
            "jupyter_server",
            "92/80/a24767e6ca280f5a49525d987bf3e4d7552bf67c8be07e8ccf20271f8568/jupyter_server-2.17.0-py3-none-any.whl",
            "e8cb9c7db4251f51ed307e329b81b72ccf2056ff82d50524debde1ee1870e13f",
            [
                "services/sessions/sessionmanager.py:225",
                "services/sessions/sessionmanager.py:214",
                "services/kernelspecs/handlers.py:28",
            ],
        ),
        "prefect": measure(
            binary,
            "prefect",
            "33/1e/cd07ee424b1835d8443d5cd26b680f08dada9d670e2d2f360679cf582c15/prefect-3.4.25-py3-none-any.whl",
            "9dc8b443b354a06446d5e0b153584defb4da0d2882f7c96a1dd78cfa657a94ea",
            ["context.py:905", "server/api/server.py:864"],
        ),
    }
    print(json.dumps(runs, indent=2))


if __name__ == "__main__":
    main()
