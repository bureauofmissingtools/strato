"""Check the installed binary's exit codes and cross-file paths on each platform."""

import json
import os
import subprocess
import sys
import tempfile
import venv
from importlib.metadata import version
from pathlib import Path


def check(root, file, code):
    run = subprocess.run(
        [*command, "check", file, "--output", "json"],
        cwd=root,
        capture_output=True,
        text=True,
        check=False,
    )
    if run.returncode != code:
        raise RuntimeError(
            f"Unexpected exit {run.returncode}: {run.stderr} {run.stdout}"
        )
    return json.loads(run.stdout)


with tempfile.TemporaryDirectory() as tmp:
    command = ["strato"]
    if sys.argv[1:] == ["--uvx"]:
        # Resolve the candidate in isolation, even if a public release exists.
        os.environ.update(
            UV_TOOL_DIR=str(Path(tmp) / "tools"),
            UV_CACHE_DIR=str(Path(tmp) / "cache"),
        )
        command = [
            "uvx",
            "--isolated",
            "--offline",
            "--no-index",
            "--find-links",
            str(Path("dist").resolve()),
            "strato",
        ]
    root = Path(tmp) / "project"
    root.mkdir()
    actual = subprocess.check_output([*command, "--version"], cwd=root, text=True)
    assert actual.strip() == f"strato {version('strato')}", actual
    (root / "pyproject.toml").write_text("[tool.strato]\n", encoding="utf-8")
    helper = root / "helper.py"
    helper.write_text("import time\ndef load(): time.sleep(1)\n", encoding="utf-8")
    (root / "app.py").write_text(
        "from helper import load\nasync def run(): load()\n", encoding="utf-8"
    )
    for file in ["app.py", "helper.py", "."]:
        report = check(root, file, 1)
        (diagnostic,) = report["diagnostics"]
        assert diagnostic["code"] == "STRATO002"
        assert diagnostic["terminal_location"]["file"] == "helper.py"
        assert diagnostic["intervention_location"]["file"] == "app.py"
        assert report["coverage"]["analyzed_files"] == ["app.py", "helper.py"]
    plan = json.loads(
        subprocess.check_output(
            [
                *command,
                "check",
                "--impact",
                ".",
                "--fix",
                "helper.py:2",
                "--output",
                "json",
            ],
            cwd=root,
        )
    )
    assert plan["summary"]["entries"] == 1
    assert plan["helpers"][0]["location"] == "helper.py:2"
    assert plan["plan"][0]["newly_cleared"] == 1
    assert plan["plan"][0]["remaining"] == 0
    helper.write_text("def load(): pass\n", encoding="utf-8")
    assert not check(root, ".", 0)["diagnostics"]

    # Read the catalog from the installed binary, including under isolated uvx.
    catalog = json.loads(subprocess.check_output([*command, "overrides"], cwd=root))
    assert catalog["strato"] == version("strato")
    assert "aiohttp" in catalog["libraries"]
    # Exercise the resolver's actual environment discovery on each platform.
    env = root / ".venv"
    venv.create(env, with_pip=False)
    site = next(
        env.glob(
            "Lib/site-packages" if os.name == "nt" else "lib/python*/site-packages"
        )
    )
    info = site / "aiohttp-3.14.5.dist-info"
    info.mkdir()
    (info / "METADATA").write_text("Name: aiohttp\nVersion: 3.14.5\n", encoding="utf-8")
    (root / "app.py").write_text(
        "from aiohttp import CookieJar\nasync def run(): CookieJar().save('jar')\n",
        encoding="utf-8",
    )
    os.environ["VIRTUAL_ENV"] = str(env)
    report = check(root, ".", 1)
    decision = report["coverage"]["library_overrides"]["aiohttp"]
    assert decision["status"] == "matched"
    assert decision["revision"] == catalog["revision"]
    assert report["coverage"]["findings"] == 1
