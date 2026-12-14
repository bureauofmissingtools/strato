"""Check the installed binary's exit codes and cross-file paths on each platform."""

import json
import subprocess
import tempfile
from pathlib import Path


def check(root, file, code):
    run = subprocess.run(
        ["strato", "check", file, "--output", "json"],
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
    root = Path(tmp)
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
    helper.write_text("def load(): pass\n", encoding="utf-8")
    assert not check(root, ".", 0)["diagnostics"]
