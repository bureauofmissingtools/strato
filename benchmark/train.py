"""Exercise an instrumented Strato CLI on pinned static inputs for Rust PGO."""

import argparse
import tempfile
from pathlib import Path

from run import CONFIG, invoke, make_project, validate

TRAINING = (
    "service",
    "shared-500",
    "fastapi",
    "starlette",
    "httpx",
    "asyncssh",
    "streamlit",
    "jupyterhub",
    "sqlalchemy",
    "stack-500",
)


def train(binary: Path, fetch: bool) -> None:
    for name in TRAINING:
        project = make_project(name, fetch)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for filename, contents in project.files.items():
                path = root / filename
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(contents)
            (root / "pyproject.toml").write_bytes(CONFIG.replace(b"cache_enabled = true\n", b""))
            command = [str(binary), "check", ".", "--output", "json", *project.flags, "--no-cache"]
            for phase in ("original", "edited"):
                if phase == "edited":
                    (root / project.edit).write_bytes(project.replacement)
                report, _, _ = invoke(command, root)
                validate(name, project, report)
                print(name, phase, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--fetch", action="store_true", help="fetch missing pinned source archives")
    args = parser.parse_args()
    train(args.binary.resolve(strict=True), args.fetch)
